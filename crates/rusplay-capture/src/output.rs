use std::{fmt, sync::Arc};

use parking_lot::Mutex;
use rusplay_core::{FrameRate, Resolution};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputRequest {
    pub resolution: Resolution,
    pub frame_rate: FrameRate,
}

#[derive(Clone)]
pub struct OutputOffer(Arc<dyn Fn(OutputRequest) + Send + Sync>);

impl OutputOffer {
    pub fn new(offer: impl Fn(OutputRequest) + Send + Sync + 'static) -> Self {
        Self(Arc::new(offer))
    }

    pub fn offer(&self, request: OutputRequest) {
        (self.0)(request);
    }
}

impl fmt::Debug for OutputOffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OutputOffer")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default)]
pub struct SourceRefresh(Arc<Mutex<Option<FrameRate>>>);

impl SourceRefresh {
    pub fn fixed(rate: FrameRate) -> Self {
        Self(Arc::new(Mutex::new(Some(rate))))
    }

    pub fn get(&self) -> Option<FrameRate> {
        *self.0.lock()
    }

    #[cfg(any(windows, all(feature = "pipewire", target_os = "linux")))]
    pub(crate) fn set(&self, rate: Option<FrameRate>) {
        *self.0.lock() = rate;
    }
}
