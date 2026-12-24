mod backend;
#[cfg(any(
    all(feature = "vaapi", target_os = "linux"),
    all(feature = "mediafoundation", windows),
    test
))]
mod bitstream;
mod capabilities;
pub mod device;
mod error;
#[cfg(all(
    test,
    any(
        all(feature = "vaapi", target_os = "linux"),
        feature = "nvenc",
        all(feature = "mediafoundation", windows)
    )
))]
mod hardware;
#[cfg(any(
    feature = "x264",
    feature = "x265",
    feature = "svt-av1",
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvenc",
    all(feature = "mediafoundation", windows),
    test
))]
mod hdr;
pub mod input;
#[cfg(all(
    test,
    any(feature = "x264", feature = "svt-av1"),
    all(feature = "vaapi", target_os = "linux")
))]
mod loss;
#[cfg(all(feature = "mediafoundation", windows))]
mod mediafoundation;
#[cfg(feature = "nvenc")]
mod nvenc;
#[cfg(any(
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvenc",
    all(feature = "mediafoundation", windows)
))]
mod obu;
#[cfg(any(
    all(feature = "vaapi", target_os = "linux"),
    feature = "nvenc",
    all(feature = "mediafoundation", windows)
))]
mod pool;
mod rate;
#[cfg(any(
    feature = "x264",
    feature = "x265",
    feature = "svt-av1",
    all(feature = "vaapi", target_os = "linux")
))]
mod reconstruction;
mod resolve;
#[cfg(any(feature = "x264", feature = "x265", feature = "svt-av1"))]
mod software;
#[cfg(feature = "svt-av1")]
mod svt_av1;
#[cfg(all(test, any(feature = "x264", feature = "x265", feature = "svt-av1")))]
mod testing;
#[cfg(any(all(feature = "mediafoundation", windows), test))]
mod units;
#[cfg(all(feature = "vaapi", target_os = "linux"))]
mod vaapi;
#[cfg(feature = "x264")]
mod x264;
#[cfg(feature = "x265")]
mod x265;
#[cfg(any(feature = "x264", feature = "x265"))]
mod x26x;

use rusplay_config::VideoConfig;
use rusplay_core::{ChromaSiting, EncodedFrame, Frame, SamplePicture, Timestamp};

#[cfg(all(feature = "mediafoundation", windows))]
pub use crate::error::{MftMessage, MftStream};
pub use crate::{
    backend::Backend,
    capabilities::{Capabilities, capabilities},
    error::{ApiVersion, EncodeError, NvencCall, NvencStatus},
    resolve::{PreferredGpu, resolve},
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutputIndex(pub u64);

impl OutputIndex {
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Reference(OutputIndex),
    Keyframe,
}

pub trait VideoEncoder: Send {
    fn encode(&mut self, frame: &Frame) -> Result<Option<EncodedFrame>, EncodeError>;

    fn reads_planes(&self) -> bool {
        false
    }

    fn encode_planes(
        &mut self,
        planes: &input::YuvFrame<'_>,
        timestamp: Timestamp,
    ) -> Result<Option<EncodedFrame>, EncodeError> {
        let _ = (planes, timestamp);
        Err(EncodeError::PlanesUnsupported)
    }

    fn request_keyframe(&mut self);

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), EncodeError>;

    fn acknowledge(&mut self, _output: OutputIndex) {}

    fn recover(&mut self, _last_good: OutputIndex) -> Recovery {
        self.request_keyframe();
        Recovery::Keyframe
    }

    fn capture_reconstruction(&mut self) -> bool {
        false
    }

    fn take_reconstruction(&mut self) -> Result<Option<SamplePicture>, EncodeError> {
        Ok(None)
    }
}

pub fn open(config: &VideoConfig) -> Result<Box<dyn VideoEncoder>, EncodeError> {
    open_sited(config, ChromaSiting::default())
}

pub fn open_sited(
    config: &VideoConfig,
    #[cfg_attr(
        not(any(
            all(feature = "vaapi", target_os = "linux"),
            feature = "nvenc",
            all(feature = "mediafoundation", windows),
            feature = "x264",
            feature = "x265",
            feature = "svt-av1"
        )),
        expect(unused_variables)
    )]
    siting: ChromaSiting,
) -> Result<Box<dyn VideoEncoder>, EncodeError> {
    let resolved;
    let config = if matches!(config.encoder, rusplay_config::VideoEncoderConfig::Auto(_)) {
        resolved = rusplay_config::VideoConfig {
            encoder: resolve(&config.encoder, PreferredGpu::default()),
            ..config.clone()
        };
        &resolved
    } else {
        config
    };

    let backend = Backend::of(&config.encoder).ok_or(EncodeError::NoEncoderAvailable)?;

    backend.check_codec(config.stream_codec())?;

    match &config.encoder {
        rusplay_config::VideoEncoderConfig::Auto(_) => Err(EncodeError::NoEncoderAvailable),

        #[cfg(feature = "x264")]
        rusplay_config::VideoEncoderConfig::X264(x264) => {
            Ok(Box::new(x264::X264Encoder::new(config, x264, siting)?))
        }

        #[cfg(feature = "x265")]
        rusplay_config::VideoEncoderConfig::X265(x265) => {
            Ok(Box::new(x265::X265Encoder::new(config, x265, siting)?))
        }

        #[cfg(feature = "svt-av1")]
        rusplay_config::VideoEncoderConfig::SvtAv1(svt) => {
            Ok(Box::new(svt_av1::SvtAv1Encoder::new(config, svt, siting)?))
        }

        #[cfg(all(feature = "vaapi", target_os = "linux"))]
        rusplay_config::VideoEncoderConfig::Vaapi(vaapi) => {
            Ok(Box::new(vaapi::VaapiEncoder::new(config, vaapi, siting)?))
        }

        #[cfg(feature = "nvenc")]
        rusplay_config::VideoEncoderConfig::Nvenc(nvenc) => {
            Ok(Box::new(nvenc::NvencEncoder::new(config, nvenc, siting)?))
        }

        #[cfg(all(feature = "mediafoundation", windows))]
        rusplay_config::VideoEncoderConfig::MediaFoundation(media) => Ok(Box::new(
            mediafoundation::MediaFoundationEncoder::new(config, media, siting)?,
        )),
        #[cfg(not(all(
            all(feature = "vaapi", target_os = "linux"),
            feature = "nvenc",
            all(feature = "mediafoundation", windows),
            feature = "x264",
            feature = "x265",
            feature = "svt-av1"
        )))]
        _ => Err(EncodeError::BackendNotCompiled { backend }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct KeyframeOnly {
        keyframe_requested: bool,
    }

    impl VideoEncoder for KeyframeOnly {
        fn encode(&mut self, _frame: &Frame) -> Result<Option<EncodedFrame>, EncodeError> {
            Ok(None)
        }

        fn request_keyframe(&mut self) {
            self.keyframe_requested = true;
        }

        fn set_bitrate(&mut self, _kbps: u32) -> Result<(), EncodeError> {
            Ok(())
        }
    }

    #[test]
    fn an_encoder_without_reference_recovery_forces_a_keyframe() {
        let mut encoder = KeyframeOnly::default();

        encoder.acknowledge(OutputIndex(3));

        let recovery = encoder.recover(OutputIndex(4));

        assert_eq!(recovery, Recovery::Keyframe);
        assert!(encoder.keyframe_requested);
    }

    #[test]
    fn output_indices_count_up_and_wrap() {
        assert_eq!(OutputIndex(4).next(), OutputIndex(5));
        assert_eq!(OutputIndex(u64::MAX).next(), OutputIndex(0));
    }
}
