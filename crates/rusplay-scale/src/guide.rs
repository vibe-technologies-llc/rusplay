use rusplay_core::{ChromaSubsampling, ScaleFilter};

use crate::{Kernel, RgbConvertSettings, Taps, convert::downsample_phase};

pub(crate) const FIT_RADIUS: u32 = 2;
pub(crate) const FIT_NOISE_VARIANCE: f64 = 4.0e-6;
pub(crate) const FIT_CHANCE_AGREEMENT: f64 = 0.2;
const MAX_SITE_TAPS: usize = 4;
const SITE_FILTER: ScaleFilter = ScaleFilter::Hermite;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChromaSites {
    pub across: Taps,
    pub down: Taps,
}

impl ChromaSites {
    pub(crate) fn of(settings: &RgbConvertSettings) -> Option<Self> {
        let kernel = Kernel::new(SITE_FILTER);
        let across =
            Taps::separable_with_phase(kernel, 2, 1, 0, downsample_phase(settings.chroma_siting));

        settings
            .guides_chroma()
            .then(|| match settings.format.chroma {
                ChromaSubsampling::Yuv420 => Self {
                    across,
                    down: Taps::separable(kernel, 2, 1, 0),
                },

                ChromaSubsampling::Yuv422 | ChromaSubsampling::Yuv444 => Self {
                    across,
                    down: Taps::separable(kernel, 1, 1, 0),
                },
            })
    }

    pub(crate) fn words(&self) -> [u32; 12] {
        let weights = |taps: &Taps| {
            std::array::from_fn::<u32, MAX_SITE_TAPS, _>(|tap| {
                taps.weights.get(tap).copied().unwrap_or(0.0).to_bits()
            })
        };
        let first = |taps: &Taps| i32::try_from(taps.first).unwrap_or(0).cast_unsigned();
        let count = |taps: &Taps| u32::try_from(taps.weights.len()).unwrap_or(0);

        let [a0, a1, a2, a3] = weights(&self.across);
        let [d0, d1, d2, d3] = weights(&self.down);

        [
            a0,
            a1,
            a2,
            a3,
            d0,
            d1,
            d2,
            d3,
            first(&self.across),
            first(&self.down),
            count(&self.across),
            count(&self.down),
        ]
    }
}
