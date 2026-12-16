mod device;
mod transform;

use std::sync::Arc;

use rusplay_config::{MediaFoundationAdapter, MediaFoundationDecoderConfig};
use rusplay_core::{Codec, EncodedFrame, FormatSet};
use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Graphics::Direct3D11::ID3D11Texture2D,
        Media::MediaFoundation::{
            IMFDXGIBuffer, MF_VERSION, MFSTARTUP_LITE, MFShutdown, MFStartup,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::Interface,
};

use self::{
    device::{Device, SharedPool},
    transform::{Accepted, Output, Transform},
};
use crate::{
    Backend, DecodeError, DecodedBuffer, DecodedFrame, SharedTextureFrame, VideoDecoder,
    color::ColorReader,
    dxva,
    error::{MediaFoundationCall, media_foundation},
};

const CODECS: [Codec; 3] = [Codec::H264, Codec::Hevc, Codec::Av1];

const _: () = {
    use windows::Win32::Media::MediaFoundation::{MFVideoFormat_NV12, MFVideoFormat_P010};

    assert!(MFVideoFormat_NV12.to_u128() == dxva::NV12_SUBTYPE);
    assert!(MFVideoFormat_P010.to_u128() == dxva::P010_SUBTYPE);
};

pub fn adapter_luid(adapter: MediaFoundationAdapter) -> Result<u64, DecodeError> {
    device::adapter_luid(adapter)
}

pub(crate) fn capabilities(
    config: &MediaFoundationDecoderConfig,
) -> Result<FormatSet, DecodeError> {
    let _runtime = Runtime::start()?;
    let device = Device::open(config.adapter)?;
    let surfaces = device.surfaces()?;
    let transforms: Vec<Codec> = CODECS
        .into_iter()
        .filter(|codec| transform::available(*codec))
        .collect();

    Ok(dxva::formats(&surfaces, &transforms))
}

struct Runtime {
    com: bool,
}

impl Runtime {
    fn start() -> Result<Self, DecodeError> {
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com = if initialized == RPC_E_CHANGED_MODE {
            false
        } else {
            initialized
                .ok()
                .map_err(media_foundation(MediaFoundationCall::InitializeCom))?;
            true
        };

        if let Err(source) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) } {
            if com {
                unsafe { CoUninitialize() };
            }

            return Err(DecodeError::MediaFoundation {
                call: MediaFoundationCall::Startup,
                source,
            });
        }
        Ok(Self { com })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        drop(unsafe { MFShutdown() });

        if self.com {
            unsafe { CoUninitialize() };
        }
    }
}

pub struct MediaFoundationDecoder {
    codec: Codec,
    color: ColorReader,
    transform: Transform,
    pool: SharedPool,
    device: Device,
    _runtime: Runtime,
}

impl MediaFoundationDecoder {
    pub fn new(codec: Codec, config: &MediaFoundationDecoderConfig) -> Result<Self, DecodeError> {
        let runtime = Runtime::start()?;
        let device = Device::open(config.adapter)?;

        if dxva::formats(&device.surfaces()?, &[codec]).is_empty() {
            return Err(DecodeError::CodecUnsupported {
                backend: Backend::MediaFoundation,
                codec,
            });
        }

        let transform = Transform::open(codec, &device)?;

        Ok(Self {
            codec,
            color: ColorReader::new(codec),
            transform,
            pool: SharedPool::new(),
            device,
            _runtime: runtime,
        })
    }

    fn pull_newest(&mut self, newest: &mut Option<Output>) -> Result<(), DecodeError> {
        while let Some(output) = self.transform.pull()? {
            *newest = Some(output);
        }
        Ok(())
    }

    fn present(&mut self, output: &Output) -> Result<DecodedFrame, DecodeError> {
        let buffer = unsafe { output.sample.GetBufferByIndex(0) }
            .map_err(media_foundation(MediaFoundationCall::SampleBuffer))?;
        let dxgi: IMFDXGIBuffer = buffer
            .cast()
            .map_err(|_| DecodeError::MediaFoundationOutputNotTexture { codec: self.codec })?;
        let mut raw = std::ptr::null_mut();

        unsafe { dxgi.GetResource(&ID3D11Texture2D::IID, &raw mut raw) }
            .map_err(media_foundation(MediaFoundationCall::TextureOfBuffer))?;

        if raw.is_null() {
            return Err(DecodeError::MediaFoundationOutputNotTexture { codec: self.codec });
        }

        let decoded = unsafe { ID3D11Texture2D::from_raw(raw) };
        let subresource = unsafe { dxgi.GetSubresourceIndex() }
            .map_err(media_foundation(MediaFoundationCall::TextureOfBuffer))?;
        let timestamp = unsafe { output.sample.GetSampleTime() }.map(dxva::timestamp_of);
        let format = output.format;
        let extent = dxva::even_extent(format.visible);

        let slot = self.pool.acquire(&self.device, extent, format.surface)?;

        self.device
            .copy(&slot.texture, &decoded, subresource, extent);
        self.device.wait(self.codec)?;

        Ok(DecodedFrame {
            resolution: format.visible,
            format: format.surface.pixel_format(),
            color: self.color.current(),
            timestamp: timestamp.unwrap_or_default(),
            buffer: DecodedBuffer::SharedTexture(SharedTextureFrame::new(
                Arc::clone(&slot.handle),
                slot.allocation,
            )),
        })
    }
}

impl VideoDecoder for MediaFoundationDecoder {
    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<DecodedFrame>, DecodeError> {
        if frame.codec != self.codec {
            return Err(DecodeError::CodecMismatch {
                expected: self.codec,
                found: frame.codec,
            });
        }

        let data: &[u8] = &frame.data;

        self.color.read(data)?;

        if data.is_empty() {
            return Ok(None);
        }

        let sample = transform::input_sample(data, dxva::sample_time(frame.timestamp))?;
        let mut newest = None;

        if let Accepted::Full(_) = self.transform.push(&sample)? {
            self.pull_newest(&mut newest)?;

            if let Accepted::Full(source) = self.transform.push(&sample)? {
                return Err(DecodeError::MediaFoundation {
                    call: MediaFoundationCall::ProcessInput,
                    source,
                });
            }
        }

        self.pull_newest(&mut newest)?;
        newest.map(|output| self.present(&output)).transpose()
    }

    fn flush(&mut self) -> Result<Vec<DecodedFrame>, DecodeError> {
        self.transform.drain()?;

        let mut frames = Vec::new();

        while let Some(output) = self.transform.pull()? {
            frames.push(self.present(&output)?);
        }
        Ok(frames)
    }
}
