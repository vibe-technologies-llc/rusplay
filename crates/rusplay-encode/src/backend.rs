use std::fmt;

use rusplay_config::VideoEncoderConfig;
use rusplay_core::Codec;

use crate::EncodeError;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Backend {
    Vaapi,
    Nvenc,
    MediaFoundation,
    X264,
    X265,
    SvtAv1,
}

impl Backend {
    pub const fn supports(self, codec: Codec) -> bool {
        match self {
            Self::Vaapi | Self::Nvenc | Self::MediaFoundation => true,
            Self::X264 => matches!(codec, Codec::H264),
            Self::X265 => matches!(codec, Codec::Hevc),
            Self::SvtAv1 => matches!(codec, Codec::Av1),
        }
    }

    pub fn check_codec(self, codec: Codec) -> Result<(), EncodeError> {
        if self.supports(codec) {
            Ok(())
        } else {
            Err(EncodeError::CodecUnsupported {
                backend: self,
                codec,
            })
        }
    }
}

impl Backend {
    pub const fn of(config: &VideoEncoderConfig) -> Option<Self> {
        match config {
            VideoEncoderConfig::Auto(_) => None,
            VideoEncoderConfig::Vaapi(_) => Some(Self::Vaapi),
            VideoEncoderConfig::Nvenc(_) => Some(Self::Nvenc),
            VideoEncoderConfig::MediaFoundation(_) => Some(Self::MediaFoundation),
            VideoEncoderConfig::X264(_) => Some(Self::X264),
            VideoEncoderConfig::X265(_) => Some(Self::X265),
            VideoEncoderConfig::SvtAv1(_) => Some(Self::SvtAv1),
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Vaapi => "vaapi",
            Self::Nvenc => "nvenc",
            Self::MediaFoundation => "media-foundation",
            Self::X264 => "x264",
            Self::X265 => "x265",
            Self::SvtAv1 => "svt-av1",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_backends_are_single_codec() {
        assert!(Backend::X264.supports(Codec::H264));
        assert!(!Backend::X264.supports(Codec::Hevc));
        assert!(Backend::X265.supports(Codec::Hevc));
        assert!(!Backend::SvtAv1.supports(Codec::H264));
    }
}
