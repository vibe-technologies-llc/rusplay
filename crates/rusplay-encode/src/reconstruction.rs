use rusplay_core::SamplePicture;

use crate::EncodeError;

#[derive(Debug, Default)]
pub(crate) enum ReconstructionSlot {
    #[default]
    Idle,
    Armed,
    Captured(Result<SamplePicture, EncodeError>),
}

impl ReconstructionSlot {
    pub(crate) fn arm(&mut self) {
        *self = Self::Armed;
    }

    pub(crate) const fn is_armed(&self) -> bool {
        matches!(self, Self::Armed)
    }

    pub(crate) fn fill(&mut self, capture: impl FnOnce() -> Result<SamplePicture, EncodeError>) {
        if self.is_armed() {
            *self = Self::Captured(capture());
        }
    }

    pub(crate) fn take(&mut self) -> Result<Option<SamplePicture>, EncodeError> {
        match std::mem::take(self) {
            Self::Captured(result) => result.map(Some),
            Self::Idle | Self::Armed => Ok(None),
        }
    }
}
