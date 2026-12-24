use rusplay_capture::{DrmFourcc, SCRGB_FOURCC, UNORM16_FOURCC, bytes_per_pixel};
use rusplay_core::{BitDepth, ChromaSubsampling, PixelFormat, Resolution};
use rusplay_encode::input::{YuvFrame, YuvPlane};
use rusplay_scale::{ChannelOrder, FrameLayout, SourceChannels};

use crate::HostError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UploadFormat {
    pub texture: wgpu::TextureFormat,
    pub srgb_view: Option<wgpu::TextureFormat>,
    pub channels: SourceChannels,
}

const BGRA8: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
const RGBA8: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const RGB10A2: wgpu::TextureFormat = wgpu::TextureFormat::Rgb10a2Unorm;

const fn eight_bit(
    texture: wgpu::TextureFormat,
    srgb: wgpu::TextureFormat,
    opaque: bool,
) -> UploadFormat {
    UploadFormat {
        texture,
        srgb_view: Some(srgb),
        channels: SourceChannels::float(ChannelOrder::Rgba, opaque),
    }
}

const fn ten_bit(order: ChannelOrder, opaque: bool) -> UploadFormat {
    UploadFormat {
        texture: RGB10A2,
        srgb_view: None,
        channels: SourceChannels::float(order, opaque),
    }
}

pub(crate) const UPLOAD_FORMATS: [(DrmFourcc, UploadFormat); 10] = [
    (
        DrmFourcc::from_code(*b"XR24"),
        eight_bit(BGRA8, wgpu::TextureFormat::Bgra8UnormSrgb, true),
    ),
    (
        DrmFourcc::from_code(*b"AR24"),
        eight_bit(BGRA8, wgpu::TextureFormat::Bgra8UnormSrgb, false),
    ),
    (
        DrmFourcc::from_code(*b"XB24"),
        eight_bit(RGBA8, wgpu::TextureFormat::Rgba8UnormSrgb, true),
    ),
    (
        DrmFourcc::from_code(*b"AB24"),
        eight_bit(RGBA8, wgpu::TextureFormat::Rgba8UnormSrgb, false),
    ),
    (
        DrmFourcc::from_code(*b"XR30"),
        ten_bit(ChannelOrder::Bgra, true),
    ),
    (
        DrmFourcc::from_code(*b"AR30"),
        ten_bit(ChannelOrder::Bgra, false),
    ),
    (
        DrmFourcc::from_code(*b"XB30"),
        ten_bit(ChannelOrder::Rgba, true),
    ),
    (
        DrmFourcc::from_code(*b"AB30"),
        ten_bit(ChannelOrder::Rgba, false),
    ),
    (
        UNORM16_FOURCC,
        UploadFormat {
            texture: wgpu::TextureFormat::Rgba16Unorm,
            srgb_view: None,
            channels: SourceChannels::RGBX,
        },
    ),
    (
        SCRGB_FOURCC,
        UploadFormat {
            texture: wgpu::TextureFormat::Rgba16Float,
            srgb_view: None,
            channels: SourceChannels::RGBA,
        },
    ),
];

pub(crate) fn source_depth(fourcc: DrmFourcc) -> BitDepth {
    match upload_format_for(fourcc) {
        Ok(format) if !matches!(format.texture, BGRA8 | RGBA8) => BitDepth::Ten,
        Ok(_) | Err(_) => BitDepth::Eight,
    }
}

pub(crate) fn upload_format_for(fourcc: DrmFourcc) -> Result<UploadFormat, HostError> {
    UPLOAD_FORMATS
        .iter()
        .find(|(candidate, _)| *candidate == fourcc)
        .map(|(_, format)| *format)
        .ok_or(HostError::CaptureFormatUnsupported { fourcc })
}

pub(crate) fn check_shm_frame(
    data: &[u8],
    stride: u32,
    fourcc: DrmFourcc,
    resolution: Resolution,
) -> Result<(), HostError> {
    let Resolution { width, height } = resolution;
    let row_bytes = width as usize * bytes_per_pixel(fourcc) as usize;

    if (stride as usize) < row_bytes {
        return Err(HostError::CaptureStrideTooSmall { stride, width });
    }

    let needed = (height as usize).saturating_sub(1) * stride as usize + row_bytes;

    if data.len() < needed {
        return Err(HostError::CaptureBufferTooShort {
            found: data.len(),
            needed,
        });
    }

    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EncoderPlanes {
    pub luma_stride: usize,
    pub chroma_stride: usize,
    pub size: usize,
}

impl EncoderPlanes {
    pub(crate) fn of(layout: &FrameLayout, chroma: ChromaSubsampling) -> Self {
        let sample = layout.bytes_per_sample as usize;
        let luma = &layout.planes[0];

        let luma_stride = (luma.width as usize).next_multiple_of(2) * sample;
        let chroma_stride = match chroma {
            ChromaSubsampling::Yuv444 => luma_stride,
            ChromaSubsampling::Yuv420 | ChromaSubsampling::Yuv422 => luma_stride / 2,
        };
        let chroma_rows = layout
            .planes
            .get(1)
            .map_or(0, |plane| plane.height as usize);

        Self {
            luma_stride,
            chroma_stride,
            size: luma_stride * luma.height as usize + 2 * chroma_stride * chroma_rows,
        }
    }

    pub(crate) fn view<'a>(
        layout: &FrameLayout,
        source: &'a [u8],
        resolution: Resolution,
        format: PixelFormat,
    ) -> YuvFrame<'a> {
        let plane = |index: usize| {
            let plane = &layout.planes[index];
            let start = usize::try_from(plane.offset).unwrap_or(usize::MAX);

            let end = start.saturating_add(plane.stride as usize * plane.height as usize);

            YuvPlane {
                data: &source[start.min(source.len())..end.min(source.len())],
                stride: plane.stride as usize,
                width: plane.width as usize,
                rows: plane.height as usize,
            }
        };

        YuvFrame {
            format,
            resolution,
            planes: [plane(0), plane(1), plane(2)],
        }
    }

    pub(crate) fn repack(&self, layout: &FrameLayout, source: &[u8], out: &mut Vec<u8>) {
        if out.len() != self.size {
            out.clear();
            out.resize(self.size, 0);
        }

        let sample = layout.bytes_per_sample as usize;
        let mut destination = 0;

        for (index, plane) in layout.planes.iter().enumerate() {
            let stride = if index == 0 {
                self.luma_stride
            } else {
                self.chroma_stride
            };
            let row_bytes = plane.width as usize * sample;
            let offset = usize::try_from(plane.offset).unwrap_or(usize::MAX);

            for row in 0..plane.height as usize {
                let from = offset + row * plane.stride as usize;
                let to = destination + row * stride;

                out[to..to + row_bytes].copy_from_slice(&source[from..from + row_bytes]);
            }

            destination += stride * plane.height as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use rusplay_capture::{Frame, FrameBuffer};
    use rusplay_core::{BitDepth, ColorSpace, PixelFormat, Resolution, Timestamp};
    use rusplay_encode::{
        Backend,
        input::{YuvFrame, fourcc_for},
    };
    use rusplay_scale::PlaneLayout;

    use super::*;

    const GPU_ROW_ALIGNMENT: u32 = 4;

    fn layout(resolution: Resolution, format: PixelFormat) -> FrameLayout {
        FrameLayout::packed(
            resolution,
            format,
            PlaneLayout::Planar,
            GPU_ROW_ALIGNMENT,
            1,
        )
        .unwrap()
    }

    fn numbered(layout: &FrameLayout) -> Vec<u8> {
        (0..layout.size)
            .map(|index| u8::try_from(index % 251).unwrap())
            .collect()
    }

    #[test]
    fn repacked_planes_satisfy_the_encoder_input_contract() {
        for chroma in [
            ChromaSubsampling::Yuv420,
            ChromaSubsampling::Yuv422,
            ChromaSubsampling::Yuv444,
        ] {
            for depth in [BitDepth::Eight, BitDepth::Ten] {
                for resolution in [Resolution::new(7, 5), Resolution::new(64, 4)] {
                    let format = PixelFormat { chroma, depth };
                    let layout = layout(resolution, format);
                    let source = numbered(&layout);
                    let planes = EncoderPlanes::of(&layout, chroma);
                    let mut packed = Vec::new();

                    planes.repack(&layout, &source, &mut packed);

                    let frame = Frame {
                        resolution,
                        format: fourcc_for(format),
                        color: ColorSpace::default(),
                        timestamp: Timestamp::ZERO,
                        buffer: FrameBuffer::Shm {
                            data: packed.into(),
                            stride: u32::try_from(planes.luma_stride).unwrap(),
                        },
                    };
                    let yuv = YuvFrame::from_frame(&frame, Backend::Vaapi, format).unwrap();

                    for (plane, expected) in yuv.planes.iter().zip(&layout.planes) {
                        let sample = layout.bytes_per_sample as usize;
                        let offset = usize::try_from(expected.offset).unwrap();

                        assert_eq!(plane.width, expected.width as usize);
                        assert_eq!(plane.rows, expected.height as usize);

                        for row in 0..plane.rows {
                            let got = &plane.data[row * plane.stride..][..plane.width * sample];
                            let want = &source[offset + row * expected.stride as usize..]
                                [..plane.width * sample];

                            assert_eq!(got, want, "{format:?} {resolution} row {row}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn plane_views_read_the_readback_buffer_in_place() {
        for chroma in [
            ChromaSubsampling::Yuv420,
            ChromaSubsampling::Yuv422,
            ChromaSubsampling::Yuv444,
        ] {
            for depth in [BitDepth::Eight, BitDepth::Ten, BitDepth::Twelve] {
                for resolution in [Resolution::new(7, 5), Resolution::new(64, 4)] {
                    let format = PixelFormat { chroma, depth };
                    let layout = layout(resolution, format);
                    let source = numbered(&layout);

                    let view = EncoderPlanes::view(&layout, &source, resolution, format);

                    assert_eq!(view.resolution, resolution);
                    assert_eq!(view.format, format);

                    for (plane, expected) in view.planes.iter().zip(&layout.planes) {
                        let sample = layout.bytes_per_sample as usize;
                        let offset = usize::try_from(expected.offset).unwrap();

                        assert_eq!(plane.stride, expected.stride as usize);
                        assert_eq!(plane.width, expected.width as usize);
                        assert_eq!(plane.rows, expected.height as usize);

                        for row in 0..plane.rows {
                            let got = &plane.data[row * plane.stride..][..plane.width * sample];
                            let want = &source[offset + row * expected.stride as usize..]
                                [..plane.width * sample];

                            assert_eq!(got, want, "{format:?} {resolution} row {row}");
                        }
                    }
                }
            }
        }
    }

    const XR24: DrmFourcc = DrmFourcc::from_code(*b"XR24");

    #[test]
    fn eight_and_ten_bit_rgb_formats_are_uploaded() {
        let eight = upload_format_for(DrmFourcc::from_code(*b"XR24")).unwrap();
        let ten_bgr = upload_format_for(DrmFourcc::from_code(*b"XR30")).unwrap();
        let ten_rgb = upload_format_for(DrmFourcc::from_code(*b"XB30")).unwrap();

        assert_eq!(eight.texture, wgpu::TextureFormat::Bgra8Unorm);
        assert_eq!(eight.srgb_view, Some(wgpu::TextureFormat::Bgra8UnormSrgb));
        assert!(eight.channels.reads_as_rgba());
        assert_eq!(ten_bgr.texture, wgpu::TextureFormat::Rgb10a2Unorm);
        assert_eq!(ten_bgr.srgb_view, None);
        assert_eq!(ten_bgr.channels.order, ChannelOrder::Bgra);
        assert_eq!(ten_rgb.channels.order, ChannelOrder::Rgba);
        assert!(matches!(
            upload_format_for(DrmFourcc::from_code(*b"NV12")),
            Err(HostError::CaptureFormatUnsupported { .. })
        ));
    }

    #[test]
    fn short_or_narrow_shared_memory_frames_are_refused() {
        assert!(matches!(
            check_shm_frame(&[0; 64], 12, XR24, Resolution::new(4, 2)),
            Err(HostError::CaptureStrideTooSmall {
                stride: 12,
                width: 4
            })
        ));
        assert!(matches!(
            check_shm_frame(&[0; 20], 16, XR24, Resolution::new(4, 2)),
            Err(HostError::CaptureBufferTooShort {
                found: 20,
                needed: 32
            })
        ));
        assert!(check_shm_frame(&[0; 32], 16, XR24, Resolution::new(4, 2)).is_ok());
    }

    #[test]
    fn only_eight_bit_textures_are_an_eight_bit_source() {
        for (fourcc, format) in UPLOAD_FORMATS {
            let expected = if format.srgb_view.is_some() {
                BitDepth::Eight
            } else {
                BitDepth::Ten
            };

            assert_eq!(source_depth(fourcc), expected, "{fourcc:?}");
        }
    }

    #[test]
    fn scrgb_frames_take_eight_bytes_a_pixel() {
        assert!(matches!(
            check_shm_frame(&[0; 64], 16, SCRGB_FOURCC, Resolution::new(4, 2)),
            Err(HostError::CaptureStrideTooSmall {
                stride: 16,
                width: 4
            })
        ));
        assert!(check_shm_frame(&[0; 64], 32, SCRGB_FOURCC, Resolution::new(4, 2)).is_ok());
        assert_eq!(
            upload_format_for(SCRGB_FOURCC).unwrap().texture,
            wgpu::TextureFormat::Rgba16Float
        );
    }
}
