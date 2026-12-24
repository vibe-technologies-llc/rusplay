use rusplay_core::HdrLevels;

use crate::ScaleError;

const PQ_PEAK_NITS: f64 = HdrLevels::MAX_NITS as f64;
#[cfg(test)]
const PQ_MID_CODE: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PqCurve {
    pub reference_white_nits: f64,
}

impl PqCurve {
    pub(crate) fn validate(self) -> Result<(), ScaleError> {
        if self.reference_white_nits > 0.0 && self.reference_white_nits <= PQ_PEAK_NITS {
            Ok(())
        } else {
            Err(ScaleError::ReferenceWhiteNitsOutOfRange(
                self.reference_white_nits,
            ))
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn white_over_peak(self) -> f32 {
        (self.reference_white_nits / PQ_PEAK_NITS) as f32
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn peak_over_white(self) -> f32 {
        (PQ_PEAK_NITS / self.reference_white_nits) as f32
    }

    #[cfg(test)]
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn encode_centred(self, light: f32) -> f32 {
        let code = rusplay_core::pq_from_nits(f64::from(light) * self.reference_white_nits);

        (code - PQ_MID_CODE) as f32
    }

    #[cfg(test)]
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn decode_centred(self, centred: f32) -> f32 {
        let nits = rusplay_core::pq_to_nits(f64::from(centred) + PQ_MID_CODE);

        (nits / self.reference_white_nits) as f32
    }
}
