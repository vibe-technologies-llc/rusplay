use std::{fmt, time::Duration};

use parking_lot::{Condvar, Mutex};
use rusplay_config::{
    CodecChoice, PixelFormatChoice, StreamColorMode, VideoConfig, format_preference,
};
use rusplay_core::{
    BitDepth, ChromaPacking, CodecFormat, FormatOffer, FormatPreference, OfferedFormat, Resolution,
};
use rusplay_scale::PlaneLayout;

use crate::HostError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NegotiatedFormat {
    pub configured: CodecFormat,
    pub chosen: CodecFormat,
    pub packed: Option<Resolution>,
}

impl NegotiatedFormat {
    pub const fn carried(&self) -> CodecFormat {
        OfferedFormat {
            coded: self.chosen,
            packed: self.packed,
        }
        .carried()
    }

    pub fn is_fallback(&self) -> bool {
        self.carried() != self.configured
    }
}

impl fmt::Display for NegotiatedFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.carried())?;

        if self.packed.is_some() {
            write!(f, " packed in {}", self.chosen.format.chroma)?;
        }

        Ok(())
    }
}

pub(crate) fn packing_for(largest: Option<Resolution>, picture: Resolution) -> ChromaPacking {
    match largest {
        Some(largest)
            if PlaneLayout::Stacked
                .coded_resolution(picture)
                .fits_in(largest) =>
        {
            ChromaPacking::Stacked
        }

        _ => ChromaPacking::None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StreamChoice {
    codec: CodecChoice,
    pixel_format: PixelFormatChoice,
    color_mode: StreamColorMode,
    hardware_encoder: bool,
}

impl StreamChoice {
    pub(crate) const fn of(video: &VideoConfig) -> Self {
        Self {
            codec: video.codec,
            pixel_format: video.pixel_format,
            color_mode: video.color_mode,
            hardware_encoder: video.encoder.is_hardware(),
        }
    }

    pub(crate) const fn follows_source(self) -> bool {
        self.pixel_format.depth.fixed().is_none()
            || matches!(self.color_mode, StreamColorMode::Source)
    }

    pub(crate) const fn preference(self, source_depth: Option<BitDepth>) -> FormatPreference {
        format_preference(
            self.codec,
            self.pixel_format,
            source_depth,
            self.hardware_encoder,
        )
    }
}

pub(crate) fn negotiate(
    preference: FormatPreference,
    encodable: FormatOffer,
    decodable: FormatOffer,
) -> Result<NegotiatedFormat, HostError> {
    encodable
        .common(decodable)
        .best_for(preference)
        .map(|offered| NegotiatedFormat {
            configured: preference.configured(offered.carried()),
            chosen: offered.coded,
            packed: offered.packed,
        })
        .ok_or(HostError::NoCommonFormat {
            encodable: encodable.formats,
            decodable: decodable.formats,
        })
}

#[derive(Debug, Default)]
struct NegotiationState {
    encodable: Option<FormatOffer>,
    agreed: Option<NegotiatedFormat>,
    outgrown: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Negotiation {
    state: Mutex<NegotiationState>,
    agreed: Condvar,
}

impl Negotiation {
    pub(crate) fn offer(&self, encodable: FormatOffer) {
        self.state.lock().encodable = Some(encodable);
    }

    pub(crate) fn encodable(&self) -> Option<FormatOffer> {
        self.state.lock().encodable
    }

    pub(crate) fn agree(&self, format: NegotiatedFormat) {
        self.state.lock().agreed = Some(format);
        self.agreed.notify_all();
    }

    pub(crate) fn agreed(&self) -> Option<NegotiatedFormat> {
        self.state.lock().agreed
    }

    pub(crate) fn carry(&self, packing: ChromaPacking) {
        self.state.lock().outgrown = !packing.is_packed();
    }

    pub(crate) fn streamed(&self) -> Option<NegotiatedFormat> {
        let state = self.state.lock();

        state.agreed.map(|agreed| NegotiatedFormat {
            packed: agreed.packed.filter(|_| !state.outgrown),
            ..agreed
        })
    }

    pub(crate) fn wait_agreed(&self, timeout: Duration) -> Option<NegotiatedFormat> {
        let mut state = self.state.lock();

        if state.agreed.is_none() {
            self.agreed.wait_for(&mut state, timeout);
        }

        state.agreed
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, thread};

    use rusplay_config::{VideoEncoderConfig, X265Config};
    use rusplay_core::{BitDepth, ChromaSubsampling, Codec, FormatSet, PackedChroma, PixelFormat};

    use super::*;

    const fn format(codec: Codec, chroma: ChromaSubsampling, depth: BitDepth) -> CodecFormat {
        CodecFormat::new(codec, PixelFormat { chroma, depth })
    }

    const HEVC_422_8: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv422, BitDepth::Eight);
    const HEVC_420_8: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Eight);
    const AV1_420_8: CodecFormat = format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Eight);
    const AV1_420_10: CodecFormat = format(Codec::Av1, ChromaSubsampling::Yuv420, BitDepth::Ten);

    fn set(formats: &[CodecFormat]) -> FormatSet {
        formats.iter().copied().collect()
    }

    const HEVC_420_10: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Ten);
    const HEVC_444_10: CodecFormat = format(Codec::Hevc, ChromaSubsampling::Yuv444, BitDepth::Ten);
    const AV1_444_10: CodecFormat = format(Codec::Av1, ChromaSubsampling::Yuv444, BitDepth::Ten);
    const LARGEST: Resolution = Resolution::new(8192, 4352);

    fn packing(formats: &[CodecFormat]) -> FormatOffer {
        FormatOffer {
            formats: set(formats),
            packed: PackedChroma {
                hevc: Some(LARGEST),
                av1: Some(LARGEST),
            },
        }
    }

    fn automatic() -> FormatPreference {
        StreamChoice::of(&VideoConfig::default()).preference(None)
    }

    fn negotiate(
        configured: CodecFormat,
        encodable: FormatSet,
        decodable: FormatSet,
    ) -> Result<NegotiatedFormat, HostError> {
        super::negotiate(
            FormatPreference::pinned(configured),
            encodable.into(),
            decodable.into(),
        )
    }

    #[test]
    fn the_configured_format_is_kept_when_both_ends_support_it() {
        let negotiated = negotiate(HEVC_422_8, FormatSet::ALL, FormatSet::ALL).unwrap();

        assert_eq!(negotiated.chosen, HEVC_422_8);
        assert!(!negotiated.is_fallback());
    }

    #[test]
    fn the_choice_lies_in_both_sets() {
        let encodable = set(&[HEVC_422_8, HEVC_420_8, AV1_420_10]);
        let decodable = set(&[HEVC_420_8, AV1_420_8, AV1_420_10]);

        let negotiated = negotiate(HEVC_422_8, encodable, decodable).unwrap();

        assert_eq!(negotiated.chosen, HEVC_420_8);
        assert_eq!(negotiated.configured, HEVC_422_8);
        assert!(negotiated.is_fallback());
    }

    #[test]
    fn a_format_only_the_encoder_has_is_never_chosen() {
        let negotiated = negotiate(
            HEVC_422_8,
            set(&[HEVC_422_8, AV1_420_8]),
            set(&[AV1_420_8, AV1_420_10]),
        )
        .unwrap();

        assert_eq!(negotiated.chosen, AV1_420_8);
    }

    #[test]
    fn hevc_is_kept_when_only_av1_matches_the_configured_depth() {
        let configured = format(Codec::Hevc, ChromaSubsampling::Yuv420, BitDepth::Ten);
        let encodable = set(&[configured, HEVC_420_8, AV1_420_10]);
        let decodable = set(&[HEVC_420_8, AV1_420_10]);

        let negotiated = negotiate(configured, encodable, decodable).unwrap();

        assert_eq!(negotiated.chosen, HEVC_420_8);
        assert_eq!(negotiated.configured, configured);
        assert!(negotiated.is_fallback());
    }

    #[test]
    fn no_shared_format_is_a_specific_error_naming_both_sets() {
        let encodable = set(&[HEVC_422_8, HEVC_420_8]);
        let decodable = set(&[AV1_420_8]);

        assert!(matches!(
            negotiate(HEVC_422_8, encodable, decodable),
            Err(HostError::NoCommonFormat { encodable: e, decodable: d })
                if e == encodable && d == decodable
        ));
        assert!(matches!(
            negotiate(HEVC_422_8, FormatSet::ALL, FormatSet::EMPTY),
            Err(HostError::NoCommonFormat { .. })
        ));
    }

    #[test]
    fn a_pinned_video_section_prefers_exactly_its_format() {
        let video = VideoConfig {
            codec: CodecChoice::pinned(Codec::Av1),
            pixel_format: PixelFormatChoice::pinned(AV1_420_10.format),
            color_mode: StreamColorMode::Configured,
            ..VideoConfig::default()
        };
        let choice = StreamChoice::of(&video);

        assert_eq!(
            choice.preference(Some(BitDepth::Eight)),
            FormatPreference::pinned(AV1_420_10)
        );
        assert!(!choice.follows_source());
    }

    #[test]
    fn auto_follows_the_source_depth_and_is_never_a_fallback() {
        let choice = StreamChoice::of(&VideoConfig {
            encoder: VideoEncoderConfig::X265(X265Config::default()),
            ..VideoConfig::default()
        });
        let encodable = set(&[HEVC_420_8, AV1_420_8, AV1_420_10]).into();
        let decodable = set(&[HEVC_420_8, AV1_420_8, AV1_420_10]).into();

        let ten =
            super::negotiate(choice.preference(Some(BitDepth::Ten)), encodable, decodable).unwrap();
        let eight = super::negotiate(choice.preference(None), encodable, decodable).unwrap();

        assert!(choice.follows_source());
        assert_eq!(ten.chosen, AV1_420_10);
        assert_eq!(eight.chosen, AV1_420_8);
        assert!(!ten.is_fallback() && !eight.is_fallback());
    }

    #[test]
    fn a_hardware_encoder_sends_an_eight_bit_source_at_ten_bits() {
        let choice = StreamChoice::of(&VideoConfig::default());
        let formats = set(&[HEVC_420_8, AV1_420_8, AV1_420_10]).into();

        let eight =
            super::negotiate(choice.preference(Some(BitDepth::Eight)), formats, formats).unwrap();
        let undetected = super::negotiate(choice.preference(None), formats, formats).unwrap();
        let shallow_client = super::negotiate(
            choice.preference(Some(BitDepth::Eight)),
            formats,
            set(&[AV1_420_8]).into(),
        )
        .unwrap();

        assert_eq!(eight.chosen, AV1_420_10);
        assert_eq!(undetected.chosen, AV1_420_10);
        assert_eq!(shallow_client.chosen, AV1_420_8);
        assert!(!eight.is_fallback() && !shallow_client.is_fallback());
    }

    #[test]
    fn full_chroma_is_packed_when_no_native_format_carries_it() {
        let formats = [HEVC_420_10, AV1_420_10];

        let any = super::negotiate(automatic(), packing(&formats), packing(&formats)).unwrap();
        let pinned = super::negotiate(
            FormatPreference::pinned(HEVC_444_10),
            packing(&formats),
            packing(&formats),
        )
        .unwrap();

        assert_eq!(any.chosen, AV1_420_10);
        assert_eq!(any.packed, Some(LARGEST));
        assert_eq!(any.carried(), AV1_444_10);
        assert_eq!(any.to_string(), "av1 4:4:4 10-bit packed in 4:2:0");
        assert!(!any.is_fallback());
        assert_eq!(pinned.chosen, HEVC_420_10);
        assert_eq!(pinned.packed, Some(LARGEST));
        assert_eq!(pinned.configured, HEVC_444_10);
        assert!(!pinned.is_fallback());
    }

    #[test]
    fn nothing_is_packed_unless_both_ends_offer_it() {
        let formats = [HEVC_420_10, AV1_420_10];
        let native: FormatOffer = set(&formats).into();

        for (encodable, decodable) in [
            (native, native),
            (packing(&formats), native),
            (native, packing(&formats)),
        ] {
            let negotiated = super::negotiate(automatic(), encodable, decodable).unwrap();

            assert_eq!(negotiated.chosen, AV1_420_10);
            assert_eq!(negotiated.packed, None);
            assert!(!negotiated.is_fallback());
        }
    }

    #[test]
    fn native_full_chroma_is_preferred_to_packed() {
        let formats = [HEVC_420_10, HEVC_444_10, AV1_420_10];

        for preference in [automatic(), FormatPreference::pinned(HEVC_444_10)] {
            let negotiated =
                super::negotiate(preference, packing(&formats), packing(&formats)).unwrap();

            assert_eq!(negotiated.chosen, HEVC_444_10);
            assert_eq!(negotiated.packed, None);
        }
    }

    #[test]
    fn a_pinned_subsampled_format_is_never_packed() {
        let formats = [HEVC_420_8, HEVC_420_10, AV1_420_10];

        let negotiated = super::negotiate(
            FormatPreference::pinned(HEVC_420_10),
            packing(&formats),
            packing(&formats),
        )
        .unwrap();

        assert_eq!(negotiated.chosen, HEVC_420_10);
        assert_eq!(negotiated.packed, None);
    }

    #[test]
    fn the_smaller_limit_and_the_codec_it_covers_are_agreed() {
        let formats = [HEVC_420_10, AV1_420_10];
        let decodable = FormatOffer {
            formats: set(&formats),
            packed: PackedChroma {
                hevc: Some(Resolution::new(4096, 8192)),
                av1: None,
            },
        };

        let negotiated = super::negotiate(automatic(), packing(&formats), decodable).unwrap();

        assert_eq!(negotiated.chosen, HEVC_420_10);
        assert_eq!(negotiated.packed, Some(Resolution::new(4096, 4352)));
    }

    #[test]
    fn a_picture_is_packed_only_while_its_coded_size_fits_the_limit() {
        let ultra_hd = Resolution::new(3840, 2160);
        let wide = Resolution::new(5120, 2160);
        let eight_k = Resolution::new(7680, 4320);

        assert_eq!(packing_for(Some(LARGEST), ultra_hd), ChromaPacking::Stacked);
        assert_eq!(packing_for(Some(LARGEST), wide), ChromaPacking::Stacked);
        assert_eq!(packing_for(Some(LARGEST), eight_k), ChromaPacking::None);
        assert_eq!(
            packing_for(Some(Resolution::new(3840, 4335)), ultra_hd),
            ChromaPacking::None
        );
        assert_eq!(packing_for(None, ultra_hd), ChromaPacking::None);
    }

    #[test]
    fn an_outgrown_stream_reports_the_format_it_fell_back_to() {
        let formats = [AV1_420_10];
        let negotiation = Negotiation::default();
        let agreed = super::negotiate(automatic(), packing(&formats), packing(&formats)).unwrap();

        negotiation.agree(agreed);

        let before = negotiation.streamed();

        negotiation.carry(ChromaPacking::None);

        let outgrown = negotiation.streamed().unwrap();

        negotiation.carry(ChromaPacking::Stacked);

        assert_eq!(before, Some(agreed));
        assert_eq!(outgrown.carried(), AV1_420_10);
        assert!(outgrown.is_fallback());
        assert_eq!(negotiation.streamed(), Some(agreed));
        assert_eq!(negotiation.agreed(), Some(agreed));
    }

    #[test]
    fn a_waiting_encoder_wakes_on_agreement() {
        let negotiation = Arc::new(Negotiation::default());
        let agreed = NegotiatedFormat {
            configured: HEVC_422_8,
            chosen: HEVC_420_8,
            packed: None,
        };

        assert_eq!(negotiation.wait_agreed(Duration::from_millis(1)), None);

        let waiter = {
            let negotiation = Arc::clone(&negotiation);
            thread::spawn(move || negotiation.wait_agreed(Duration::from_secs(5)))
        };

        negotiation.offer(FormatSet::ALL.into());
        negotiation.agree(agreed);

        assert_eq!(waiter.join().unwrap(), Some(agreed));
        assert_eq!(negotiation.encodable(), Some(FormatSet::ALL.into()));
        assert_eq!(negotiation.agreed(), Some(agreed));
    }
}
