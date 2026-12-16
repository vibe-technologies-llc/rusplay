mod config;
mod driver;
mod ffi;
pub(crate) mod layout;
mod params;
#[cfg(test)]
mod tests;

#[cfg(windows)]
use std::os::windows::io::{AsHandle, BorrowedHandle};
use std::{ffi::c_void, ptr, rc::Rc};
#[cfg(unix)]
use std::{
    fs::File,
    io::{Seek, SeekFrom},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::MetadataExt,
    },
};

use rusplay_config::{NvencConfig, VideoConfig};
use rusplay_core::{
    BitDepth, ChromaSiting, ChromaSubsampling, Codec, EncodedFrame, Frame, FrameBuffer,
    PixelFormat, Plane, Resolution,
};

use crate::{
    Backend, Capabilities, EncodeError, VideoEncoder,
    input::YuvFrame,
    nvenc::{
        config::{
            Features, NativeHdr, Payload, Settings, codec_guid, configure, initialize_params,
            native_hdr, preset_guid, profile, rate_control_supported, sei_payloads, tuning_info,
        },
        driver::{
            Bitstream, CudaContext, DevicePlane, Driver, Encoder, ExternalBuffer, ExternalMemory,
            InputBuffer, LibraryNames, Registration, SYSTEM_LIBRARIES,
        },
        ffi::{Guid, Plain},
        layout::{DmaBufLayout, Layout, buffer_format, dma_buf_fourcc, dma_buf_layout, pack},
        params::NvencParams,
    },
    pool::FramePool,
};

const BACKEND: Backend = Backend::Nvenc;
const IMPORT_CACHE_CAPACITY: usize = 16;

const fn unsupported(format: PixelFormat) -> EncodeError {
    if matches!(format.chroma, ChromaSubsampling::Yuv420) {
        EncodeError::BitDepthUnsupported {
            backend: BACKEND,
            depth: format.depth,
        }
    } else {
        EncodeError::ChromaUnsupported {
            backend: BACKEND,
            chroma: format.chroma,
        }
    }
}

struct Probe<'a> {
    encoder: &'a Encoder,
    codecs: Vec<Guid>,
}

impl<'a> Probe<'a> {
    fn new(encoder: &'a Encoder) -> Result<Self, EncodeError> {
        Ok(Self {
            encoder,
            codecs: encoder.codecs()?,
        })
    }

    fn has_codec(&self, codec: Codec) -> bool {
        self.codecs.contains(&codec_guid(codec))
    }

    fn supports(&self, codec: Codec, format: PixelFormat) -> Result<bool, EncodeError> {
        let (Some(_), Some(buffer)) = (profile(codec, format), buffer_format(format)) else {
            return Ok(false);
        };

        if !self.has_codec(codec) {
            return Ok(false);
        }

        let guid = codec_guid(codec);

        if !self.encoder.input_formats(guid)?.contains(&buffer) {
            return Ok(false);
        }

        let chroma_caps = match format.chroma {
            ChromaSubsampling::Yuv420 => None,
            ChromaSubsampling::Yuv422 => Some(ffi::CAPS_SUPPORT_YUV422_ENCODE),
            ChromaSubsampling::Yuv444 => Some(ffi::CAPS_SUPPORT_YUV444_ENCODE),
        };

        if let Some(query) = chroma_caps
            && self.encoder.caps(guid, query)? == 0
        {
            return Ok(false);
        }

        Ok(format.depth == BitDepth::Eight
            || self.encoder.caps(guid, ffi::CAPS_SUPPORT_10BIT_ENCODE)? != 0)
    }
}

pub(crate) fn capabilities(nvenc: &NvencConfig) -> Result<Capabilities, EncodeError> {
    capabilities_with(nvenc, SYSTEM_LIBRARIES)
}

fn capabilities_with(
    nvenc: &NvencConfig,
    libraries: LibraryNames,
) -> Result<Capabilities, EncodeError> {
    let driver = Driver::load(libraries)?;
    let context = CudaContext::new(&driver, nvenc.gpu_index)?;
    let _current = context.enter()?;
    let encoder = Encoder::open(Rc::clone(&context))?;
    let probe = Probe::new(&encoder)?;

    Capabilities::probe(BACKEND, |codec, format| probe.supports(codec, format))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Limits {
    min: Resolution,
    max: Resolution,
}

impl Limits {
    const fn contains(self, resolution: Resolution) -> bool {
        resolution.width >= self.min.width
            && resolution.height >= self.min.height
            && resolution.width <= self.max.width
            && resolution.height <= self.max.height
    }
}

fn caps_u32(encoder: &Encoder, codec: Guid, query: u32) -> Result<u32, EncodeError> {
    Ok(u32::try_from(encoder.caps(codec, query)?).unwrap_or(0))
}

struct Device {
    config: Box<ffi::Config>,
    limits: Limits,
    encoder: Rc<Encoder>,
    context: Rc<CudaContext>,
}

impl Device {
    fn open(
        settings: &Settings,
        nvenc: &NvencConfig,
        libraries: LibraryNames,
    ) -> Result<Self, EncodeError> {
        let driver = Driver::load(libraries)?;
        let context = CudaContext::new(&driver, nvenc.gpu_index)?;
        let _current = context.enter()?;
        let encoder = Encoder::open(Rc::clone(&context))?;

        let probe = Probe::new(&encoder)?;

        if !probe.has_codec(settings.codec) {
            return Err(EncodeError::CodecUnsupported {
                backend: BACKEND,
                codec: settings.codec,
            });
        }

        if !probe.supports(settings.codec, settings.format)? {
            return Err(unsupported(settings.format));
        }

        let guid = codec_guid(settings.codec);
        let modes = encoder.caps(guid, ffi::CAPS_SUPPORTED_RATECONTROL_MODES)?;

        if !rate_control_supported(modes, settings.rate_control) {
            return Err(EncodeError::RateControlUnsupported {
                backend: BACKEND,
                rate_control: settings.rate_control,
            });
        }

        let features = Features {
            intra_refresh: encoder.caps(guid, ffi::CAPS_SUPPORT_INTRA_REFRESH)? != 0,
            temporal_aq: encoder.caps(guid, ffi::CAPS_SUPPORT_TEMPORAL_AQ)? != 0,
        };
        let limits = Limits {
            min: Resolution::new(
                caps_u32(&encoder, guid, ffi::CAPS_WIDTH_MIN)?,
                caps_u32(&encoder, guid, ffi::CAPS_HEIGHT_MIN)?,
            ),
            max: Resolution::new(
                caps_u32(&encoder, guid, ffi::CAPS_WIDTH_MAX)?,
                caps_u32(&encoder, guid, ffi::CAPS_HEIGHT_MAX)?,
            ),
        };

        let mut config = Box::new(encoder.preset_config(
            guid,
            preset_guid(settings.preset),
            tuning_info(settings.tuning),
        )?);

        configure(&mut config, settings, features);
        drop(probe);

        Ok(Self {
            config,
            limits,
            encoder,
            context: Rc::clone(&context),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportSource {
    #[cfg(unix)]
    DmaBuf {
        device: u64,
        inode: u64,
    },
    Opaque {
        allocation: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ImportKey {
    source: ImportSource,
    resolution: Resolution,
    planes: Vec<Plane>,
}

#[derive(Debug)]
enum ExternalHandle<'a> {
    #[cfg(unix)]
    Fd(BorrowedFd<'a>),
    #[cfg(windows)]
    Win32 {
        handle: BorrowedHandle<'a>,
        memory: OpaqueMemory,
    },
}

#[derive(Debug)]
struct ImportRequest<'a> {
    handle: ExternalHandle<'a>,
    planes: &'a [Plane],
    opaque: Option<OpaqueMemory>,
}

#[cfg(test)]
impl ImportRequest<'_> {
    #[cfg_attr(windows, allow(clippy::unnecessary_wraps))]
    fn memory(&self) -> Option<OpaqueMemory> {
        match self.handle {
            #[cfg(unix)]
            ExternalHandle::Fd(_) => self.opaque,
            #[cfg(windows)]
            ExternalHandle::Win32 { memory, .. } => Some(memory),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OpaqueMemory {
    allocation: u64,
    size: u64,
    dedicated: bool,
}

fn import_request(frame: &Frame, format: PixelFormat) -> Result<ImportRequest<'_>, EncodeError> {
    let request = match &frame.buffer {
        FrameBuffer::Shm { .. } => {
            return Err(EncodeError::CpuFrameRequired { backend: BACKEND });
        }

        #[cfg(unix)]
        FrameBuffer::DmaBuf {
            fd,
            modifier,
            planes,
            ..
        } => {
            if *modifier != layout::LINEAR_MODIFIER {
                return Err(EncodeError::DmaBufModifierUnsupported {
                    backend: BACKEND,
                    modifier: *modifier,
                });
            }
            ImportRequest {
                handle: ExternalHandle::Fd(fd.as_fd()),
                planes,
                opaque: None,
            }
        }

        #[cfg(unix)]
        FrameBuffer::OpaqueFd {
            fd,
            allocation,
            size,
            dedicated,
            planes,
        } => ImportRequest {
            handle: ExternalHandle::Fd(fd.as_fd()),
            planes,
            opaque: Some(OpaqueMemory {
                allocation: *allocation,
                size: *size,
                dedicated: *dedicated,
            }),
        },
        #[cfg(windows)]
        FrameBuffer::SharedMemory {
            handle,
            allocation,
            size,
            planes,
        } => ImportRequest {
            handle: ExternalHandle::Win32 {
                handle: handle.as_handle(),
                memory: OpaqueMemory {
                    allocation: *allocation,
                    size: *size,
                    dedicated: true,
                },
            },
            planes,
            opaque: None,
        },

        #[cfg(windows)]
        FrameBuffer::SharedTexture { .. } => {
            return Err(EncodeError::SharedTextureUnsupported { backend: BACKEND });
        }
    };

    let expected = dma_buf_fourcc(format);

    if frame.format != expected {
        return Err(EncodeError::FrameFormatMismatch {
            backend: BACKEND,
            expected,
            actual: frame.format,
        });
    }

    Ok(request)
}

fn check_opaque_size(opaque: OpaqueMemory, layout: DmaBufLayout) -> Result<(), EncodeError> {
    if opaque.size < layout.len {
        return Err(EncodeError::OpaqueFdTooShort {
            needed: layout.len,
            actual: opaque.size,
        });
    }
    Ok(())
}

struct Import {
    key: ImportKey,
    registration: Registration,
    _buffer: ExternalBuffer,
    pitch: u32,
}

#[derive(Clone, Copy, Debug)]
struct Input {
    buffer: *mut c_void,
    pitch: u32,
    format: u32,
}

struct Session {
    imports: Vec<Import>,
    upload: Option<InputBuffer>,
    bitstream: Bitstream,
    pool: FramePool,
    config: Box<ffi::Config>,
    resolution: Resolution,
    frame_index: u32,
    needs_keyframe: bool,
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

        let mut config = device.config.clone();

        let mut init = initialize_params(settings, resolution, &mut config);

        device.encoder.initialize(&mut init)?;

        let bitstream = Bitstream::create(&device.encoder)?;

        Ok(Self {
            imports: Vec::new(),
            upload: None,
            bitstream,
            pool: FramePool::default(),
            config,
            resolution,
            frame_index: 0,
            needs_keyframe: true,
        })
    }

    fn reconfigure(&mut self, device: &Device, settings: &Settings) -> Result<(), EncodeError> {
        config::apply_rate(&mut self.config.rc_params, settings.rate_values());

        let mut params = ffi::ReconfigureParams::zeroed();

        params.version = ffi::RECONFIGURE_PARAMS_VER;
        params.re_init_encode_params =
            initialize_params(settings, self.resolution, &mut self.config);

        device.encoder.reconfigure(&mut params)
    }

    fn upload(
        &mut self,
        encoder: &Rc<Encoder>,
        view: &YuvFrame<'_>,
        format: PixelFormat,
    ) -> Result<Input, EncodeError> {
        let buffer_format = buffer_format(format).ok_or_else(|| unsupported(format))?;
        let upload = match &mut self.upload {
            Some(upload) => upload,
            empty => empty.insert(InputBuffer::create(
                encoder,
                self.resolution,
                buffer_format,
            )?),
        };

        let rows = Layout::of(format).rows(self.resolution.height);
        let pitch = upload.write(rows, |data, pitch| pack(view, data, pitch))?;

        Ok(Input {
            buffer: upload.pointer(),
            pitch,
            format: upload.format,
        })
    }

    fn import(
        &mut self,
        device: &Device,
        frame: &Frame,
        format: PixelFormat,
    ) -> Result<usize, EncodeError> {
        let request = import_request(frame, format)?;
        let layout = dma_buf_layout(format, frame.resolution, request.planes)?;
        let buffer_format = buffer_format(format).ok_or_else(|| unsupported(format))?;

        let pending = PendingImport::prepare(request.handle, request.opaque, layout)?;
        let key = ImportKey {
            source: pending.source,
            resolution: frame.resolution,
            planes: request.planes.to_vec(),
        };

        if let Some(position) = self.imports.iter().position(|cached| cached.key == key) {
            let entry = self.imports.remove(position);

            self.imports.push(entry);
            return Ok(self.imports.len() - 1);
        }

        let buffer = pending.import(&device.context)?;
        let registration = Registration::register(
            &device.encoder,
            DevicePlane {
                pointer: buffer.pointer() + layout.base,
                resolution: frame.resolution,
                pitch: layout.pitch,
                format: buffer_format,
            },
        )?;

        if self.imports.len() >= IMPORT_CACHE_CAPACITY {
            self.imports.remove(0);
        }

        self.imports.push(Import {
            key,
            registration,
            _buffer: buffer,
            pitch: layout.pitch,
        });

        Ok(self.imports.len() - 1)
    }
}

struct PendingImport<'a> {
    source: ImportSource,
    handle: ExternalHandle<'a>,
    memory: ExternalMemory,
}

impl<'a> PendingImport<'a> {
    fn prepare(
        handle: ExternalHandle<'a>,
        opaque: Option<OpaqueMemory>,
        layout: DmaBufLayout,
    ) -> Result<Self, EncodeError> {
        if let Some(opaque) = opaque {
            check_opaque_size(opaque, layout)?;
            return Ok(Self {
                source: ImportSource::Opaque {
                    allocation: opaque.allocation,
                },
                handle,
                memory: ExternalMemory {
                    size: opaque.size,
                    dedicated: opaque.dedicated,
                },
            });
        }

        match handle {
            #[cfg(unix)]
            ExternalHandle::Fd(fd) => {
                let mut file = File::from(
                    fd.try_clone_to_owned()
                        .map_err(EncodeError::DmaBufInspect)?,
                );

                let metadata = file.metadata().map_err(EncodeError::DmaBufInspect)?;
                let size = file
                    .seek(SeekFrom::End(0))
                    .map_err(EncodeError::DmaBufInspect)?;

                if size < layout.len {
                    return Err(EncodeError::DmaBufTooShort {
                        needed: layout.len,
                        actual: size,
                    });
                }

                Ok(Self {
                    source: ImportSource::DmaBuf {
                        device: metadata.dev(),
                        inode: metadata.ino(),
                    },
                    handle,
                    memory: ExternalMemory {
                        size,
                        dedicated: false,
                    },
                })
            }

            #[cfg(windows)]
            ExternalHandle::Win32 { memory, .. } => {
                check_opaque_size(memory, layout)?;
                Ok(Self {
                    source: ImportSource::Opaque {
                        allocation: memory.allocation,
                    },
                    handle,
                    memory: ExternalMemory {
                        size: memory.size,
                        dedicated: memory.dedicated,
                    },
                })
            }
        }
    }

    fn import(self, context: &Rc<CudaContext>) -> Result<ExternalBuffer, EncodeError> {
        match self.handle {
            #[cfg(unix)]
            ExternalHandle::Fd(fd) => ExternalBuffer::import(
                context,
                fd.try_clone_to_owned()
                    .map_err(EncodeError::DmaBufInspect)?,
                self.memory,
            ),

            #[cfg(windows)]
            ExternalHandle::Win32 { handle, .. } => {
                ExternalBuffer::import_win32(context, handle, self.memory)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Picture {
    keyframe: bool,
    index: u32,
    timestamp: u64,
    resolution: Resolution,
}

fn sei_array(payloads: &mut [Payload]) -> Vec<ffi::SeiPayload> {
    payloads
        .iter_mut()
        .map(|payload| ffi::SeiPayload {
            payload_size: u32::try_from(payload.bytes.len()).unwrap_or(u32::MAX),
            payload_type: payload.kind,
            payload: payload.bytes.as_mut_ptr(),
        })
        .collect()
}

struct Metadata<'a> {
    sei: &'a mut [ffi::SeiPayload],
    native: &'a mut NativeHdr,
}

fn picture_params(
    codec: Codec,
    picture: Picture,
    input: Input,
    output: *mut c_void,
    metadata: Metadata<'_>,
) -> ffi::PicParams {
    let mut params = ffi::PicParams::zeroed();

    params.version = ffi::PIC_PARAMS_VER;
    params.input_width = picture.resolution.width;
    params.input_height = picture.resolution.height;
    params.input_pitch = input.pitch;
    params.frame_idx = picture.index;
    params.input_time_stamp = picture.timestamp;
    params.input_buffer = input.buffer;
    params.output_bitstream = output;
    params.buffer_fmt = input.format;
    params.picture_struct = ffi::PIC_STRUCT_FRAME;

    if picture.keyframe {
        params.encode_pic_flags = ffi::PIC_FLAG_FORCE_IDR | ffi::PIC_FLAG_OUTPUT_SPSPPS;
    }

    let Metadata { sei, native } = metadata;
    let count = u32::try_from(sei.len()).unwrap_or(u32::MAX);
    let array = if sei.is_empty() {
        ptr::null_mut()
    } else {
        sei.as_mut_ptr()
    };

    match codec {
        Codec::H264 => {
            let mut h264 = ffi::PicParamsH264::zeroed();

            h264.sei_payload_array_cnt = count;
            h264.sei_payload_array = array;
            params.codec.h264 = h264;
        }

        Codec::Hevc => {
            let mut hevc = ffi::PicParamsHevc::zeroed();

            hevc.sei_payload_array_cnt = count;
            hevc.sei_payload_array = array;
            hevc.mastering_display = native.mastering_ptr();
            hevc.max_cll = native.content_light_ptr();
            params.codec.hevc = hevc;
        }

        Codec::Av1 => {
            let mut av1 = ffi::PicParamsAv1::zeroed();

            av1.mastering_display = native.mastering_ptr();
            av1.max_cll = native.content_light_ptr();
            params.codec.av1 = av1;
        }
    }

    params
}

pub struct NvencEncoder {
    session: Option<Session>,
    device: Device,
    settings: Settings,
    native_hdr: NativeHdr,
    keyframe_requested: bool,
    rate_changed: bool,
}

unsafe impl Send for NvencEncoder {}

impl NvencEncoder {
    pub fn new(
        video: &VideoConfig,
        nvenc: &NvencConfig,
        siting: ChromaSiting,
    ) -> Result<Self, EncodeError> {
        Self::new_with(video, nvenc, siting, SYSTEM_LIBRARIES)
    }

    fn new_with(
        video: &VideoConfig,
        nvenc: &NvencConfig,
        siting: ChromaSiting,
        libraries: LibraryNames,
    ) -> Result<Self, EncodeError> {
        let params = NvencParams::parse(&nvenc.params)?;

        if video.color.primaries.h273_code().is_none() {
            return Err(EncodeError::ColorPrimariesUnsignalable {
                backend: BACKEND,
                primaries: video.color.primaries,
            });
        }

        let settings = Settings {
            codec: video.stream_codec(),
            format: video.stream_pixel_format(),
            color: video.color,
            siting,
            frame_rate: video.stream_frame_rate(),
            vbv_frames: video.vbv_frames,
            resolution: video.resolution,
            bitrate_kbps: video.bitrate_kbps,
            rate_control: nvenc.rate_control,
            preset: nvenc.preset,
            tuning: nvenc.tuning,
            params,
        };
        let device = Device::open(&settings, nvenc, libraries)?;

        let session = {
            let _current = device.context.enter()?;
            settings
                .resolution
                .map(|resolution| Session::open(&device, &settings, resolution))
                .transpose()?
        };

        Ok(Self {
            session,
            device,
            native_hdr: native_hdr(settings.codec, &settings.color.hdr),
            settings,
            keyframe_requested: false,
            rate_changed: false,
        })
    }
}

impl Drop for NvencEncoder {
    fn drop(&mut self) {
        let _current = self.device.context.enter();

        self.session = None;
    }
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

impl VideoEncoder for NvencEncoder {
    fn encode(&mut self, frame: &Frame) -> Result<Option<EncodedFrame>, EncodeError> {
        let Self {
            session: slot,
            device,
            settings,
            native_hdr: native,
            keyframe_requested,
            rate_changed,
        } = self;

        if let Some(expected) = settings.resolution
            && frame.resolution != expected
        {
            return Err(EncodeError::FrameResolutionMismatch {
                backend: BACKEND,
                expected,
                actual: frame.resolution,
            });
        }

        let _current = device.context.enter()?;
        let session = session_for(slot, device, settings, frame.resolution)?;

        if std::mem::take(rate_changed) {
            session.reconfigure(device, settings)?;
        }

        let requested = std::mem::take(keyframe_requested);
        let keyframe = session.needs_keyframe || requested;
        let mut payloads = if keyframe {
            sei_payloads(settings.codec, &settings.color.hdr)
        } else {
            Vec::new()
        };

        let mut sei = sei_array(&mut payloads);
        let picture = Picture {
            keyframe,
            index: session.frame_index,
            timestamp: frame.timestamp.as_micros(),
            resolution: frame.resolution,
        };

        let coded = if let FrameBuffer::Shm { .. } = &frame.buffer {
            let view = YuvFrame::from_frame(frame, BACKEND, settings.format)?;
            let input = session.upload(&device.encoder, &view, settings.format)?;
            let mut params = picture_params(
                settings.codec,
                picture,
                input,
                session.bitstream.pointer(),
                Metadata {
                    sei: &mut sei,
                    native,
                },
            );

            device.encoder.encode(&mut params)?;
            session
                .bitstream
                .read(settings.codec == Codec::Av1, session.pool.take())?
        } else {
            let index = session.import(device, frame, settings.format)?;
            let import = &session.imports[index];
            let mapped = import.registration.map()?;

            let input = Input {
                buffer: mapped.input,
                pitch: import.pitch,
                format: mapped.format,
            };
            let mut params = picture_params(
                settings.codec,
                picture,
                input,
                session.bitstream.pointer(),
                Metadata {
                    sei: &mut sei,
                    native,
                },
            );

            device.encoder.encode(&mut params)?;

            let coded = session
                .bitstream
                .read(settings.codec == Codec::Av1, session.pool.take())?;

            drop(mapped);
            coded
        };

        session.needs_keyframe = false;
        session.frame_index = session.frame_index.wrapping_add(1);

        if coded.data.is_empty() {
            session.pool.give_back(coded.data);
            return Ok(None);
        }
        Ok(Some(EncodedFrame {
            codec: settings.codec,
            timestamp: frame.timestamp,
            keyframe: keyframe || coded.picture_type == ffi::PIC_TYPE_IDR,
            data: session.pool.wrap(coded.data),
        }))
    }

    fn request_keyframe(&mut self) {
        self.keyframe_requested = true;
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
