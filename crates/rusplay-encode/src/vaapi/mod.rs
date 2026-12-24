mod av1;
mod bits;
pub(crate) mod format;
mod h264;
mod hdr;
#[cfg(test)]
mod header_tests;
mod hevc;
mod level;
mod long_term;
mod params;
mod radeonsi;
mod refresh;
#[cfg(test)]
pub(crate) mod tests;
mod va;

use std::{
    fs::File,
    io::{Seek, SeekFrom},
    os::{fd::AsFd, unix::fs::MetadataExt},
    rc::Rc,
};

use rusplay_config::{RateControl, VaapiConfig, VideoConfig};
use rusplay_core::{
    BitDepth, ChromaSiting, ChromaSubsampling, Codec, ColorSpace, EncodedFrame, Frame, FrameBuffer,
    FrameRate, PackedChroma, PixelFormat, Plane, Resolution, SamplePicture, Timestamp,
};
use rusplay_va::ffi;

use crate::{
    Backend, Capabilities, EncodeError, OutputIndex, Recovery, VideoEncoder,
    device::VAAPI_CODED_ALIGNMENT,
    input::{YuvFrame, fourcc_for},
    pool::FramePool,
    rate::vbv_buffer_kbit,
    reconstruction::ReconstructionSlot,
    vaapi::{
        av1::{Av1Profile, Av1Stream},
        format::{
            coded_bytes_per_pixel_x2, dma_buf_fourcc, dma_buf_planes, rt_format, surface_format,
        },
        h264::{H264Profile, H264Stream},
        hevc::{HevcProfile, HevcStream},
        long_term::driver_honours_long_term,
        params::VaapiParams,
        refresh::{RefreshCadence, RefreshRegion},
        va::{
            Buffer, CodedBuffer, Config, Context, Display, DmaBufImport, DmaBufPlaneLayout,
            EncoderContext, Entrypoint, Image, PackedHeader, SizeLimits, Surface, SurfaceId,
            encoder_surface, imported_surface,
        },
    },
};

const BACKEND: Backend = Backend::Vaapi;
const YUV420_8: PixelFormat = PixelFormat {
    chroma: ChromaSubsampling::Yuv420,
    depth: BitDepth::Eight,
};
const INFINITE_INTRA_PERIOD: u32 = 0xffff;
const NO_INTRA_REFRESH: u32 = 0;
const RECONSTRUCTED_ALIGNMENT: u32 = VAAPI_CODED_ALIGNMENT;
const CODED_BUFFER_HEADROOM: u64 = 64 * 1024;
const IMPORT_CACHE_CAPACITY: usize = 16;
const WANTED_PACKED_HEADERS: u32 = ffi::VA_ENC_PACKED_HEADER_SEQUENCE
    | ffi::VA_ENC_PACKED_HEADER_PICTURE
    | ffi::VA_ENC_PACKED_HEADER_SLICE
    | ffi::VA_ENC_PACKED_HEADER_RAW_DATA;

#[derive(Clone, Copy, Debug)]
struct StreamInfo {
    resolution: Resolution,
    format: PixelFormat,
    color: ColorSpace,
    siting: ChromaSiting,
    frame_rate: FrameRate,
    peak_kbps: u32,
    qp: Option<u8>,
    long_term_references: bool,
    palette: bool,
}

#[derive(Clone, Copy, Debug)]
struct Picture {
    keyframe: bool,
    index: u64,
    recon: SurfaceId,
    coded: ffi::VABufferID,
    bits_per_second: u32,
    packed_headers: u32,
}

struct CodecBuffers {
    sequence: Option<Buffer>,
    picture: Buffer,
    headers: Vec<Buffer>,
    slices: Vec<Buffer>,
}

fn sequence_buffer<T: Copy>(
    context: &Context,
    picture: &Picture,
    parameters: impl FnOnce() -> T,
) -> Result<Option<Buffer>, EncodeError> {
    picture
        .keyframe
        .then(|| {
            context.parameter(
                ffi::VABufferType_VAEncSequenceParameterBufferType,
                &parameters(),
            )
        })
        .transpose()
        .map_err(EncodeError::from)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackedKind {
    Sequence,
    Picture,
    Raw,
    Slice,
}

impl PackedKind {
    const fn flag(self) -> u32 {
        match self {
            Self::Sequence => ffi::VA_ENC_PACKED_HEADER_SEQUENCE,
            Self::Picture => ffi::VA_ENC_PACKED_HEADER_PICTURE,
            Self::Raw => ffi::VA_ENC_PACKED_HEADER_RAW_DATA,
            Self::Slice => ffi::VA_ENC_PACKED_HEADER_SLICE,
        }
    }

    const fn va(self) -> ffi::VAEncPackedHeaderType {
        match self {
            Self::Sequence => ffi::VAEncPackedHeaderType_VAEncPackedHeaderSequence,
            Self::Picture => ffi::VAEncPackedHeaderType_VAEncPackedHeaderPicture,
            Self::Raw => ffi::VAEncPackedHeaderType_VAEncPackedHeaderRawData,
            Self::Slice => ffi::VAEncPackedHeaderType_VAEncPackedHeaderSlice,
        }
    }
}

fn packed_buffers<const N: usize>(
    context: &Context,
    picture: &Picture,
    headers: [(PackedKind, Option<PackedHeader>); N],
) -> Result<Vec<Buffer>, EncodeError> {
    let mut buffers = Vec::new();

    for (kind, header) in headers {
        if let Some(header) = header.filter(|_| picture.packed_headers & kind.flag() != 0) {
            buffers.extend(context.packed_header(kind.va(), &header)?);
        }
    }

    Ok(buffers)
}

fn codec_buffers<P: Copy, S: Copy>(
    context: &Context,
    sequence: Option<Buffer>,
    picture: &P,
    headers: Vec<Buffer>,
    slice: &S,
) -> Result<CodecBuffers, EncodeError> {
    Ok(CodecBuffers {
        sequence,
        picture: context.parameter(ffi::VABufferType_VAEncPictureParameterBufferType, picture)?,
        headers,
        slices: vec![context.parameter(ffi::VABufferType_VAEncSliceParameterBufferType, slice)?],
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CodecProfile {
    H264(H264Profile),
    Hevc(HevcProfile),
    Av1(Av1Profile),
}

impl CodecProfile {
    const fn va(self) -> va::Profile {
        match self {
            Self::H264(profile) => profile.va(),
            Self::Hevc(profile) => profile.va(),
            Self::Av1(profile) => profile.va(),
        }
    }

    const fn refresh_block_size(self) -> u32 {
        match self {
            Self::H264(_) => H264Stream::refresh_block_size(),
            Self::Hevc(_) => HevcStream::refresh_block_size(),
            Self::Av1(_) => Av1Stream::refresh_block_size(),
        }
    }

    const fn decodes_past_a_lost_picture(self) -> bool {
        match self {
            Self::H264(_) => true,
            Self::Hevc(_) | Self::Av1(_) => false,
        }
    }
}

const fn unsupported(codec: Codec, format: PixelFormat) -> EncodeError {
    if !matches!(format.chroma, ChromaSubsampling::Yuv420) {
        EncodeError::ChromaUnsupported {
            backend: BACKEND,
            chroma: format.chroma,
        }
    } else if format.depth.bits() != 8 {
        EncodeError::BitDepthUnsupported {
            backend: BACKEND,
            depth: format.depth,
        }
    } else {
        EncodeError::CodecUnsupported {
            backend: BACKEND,
            codec,
        }
    }
}

fn candidates(codec: Codec, format: PixelFormat) -> Vec<CodecProfile> {
    match codec {
        Codec::H264 if format == YUV420_8 => H264Profile::ORDER
            .into_iter()
            .map(CodecProfile::H264)
            .collect(),
        Codec::H264 => Vec::new(),
        Codec::Hevc => vec![CodecProfile::Hevc(HevcProfile::for_format(format))],
        Codec::Av1 => Av1Profile::for_format(format)
            .map(CodecProfile::Av1)
            .into_iter()
            .collect(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    profile: CodecProfile,
    entrypoint: Entrypoint,
}

fn preferred_entrypoints(low_power: bool) -> [Entrypoint; 2] {
    if low_power {
        [
            ffi::VAEntrypoint_VAEntrypointEncSliceLP,
            ffi::VAEntrypoint_VAEntrypointEncSlice,
        ]
    } else {
        [
            ffi::VAEntrypoint_VAEntrypointEncSlice,
            ffi::VAEntrypoint_VAEntrypointEncSliceLP,
        ]
    }
}

fn select(
    display: &Display,
    codec: Codec,
    format: PixelFormat,
    low_power: bool,
) -> Result<Option<Selection>, EncodeError> {
    let profiles = display.profiles()?;

    for profile in candidates(codec, format) {
        if !profiles.contains(&profile.va()) {
            continue;
        }

        let entrypoints = display.entrypoints(profile.va())?;

        for entrypoint in preferred_entrypoints(low_power) {
            if !entrypoints.contains(&entrypoint) {
                continue;
            }

            let [rt_formats] = display.attributes(
                profile.va(),
                entrypoint,
                [ffi::VAConfigAttribType_VAConfigAttribRTFormat],
            )?;

            if rt_formats.is_some_and(|formats| formats & rt_format(format) != 0) {
                return Ok(Some(Selection {
                    profile,
                    entrypoint,
                }));
            }
        }
    }

    Ok(None)
}

pub(crate) fn capabilities(vaapi: &VaapiConfig) -> Result<Capabilities, EncodeError> {
    let display = Display::open(&vaapi.device)?;

    let found = Capabilities::probe(BACKEND, |codec, format| {
        Ok(select(&display, codec, format, vaapi.low_power)?.is_some())
    })?;
    let packed = PackedChroma::probe(|codec| largest_picture(&display, &found, codec, vaapi))?;

    Ok(found.with_packed_chroma(packed))
}

fn largest_picture(
    display: &Rc<Display>,
    found: &Capabilities,
    codec: Codec,
    vaapi: &VaapiConfig,
) -> Result<Option<Resolution>, EncodeError> {
    let formats = found
        .formats(codec)
        .filter(|format| format.chroma == ChromaSubsampling::Yuv420);
    let mut largest: Option<Resolution> = None;

    for format in formats {
        let Some(selection) = select(display, codec, format, vaapi.low_power)? else {
            continue;
        };
        let config = Config::new(
            display,
            selection.profile.va(),
            selection.entrypoint,
            &[(
                ffi::VAConfigAttribType_VAConfigAttribRTFormat,
                rt_format(format),
            )],
        )?;

        let limit = size_limits(display, selection, &config)?.max;

        largest = Some(largest.map_or(limit, |largest| largest.smaller_sides(limit)));
    }

    Ok(largest)
}

fn size_limits(
    display: &Display,
    selection: Selection,
    config: &Config,
) -> Result<SizeLimits, EncodeError> {
    let [max_width, max_height] = display.attributes(
        selection.profile.va(),
        selection.entrypoint,
        [
            ffi::VAConfigAttribType_VAConfigAttribMaxPictureWidth,
            ffi::VAConfigAttribType_VAConfigAttribMaxPictureHeight,
        ],
    )?;
    let limits = config.size_limits()?;

    let reported = Resolution::new(
        max_width.unwrap_or(u32::MAX),
        max_height.unwrap_or(u32::MAX),
    );

    Ok(SizeLimits {
        max: limits.max.smaller_sides(reported),
        ..limits
    })
}

const fn rate_control_mode(rate_control: RateControl) -> u32 {
    match rate_control {
        RateControl::Cbr => ffi::VA_RC_CBR,
        RateControl::Vbr { .. } => ffi::VA_RC_VBR,
        RateControl::ConstantQuality { .. } => ffi::VA_RC_CQP,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshDirection {
    Rows,
    Columns,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IntraRefresh {
    direction: RefreshDirection,
    period: u32,
}

impl IntraRefresh {
    fn flags(self) -> u32 {
        match self.direction {
            RefreshDirection::Rows => ffi::VA_ENC_INTRA_REFRESH_ROLLING_ROW,
            RefreshDirection::Columns => ffi::VA_ENC_INTRA_REFRESH_ROLLING_COLUMN,
        }
    }

    fn units(self, resolution: Resolution, block: u32) -> u32 {
        match self.direction {
            RefreshDirection::Rows => resolution.height.div_ceil(block),
            RefreshDirection::Columns => resolution.width.div_ceil(block),
        }
    }

    fn cadence(self, resolution: Resolution, block: u32) -> RefreshCadence {
        RefreshCadence::new(self.units(resolution, block), self.period)
    }
}

struct Device {
    selection: Selection,
    config: Config,
    display: Rc<Display>,
    limits: SizeLimits,
    packed_headers: u32,
    intra_refresh: Option<IntraRefresh>,
    quality_level: Option<u32>,
    long_term_references: bool,
    palette: bool,
}

impl Device {
    fn open(
        video: &VideoConfig,
        vaapi: &VaapiConfig,
        params: &VaapiParams,
    ) -> Result<Self, EncodeError> {
        let display = Display::open(&vaapi.device)?;
        let format = video.stream_pixel_format();

        let selection = select(&display, video.stream_codec(), format, vaapi.low_power)?
            .ok_or_else(|| unsupported(video.stream_codec(), format))?;
        let profile = selection.profile.va();

        let [rate_controls, packed, refresh, quality_levels, av1_features] = display.attributes(
            profile,
            selection.entrypoint,
            [
                ffi::VAConfigAttribType_VAConfigAttribRateControl,
                ffi::VAConfigAttribType_VAConfigAttribEncPackedHeaders,
                ffi::VAConfigAttribType_VAConfigAttribEncIntraRefresh,
                ffi::VAConfigAttribType_VAConfigAttribEncQualityRange,
                ffi::VAConfigAttribType_VAConfigAttribEncAV1,
            ],
        )?;

        let mode = rate_control_mode(vaapi.rate_control);

        if rate_controls.unwrap_or(0) & mode == 0 {
            return Err(EncodeError::RateControlUnsupported {
                backend: BACKEND,
                rate_control: vaapi.rate_control,
            });
        }

        let vendor = display.vendor().unwrap_or_default();
        let quality_level = params.quality_level(&vendor, quality_levels)?;

        let packed_headers = packed.unwrap_or(0) & WANTED_PACKED_HEADERS;
        let period = params.intra_refresh_frames.unwrap_or_else(|| {
            default_refresh_period(selection.profile, video.stream_frame_rate())
        });
        let refresh = refresh.unwrap_or(0);
        let direction = if refresh & ffi::VA_ENC_INTRA_REFRESH_ROLLING_ROW != 0 {
            Some(RefreshDirection::Rows)
        } else if refresh & ffi::VA_ENC_INTRA_REFRESH_ROLLING_COLUMN != 0 {
            Some(RefreshDirection::Columns)
        } else {
            None
        };
        let intra_refresh = direction
            .filter(|_| period != NO_INTRA_REFRESH)
            .map(|direction| IntraRefresh { direction, period });

        let config = Config::new(
            &display,
            profile,
            selection.entrypoint,
            &[
                (
                    ffi::VAConfigAttribType_VAConfigAttribRTFormat,
                    rt_format(format),
                ),
                (ffi::VAConfigAttribType_VAConfigAttribRateControl, mode),
                (
                    ffi::VAConfigAttribType_VAConfigAttribEncPackedHeaders,
                    packed_headers,
                ),
            ],
        )?;

        let limits = size_limits(&display, selection, &config)?;
        let long_term_references = driver_honours_long_term(&vendor);
        let palette = match selection.profile {
            CodecProfile::Av1(_) => params.palette(av1::offers_palette(av1_features))?,
            CodecProfile::H264(_) | CodecProfile::Hevc(_) => false,
        };

        Ok(Self {
            selection,
            config,
            display,
            limits,
            packed_headers,
            intra_refresh,
            quality_level,
            long_term_references,
            palette,
        })
    }
}

fn default_refresh_period(profile: CodecProfile, frame_rate: FrameRate) -> u32 {
    if !profile.decodes_past_a_lost_picture() {
        return NO_INTRA_REFRESH;
    }

    frame_rate
        .numerator
        .div_ceil(frame_rate.denominator.max(1))
        .max(1)
}

#[derive(Clone, Debug)]
struct Settings {
    codec: Codec,
    format: PixelFormat,
    color: ColorSpace,
    siting: ChromaSiting,
    frame_rate: FrameRate,
    vbv_frames: u8,
    resolution: Option<Resolution>,
    bitrate_kbps: u32,
    rate_control: RateControl,
}

impl Settings {
    fn bits_per_second(&self) -> u32 {
        self.peak_kbps().saturating_mul(1000)
    }

    fn peak_kbps(&self) -> u32 {
        match self.rate_control {
            RateControl::Vbr { max_bitrate_kbps } => max_bitrate_kbps.max(self.bitrate_kbps),
            RateControl::Cbr | RateControl::ConstantQuality { .. } => self.bitrate_kbps,
        }
    }

    fn qp(&self) -> Option<u8> {
        match self.rate_control {
            RateControl::ConstantQuality { qp } => Some(qp),
            RateControl::Cbr | RateControl::Vbr { .. } => None,
        }
    }

    fn info(&self, resolution: Resolution, device: &Device) -> StreamInfo {
        StreamInfo {
            resolution,
            format: self.format,
            color: self.color,
            siting: self.siting,
            frame_rate: self.frame_rate,
            peak_kbps: self.peak_kbps(),
            qp: self.qp(),
            long_term_references: device.long_term_references,
            palette: device.palette,
        }
    }
}

enum Stream {
    H264(Box<H264Stream>),
    Hevc(Box<HevcStream>),
    Av1(Box<Av1Stream>),
}

pub(crate) const fn coded_extent(resolution: Resolution) -> Resolution {
    Resolution::new(
        resolution.width.next_multiple_of(RECONSTRUCTED_ALIGNMENT),
        resolution.height.next_multiple_of(RECONSTRUCTED_ALIGNMENT),
    )
}

impl Stream {
    fn new(profile: CodecProfile, info: StreamInfo) -> Self {
        match profile {
            CodecProfile::H264(profile) => Self::H264(Box::new(H264Stream::new(profile, info))),
            CodecProfile::Hevc(profile) => Self::Hevc(Box::new(HevcStream::new(profile, info))),
            CodecProfile::Av1(profile) => Self::Av1(Box::new(Av1Stream::new(profile, info))),
        }
    }

    fn buffers(
        &mut self,
        context: &Context,
        picture: &Picture,
    ) -> Result<CodecBuffers, EncodeError> {
        match self {
            Self::H264(stream) => stream.buffers(context, picture),
            Self::Hevc(stream) => stream.buffers(context, picture),
            Self::Av1(stream) => stream.buffers(context, picture),
        }
    }

    const fn reconstructed_surfaces(profile: CodecProfile) -> usize {
        match profile {
            CodecProfile::Av1(_) => av1::RECONSTRUCTED_SURFACES,
            CodecProfile::H264(_) | CodecProfile::Hevc(_) => long_term::RECONSTRUCTED_SURFACES,
        }
    }

    fn holds(&self, surface: SurfaceId) -> bool {
        match self {
            Self::H264(stream) => stream.holds(surface),
            Self::Hevc(stream) => stream.holds(surface),
            Self::Av1(stream) => stream.holds(surface),
        }
    }

    fn reconstruction<'a>(&self, surfaces: &'a [Surface], current: usize) -> &'a Surface {
        surfaces
            .iter()
            .find(|surface| !self.holds(surface.id()))
            .unwrap_or(&surfaces[current % surfaces.len()])
    }

    fn acknowledge(&mut self, output: OutputIndex) {
        match self {
            Self::H264(stream) => stream.acknowledge(output),
            Self::Hevc(stream) => stream.acknowledge(output),
            Self::Av1(stream) => stream.acknowledge(output),
        }
    }

    fn recover(&mut self, last_good: OutputIndex) -> Option<OutputIndex> {
        match self {
            Self::H264(stream) => stream.recover(last_good),
            Self::Hevc(stream) => stream.recover(last_good),
            Self::Av1(stream) => stream.recover(last_good),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ImportKey {
    device: u64,
    inode: u64,
    modifier: u64,
    resolution: Resolution,
    planes: Vec<Plane>,
}

struct Upload {
    image: Image,
    surface: Surface,
}

struct Session {
    stream: Stream,
    coded: CodedBuffer,
    pool: FramePool,
    context: Context,
    upload: Option<Upload>,
    imports: Vec<(ImportKey, Surface)>,
    recon: Vec<Surface>,
    resolution: Resolution,
    current: usize,
    index: u64,
    needs_keyframe: bool,
    refresh: Option<RefreshCadence>,
}

impl Session {
    fn open(
        device: &Device,
        settings: &Settings,
        resolution: Resolution,
    ) -> Result<Self, EncodeError> {
        if !device.limits.contains(resolution) {
            return Err(EncodeError::ResolutionUnsupported {
                backend: BACKEND,
                resolution,
            });
        }

        let aligned = coded_extent(resolution);
        let format = surface_format(settings.format);

        let recon = (0..Stream::reconstructed_surfaces(device.selection.profile))
            .map(|_| encoder_surface(&device.display, format, aligned))
            .collect::<Result<Vec<_>, _>>()?;
        let ids: Vec<_> = recon.iter().map(Surface::id).collect();
        let context = Context::new(&device.config, aligned.width, aligned.height, &ids)?;
        let capacity = aligned.pixel_count() * coded_bytes_per_pixel_x2(settings.format) / 2
            + CODED_BUFFER_HEADROOM;

        let coded = context.coded(usize::try_from(capacity).unwrap_or(usize::MAX))?;

        Ok(Self {
            stream: Stream::new(device.selection.profile, settings.info(resolution, device)),
            coded,
            pool: FramePool::default(),
            context,
            upload: None,
            imports: Vec::new(),
            recon,
            resolution,
            current: 0,
            index: 0,
            needs_keyframe: true,
            refresh: device.intra_refresh.map(|refresh| {
                refresh.cadence(resolution, device.selection.profile.refresh_block_size())
            }),
        })
    }

    fn read_reconstruction(
        &self,
        display: &Rc<Display>,
        settings: &Settings,
        recon: SurfaceId,
    ) -> Result<SamplePicture, EncodeError> {
        let Some(surface) = self.recon.iter().find(|surface| surface.id() == recon) else {
            return Err(EncodeError::ReconstructionSurfaceMissing);
        };

        display.sync(recon)?;

        let mut image = Image::new(
            display,
            surface_format(settings.format).va_fourcc,
            self.resolution,
        )?;

        let bytes = image.get(surface)?;

        format::unpack(settings.format, &bytes, image.layout(), self.resolution).map_err(|source| {
            EncodeError::ReconstructionUnreadable {
                backend: BACKEND,
                source,
            }
        })
    }

    fn upload(
        &mut self,
        display: &Rc<Display>,
        view: &YuvFrame<'_>,
    ) -> Result<SurfaceId, EncodeError> {
        let upload = match &mut self.upload {
            Some(upload) => upload,

            empty => {
                let format = surface_format(view.format);
                let extent = coded_extent(view.resolution);

                let image = Image::new(display, format.va_fourcc, extent)?;
                let surface = encoder_surface(display, format, extent)?;
                empty.insert(Upload { image, surface })
            }
        };

        let extent = coded_extent(view.resolution);

        upload
            .image
            .write(|data, layout| format::pack(view, data, layout, extent))?;
        upload.image.put(&upload.surface)?;

        Ok(upload.surface.id())
    }

    fn import(
        &mut self,
        display: &Rc<Display>,
        frame: &Frame,
        format: PixelFormat,
    ) -> Result<SurfaceId, EncodeError> {
        let FrameBuffer::DmaBuf {
            fd,
            modifier,
            planes,
            ..
        } = &frame.buffer
        else {
            return Err(EncodeError::CpuFrameRequired { backend: BACKEND });
        };

        let expected_fourcc = dma_buf_fourcc(format);

        if frame.format != expected_fourcc {
            return Err(EncodeError::FrameFormatMismatch {
                backend: BACKEND,
                expected: expected_fourcc,
                actual: frame.format,
            });
        }

        let expected_planes = dma_buf_planes(format);

        if planes.len() != expected_planes {
            return Err(EncodeError::DmaBufPlaneCount {
                fourcc: expected_fourcc,
                expected: expected_planes,
                actual: planes.len(),
            });
        }

        let mut file = File::from(fd.try_clone().map_err(EncodeError::DmaBufInspect)?);

        let metadata = file.metadata().map_err(EncodeError::DmaBufInspect)?;
        let extent = coded_extent(frame.resolution);

        let key = ImportKey {
            device: metadata.dev(),
            inode: metadata.ino(),
            modifier: *modifier,
            resolution: extent,
            planes: planes.clone(),
        };

        if let Some(position) = self.imports.iter().position(|(cached, _)| *cached == key) {
            let entry = self.imports.remove(position);
            let id = entry.1.id();

            self.imports.push(entry);
            return Ok(id);
        }

        let size = file
            .seek(SeekFrom::End(0))
            .map_err(EncodeError::DmaBufInspect)?;
        let layouts: Vec<DmaBufPlaneLayout> = planes
            .iter()
            .map(|plane| DmaBufPlaneLayout {
                offset: plane.offset,
                pitch: plane.stride,
            })
            .collect();

        let surface = imported_surface(
            display,
            surface_format(format),
            &DmaBufImport {
                fd: file.as_fd(),
                size: u32::try_from(size).unwrap_or(u32::MAX),
                modifier: *modifier,
                resolution: extent,
                planes: &layouts,
            },
        )?;

        if self.imports.len() >= IMPORT_CACHE_CAPACITY {
            self.imports.remove(0);
        }

        let id = surface.id();

        self.imports.push((key, surface));

        Ok(id)
    }
}

pub struct VaapiEncoder {
    session: Option<Session>,
    device: Device,
    settings: Settings,
    keyframe_requested: bool,
    rate_changed: bool,
    reconstruction: ReconstructionSlot,
}

unsafe impl Send for VaapiEncoder {}

impl VaapiEncoder {
    pub fn new(
        video: &VideoConfig,
        vaapi: &VaapiConfig,
        siting: ChromaSiting,
    ) -> Result<Self, EncodeError> {
        let params = VaapiParams::parse(&vaapi.params)?;

        if video.color.primaries.h273_code().is_none() {
            return Err(EncodeError::ColorPrimariesUnsignalable {
                backend: BACKEND,
                primaries: video.color.primaries,
            });
        }

        let device = Device::open(video, vaapi, &params)?;

        let settings = Settings {
            codec: video.stream_codec(),
            format: video.stream_pixel_format(),
            color: video.color,
            siting,
            frame_rate: video.stream_frame_rate(),
            vbv_frames: video.vbv_frames,
            resolution: video.resolution,
            bitrate_kbps: video.bitrate_kbps,
            rate_control: vaapi.rate_control,
        };

        let session = settings
            .resolution
            .map(|resolution| Session::open(&device, &settings, resolution))
            .transpose()?;

        Ok(Self {
            session,
            device,
            settings,
            keyframe_requested: false,
            rate_changed: false,
            reconstruction: ReconstructionSlot::Idle,
        })
    }
}

fn rate_buffers(settings: &Settings, context: &Context) -> Result<Vec<Buffer>, EncodeError> {
    let peak = settings.peak_kbps();
    let target_percentage = match settings.rate_control {
        RateControl::ConstantQuality { .. } => return Ok(Vec::new()),
        RateControl::Cbr => 100,

        RateControl::Vbr { .. } => {
            (u64::from(settings.bitrate_kbps) * 100 / u64::from(peak.max(1))).clamp(1, 100)
        }
    };

    let buffer_bits =
        vbv_buffer_kbit(peak, settings.frame_rate, settings.vbv_frames).saturating_mul(1000);
    let window_ms = u64::from(buffer_bits) * 1000 / u64::from(settings.bits_per_second().max(1));

    let mut rate_control = ffi::VAEncMiscParameterRateControl {
        bits_per_second: settings.bits_per_second(),
        target_percentage: u32::try_from(target_percentage).unwrap_or(100),
        window_size: u32::try_from(window_ms.max(1)).unwrap_or(u32::MAX),
        ..Default::default()
    };

    unsafe { rate_control.rc_flags.bits.set_disable_bit_stuffing(1) };

    let hrd = ffi::VAEncMiscParameterHRD {
        initial_buffer_fullness: buffer_bits,
        buffer_size: buffer_bits,
        ..Default::default()
    };

    Ok(vec![
        context.misc(
            ffi::VAEncMiscParameterType_VAEncMiscParameterTypeRateControl,
            &rate_control,
        )?,
        context.misc(ffi::VAEncMiscParameterType_VAEncMiscParameterTypeHRD, &hrd)?,
    ])
}

fn sequence_misc_buffers(
    settings: &Settings,
    quality_level: Option<u32>,
    context: &Context,
) -> Result<Vec<Buffer>, EncodeError> {
    let frame_rate = ffi::VAEncMiscParameterFrameRate {
        framerate: packed_frame_rate(settings.frame_rate),
        ..Default::default()
    };
    let mut buffers = vec![context.misc(
        ffi::VAEncMiscParameterType_VAEncMiscParameterTypeFrameRate,
        &frame_rate,
    )?];

    if let Some(quality_level) = quality_level {
        let quality = ffi::VAEncMiscParameterBufferQualityLevel {
            quality_level,
            ..Default::default()
        };

        buffers.push(context.misc(
            ffi::VAEncMiscParameterType_VAEncMiscParameterTypeQualityLevel,
            &quality,
        )?);
    }

    Ok(buffers)
}

fn refresh_parameters(
    refresh: IntraRefresh,
    region: Option<RefreshRegion>,
) -> ffi::VAEncMiscParameterRIR {
    let mut parameters = ffi::VAEncMiscParameterRIR::default();

    if let Some(region) = region {
        parameters.rir_flags.value = refresh.flags();
        parameters.intra_insertion_location = u16::try_from(region.location).unwrap_or(0);
        parameters.intra_insert_size = u16::try_from(region.size).unwrap_or(u16::MAX);
    }

    parameters
}

fn refresh_buffer(
    context: &Context,
    refresh: IntraRefresh,
    region: Option<RefreshRegion>,
) -> Result<Buffer, EncodeError> {
    let parameters = refresh_parameters(refresh, region);

    context.misc(
        ffi::VAEncMiscParameterType_VAEncMiscParameterTypeRIR,
        &parameters,
    )
}

fn session_for<'a>(
    slot: &'a mut Option<Session>,
    device: &Device,
    settings: &Settings,
    resolution: Resolution,
) -> Result<&'a mut Session, EncodeError> {
    let session = match slot {
        Some(session) => session,
        empty => empty.insert(Session::open(device, settings, resolution)?),
    };

    if session.resolution == resolution {
        Ok(session)
    } else {
        Err(EncodeError::FrameResolutionMismatch {
            backend: BACKEND,
            expected: session.resolution,
            actual: resolution,
        })
    }
}

fn packed_frame_rate(frame_rate: FrameRate) -> u32 {
    let mut numerator = frame_rate.numerator.max(1);
    let mut denominator = frame_rate.denominator.max(1);

    while numerator > 0xffff || denominator > 0xffff {
        numerator = (numerator / 2).max(1);
        denominator = (denominator / 2).max(1);
    }

    if denominator == 1 {
        numerator
    } else {
        numerator | (denominator << 16)
    }
}

impl VaapiEncoder {
    fn encode_surface(
        &mut self,
        resolution: Resolution,
        timestamp: Timestamp,
        prepare: impl FnOnce(&mut Session, &Rc<Display>, &Settings) -> Result<SurfaceId, EncodeError>,
    ) -> Result<Option<EncodedFrame>, EncodeError> {
        let Self {
            session: slot,
            device,
            settings,
            keyframe_requested,
            rate_changed,
            reconstruction,
        } = self;

        if let Some(expected) = settings.resolution
            && resolution != expected
        {
            return Err(EncodeError::FrameResolutionMismatch {
                backend: BACKEND,
                expected,
                actual: resolution,
            });
        }

        let session = session_for(slot, device, settings, resolution)?;
        let input = prepare(session, &device.display, settings)?;

        let requested = std::mem::take(keyframe_requested);
        let keyframe = session.needs_keyframe || requested;

        if keyframe {
            session.index = 0;

            if let Some(cadence) = &mut session.refresh {
                cadence.restart();
            }
        }

        let picture = Picture {
            keyframe,
            index: session.index,
            recon: session
                .stream
                .reconstruction(&session.recon, session.current)
                .id(),
            coded: session.coded.id(),
            bits_per_second: settings.bits_per_second(),
            packed_headers: device.packed_headers,
        };
        let refresh = match (device.intra_refresh, &mut session.refresh) {
            (Some(refresh), Some(cadence)) if !keyframe => Some((refresh, cadence.advance())),
            _ => None,
        };

        let codec_buffers = session.stream.buffers(&session.context, &picture)?;
        let context = &session.context;
        let mut buffers = Vec::new();

        buffers.extend(codec_buffers.sequence);

        if std::mem::take(rate_changed) || keyframe {
            buffers.extend(rate_buffers(settings, context)?);
        }

        if keyframe {
            buffers.extend(sequence_misc_buffers(
                settings,
                device.quality_level,
                context,
            )?);
        }

        if let Some((refresh, region)) = refresh {
            buffers.push(refresh_buffer(context, refresh, region)?);
        }

        buffers.push(codec_buffers.picture);
        buffers.extend(codec_buffers.headers);
        buffers.extend(codec_buffers.slices);

        context.render(input, &buffers)?;
        device.display.sync(input)?;

        let data = session
            .coded
            .read(settings.codec == Codec::Av1, session.pool.take())?;

        drop(buffers);
        reconstruction
            .fill(|| session.read_reconstruction(&device.display, settings, picture.recon));

        session.needs_keyframe = false;
        session.current ^= 1;
        session.index += 1;

        Ok(Some(EncodedFrame {
            codec: settings.codec,
            timestamp,
            keyframe,
            data: session.pool.wrap(data),
        }))
    }
}

impl VideoEncoder for VaapiEncoder {
    fn encode(&mut self, frame: &Frame) -> Result<Option<EncodedFrame>, EncodeError> {
        self.encode_surface(
            frame.resolution,
            frame.timestamp,
            |session, display, settings| match &frame.buffer {
                FrameBuffer::Shm { .. } => {
                    let view = YuvFrame::from_frame(frame, BACKEND, settings.format)?;
                    session.upload(display, &view)
                }

                FrameBuffer::DmaBuf { .. } => session.import(display, frame, settings.format),

                FrameBuffer::OpaqueFd { .. } => {
                    Err(EncodeError::OpaqueFdUnsupported { backend: BACKEND })
                }
            },
        )
    }

    fn reads_planes(&self) -> bool {
        true
    }

    fn encode_planes(
        &mut self,
        planes: &YuvFrame<'_>,
        timestamp: Timestamp,
    ) -> Result<Option<EncodedFrame>, EncodeError> {
        self.encode_surface(
            planes.resolution,
            timestamp,
            |session, display, settings| {
                if planes.format != settings.format {
                    return Err(EncodeError::FrameFormatMismatch {
                        backend: BACKEND,
                        expected: fourcc_for(settings.format),
                        actual: fourcc_for(planes.format),
                    });
                }
                session.upload(display, planes)
            },
        )
    }

    fn request_keyframe(&mut self) {
        self.keyframe_requested = true;
    }

    fn capture_reconstruction(&mut self) -> bool {
        self.reconstruction.arm();
        true
    }

    fn take_reconstruction(&mut self) -> Result<Option<SamplePicture>, EncodeError> {
        self.reconstruction.take()
    }

    fn acknowledge(&mut self, output: OutputIndex) {
        if let Some(session) = &mut self.session {
            session.stream.acknowledge(output);
        }
    }

    fn recover(&mut self, last_good: OutputIndex) -> Recovery {
        let reference = match &mut self.session {
            Some(session) if !self.keyframe_requested => session.stream.recover(last_good),
            _ => None,
        };

        reference.map_or_else(
            || {
                self.keyframe_requested = true;
                Recovery::Keyframe
            },
            Recovery::Reference,
        )
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), EncodeError> {
        if kbps == 0 {
            return Err(EncodeError::BitrateRejected {
                backend: BACKEND,
                kbps,
            });
        }

        self.settings.bitrate_kbps = kbps;
        self.rate_changed = true;

        Ok(())
    }
}
