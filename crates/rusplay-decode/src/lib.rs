#[cfg(any(
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvdec",
    all(feature = "mediafoundation", windows)
))]
mod annexb;
#[cfg(any(
    feature = "software",
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvdec",
    all(feature = "mediafoundation", windows)
))]
mod av1;
mod capabilities;
#[cfg(any(feature = "nvdec", all(feature = "mediafoundation", windows)))]
mod color;
#[cfg(any(all(feature = "mediafoundation", windows), test))]
mod dxva;
mod error;
#[cfg(feature = "ffmpeg")]
mod ffmpeg;
#[cfg(all(
    test,
    any(
        feature = "software",
        all(feature = "vaapi", target_os = "linux"),
        feature = "nvdec",
        all(feature = "mediafoundation", windows)
    )
))]
#[path = "../tests/common/mod.rs"]
mod fixtures;
mod frame;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
#[cfg(any(
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvdec",
    all(feature = "mediafoundation", windows)
))]
mod hevc;
#[cfg(all(feature = "mediafoundation", windows))]
mod media_foundation;
#[cfg(any(
    feature = "software",
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvdec",
    all(feature = "mediafoundation", windows),
    feature = "ffmpeg"
))]
mod metadata;
#[cfg(feature = "nvdec")]
mod nvdec;
#[cfg(any(
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvdec",
    all(feature = "mediafoundation", windows)
))]
mod obu;
mod resolve;
#[cfg(any(
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvdec",
    all(feature = "mediafoundation", windows)
))]
mod signal;
#[cfg(feature = "software")]
mod software;
#[cfg(all(feature = "vaapi", target_os = "linux"))]
mod vaapi;

use std::fmt;

use rusplay_config::{
    MediaFoundationDecoderConfig, NvdecDecoderConfig, SoftwareDecoderConfig, VaapiDecoderConfig,
    VideoDecoderConfig,
};
use rusplay_core::{Codec, EncodedFrame};

#[cfg(feature = "nvdec")]
pub use crate::error::CuvidCall;
#[cfg(feature = "ffmpeg")]
pub use crate::error::FfmpegCall;
#[cfg(feature = "ffmpeg")]
pub use crate::ffmpeg::FfmpegDecoder;
#[cfg(windows)]
pub use crate::frame::SharedTextureFrame;
#[cfg(target_os = "linux")]
pub use crate::frame::{DmaBufFrame, DmaBufImage, DmaBufObject, DmaBufPlane};
#[cfg(feature = "nvdec")]
pub use crate::nvdec::NvdecDecoder;
#[cfg(feature = "software")]
pub use crate::software::Rav1dDecoder;
#[cfg(all(feature = "vaapi", target_os = "linux"))]
pub use crate::vaapi::VaapiDecoder;
pub use crate::{
    capabilities::{Capabilities, capabilities},
    error::{Av1SyntaxError, BitstreamUnit, DecodeError},
    frame::{CpuFrame, CpuPlane, DecodedBuffer, DecodedFrame, DrmFourcc},
    resolve::{PresentingGpu, resolve},
};
#[cfg(all(feature = "mediafoundation", windows))]
pub use crate::{
    error::MediaFoundationCall,
    media_foundation::{MediaFoundationDecoder, adapter_luid},
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Backend {
    Vaapi,
    Nvdec,
    MediaFoundation,
    Software,
}

impl Backend {
    pub const fn of(config: &VideoDecoderConfig) -> Option<Self> {
        match config {
            VideoDecoderConfig::Auto(_) => None,
            VideoDecoderConfig::Vaapi(_) => Some(Self::Vaapi),
            VideoDecoderConfig::Nvdec(_) => Some(Self::Nvdec),
            VideoDecoderConfig::MediaFoundation(_) => Some(Self::MediaFoundation),
            VideoDecoderConfig::Software(_) => Some(Self::Software),
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Vaapi => "vaapi",
            Self::Nvdec => "nvdec",
            Self::MediaFoundation => "media-foundation",
            Self::Software => "software",
        })
    }
}

pub trait VideoDecoder {
    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<DecodedFrame>, DecodeError>;

    fn flush(&mut self) -> Result<Vec<DecodedFrame>, DecodeError> {
        Ok(Vec::new())
    }
}

pub fn open(
    codec: Codec,
    config: &VideoDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    match config {
        VideoDecoderConfig::Auto(_) => match resolve(config, &PresentingGpu::default()) {
            VideoDecoderConfig::Auto(_) => Err(DecodeError::NoDecoderAvailable),
            resolved => open(codec, &resolved),
        },
        VideoDecoderConfig::Vaapi(vaapi) => open_vaapi(codec, vaapi),
        VideoDecoderConfig::Nvdec(nvdec) => open_nvdec(codec, nvdec),

        VideoDecoderConfig::MediaFoundation(media_foundation) => {
            open_media_foundation(codec, media_foundation)
        }

        VideoDecoderConfig::Software(software) => open_software(codec, software),
    }
}

#[cfg(all(feature = "vaapi", target_os = "linux"))]
fn open_vaapi(
    codec: Codec,
    config: &VaapiDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Ok(Box::new(VaapiDecoder::new(codec, config)?))
}

#[cfg(not(all(feature = "vaapi", target_os = "linux")))]
fn open_vaapi(
    _codec: Codec,
    _config: &VaapiDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Err(DecodeError::BackendNotCompiled {
        backend: Backend::Vaapi,
    })
}

#[cfg(feature = "nvdec")]
fn open_nvdec(
    codec: Codec,
    config: &NvdecDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Ok(Box::new(NvdecDecoder::new(codec, config)?))
}

#[cfg(not(feature = "nvdec"))]
fn open_nvdec(
    _codec: Codec,
    _config: &NvdecDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Err(DecodeError::BackendNotCompiled {
        backend: Backend::Nvdec,
    })
}

#[cfg(all(feature = "mediafoundation", windows))]
fn open_media_foundation(
    codec: Codec,
    config: &MediaFoundationDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Ok(Box::new(MediaFoundationDecoder::new(codec, config)?))
}

#[cfg(not(all(feature = "mediafoundation", windows)))]
fn open_media_foundation(
    _codec: Codec,
    _config: &MediaFoundationDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Err(DecodeError::BackendNotCompiled {
        backend: Backend::MediaFoundation,
    })
}

#[cfg(any(feature = "software", feature = "ffmpeg"))]
fn open_software(
    codec: Codec,
    config: &SoftwareDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    match codec {
        Codec::Av1 => open_av1(config),
        Codec::H264 | Codec::Hevc => open_h26x(codec, config),
    }
}

#[cfg(not(any(feature = "software", feature = "ffmpeg")))]
fn open_software(
    _codec: Codec,
    _config: &SoftwareDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Err(DecodeError::BackendNotCompiled {
        backend: Backend::Software,
    })
}

#[cfg(all(any(feature = "software", feature = "ffmpeg"), feature = "software"))]
fn open_av1(config: &SoftwareDecoderConfig) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Ok(Box::new(Rav1dDecoder::new(config)?))
}

#[cfg(all(
    any(feature = "software", feature = "ffmpeg"),
    not(feature = "software")
))]
fn open_av1(_config: &SoftwareDecoderConfig) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Err(DecodeError::CodecUnsupported {
        backend: Backend::Software,
        codec: Codec::Av1,
    })
}

#[cfg(all(any(feature = "software", feature = "ffmpeg"), feature = "ffmpeg"))]
fn open_h26x(
    codec: Codec,
    config: &SoftwareDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Ok(Box::new(FfmpegDecoder::new(codec, config)?))
}

#[cfg(all(any(feature = "software", feature = "ffmpeg"), not(feature = "ffmpeg")))]
fn open_h26x(
    codec: Codec,
    _config: &SoftwareDecoderConfig,
) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    Err(DecodeError::CodecUnsupported {
        backend: Backend::Software,
        codec,
    })
}

#[cfg(all(test, all(feature = "vaapi", target_os = "linux")))]
mod hardware;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvdec_open_matches_its_feature() {
        let config = VideoDecoderConfig::Nvdec(NvdecDecoderConfig::default());

        let result = open(Codec::Hevc, &config);

        if cfg!(feature = "nvdec") {
            assert!(!matches!(
                result,
                Err(DecodeError::BackendNotCompiled { .. })
            ));
        } else {
            assert!(matches!(
                result,
                Err(DecodeError::BackendNotCompiled {
                    backend: Backend::Nvdec
                })
            ));
        }
    }

    #[test]
    fn software_backend_matches_its_feature() {
        let config = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());

        let av1 = open(Codec::Av1, &config);
        let h264 = open(Codec::H264, &config);

        if cfg!(feature = "software") {
            assert!(av1.is_ok());
        } else if cfg!(feature = "ffmpeg") {
            assert!(matches!(
                av1,
                Err(DecodeError::CodecUnsupported {
                    backend: Backend::Software,
                    codec: Codec::Av1,
                })
            ));
        } else {
            assert!(matches!(
                av1,
                Err(DecodeError::BackendNotCompiled {
                    backend: Backend::Software
                })
            ));
        }

        #[cfg(feature = "ffmpeg")]
        assert!(
            h264.is_ok()
                || matches!(
                    h264,
                    Err(DecodeError::FfmpegDecoderMissing { codec: Codec::H264 })
                )
        );
        #[cfg(all(not(feature = "ffmpeg"), feature = "software"))]
        assert!(matches!(
            h264,
            Err(DecodeError::CodecUnsupported {
                backend: Backend::Software,
                codec: Codec::H264,
            })
        ));
        #[cfg(not(any(feature = "ffmpeg", feature = "software")))]
        assert!(matches!(
            h264,
            Err(DecodeError::BackendNotCompiled {
                backend: Backend::Software
            })
        ));
    }

    #[test]
    fn vaapi_open_matches_its_feature() {
        let config = VideoDecoderConfig::Vaapi(VaapiDecoderConfig {
            device: "/dev/dri/rusplay-missing-node".into(),
            ..VaapiDecoderConfig::default()
        });

        let result = open(Codec::Av1, &config);

        if cfg!(all(feature = "vaapi", target_os = "linux")) {
            assert!(matches!(&result, Err(error) if crate::error::is_device_open(error)));
        } else {
            assert!(matches!(
                result,
                Err(DecodeError::BackendNotCompiled {
                    backend: Backend::Vaapi
                })
            ));
        }
    }

    #[test]
    fn media_foundation_off_windows_is_not_compiled() {
        if cfg!(all(feature = "mediafoundation", windows)) {
            return;
        }

        let config = VideoDecoderConfig::MediaFoundation(MediaFoundationDecoderConfig::default());

        assert!(matches!(
            open(Codec::H264, &config),
            Err(DecodeError::BackendNotCompiled {
                backend: Backend::MediaFoundation
            })
        ));
        assert!(matches!(
            capabilities(&config),
            Err(DecodeError::BackendNotCompiled {
                backend: Backend::MediaFoundation
            })
        ));
    }

    #[test]
    fn backend_follows_the_config() {
        assert_eq!(Backend::of(&VideoDecoderConfig::default()), None);
        assert_eq!(
            Backend::of(&VideoDecoderConfig::Software(
                rusplay_config::SoftwareDecoderConfig::default()
            )),
            Some(Backend::Software)
        );
    }
}
