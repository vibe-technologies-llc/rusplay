use std::{any::Any, fmt, sync::Arc};

use rusplay_config::Config;

use crate::{CaptureFeed, ClipboardOpener, Gpu, HostError, InputFeed};

pub struct DesktopHost {
    pub feed: Arc<CaptureFeed>,
    pub input: Option<Arc<InputFeed>>,
    pub clipboard: Option<ClipboardOpener>,
    pub input_unavailable: bool,
    pub keepalive: Option<Box<dyn Any + Send>>,
}

impl DesktopHost {
    pub(crate) fn capture_only(feed: Arc<CaptureFeed>, input_unavailable: bool) -> Self {
        Self {
            feed,
            input: None,
            clipboard: None,
            input_unavailable,
            keepalive: None,
        }
    }
}

impl fmt::Debug for DesktopHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DesktopHost")
            .field("feed", &self.feed)
            .field("input", &self.input)
            .field("clipboard", &self.clipboard.is_some())
            .field("input_unavailable", &self.input_unavailable)
            .field("keepalive", &self.keepalive.is_some())
            .finish()
    }
}

#[cfg(target_os = "linux")]
pub fn open_desktop(config: &Config, gpu: &Gpu) -> Result<DesktopHost, HostError> {
    crate::portal::open(config, gpu)
}

#[cfg(windows)]
pub fn open_desktop(config: &Config, gpu: &Gpu) -> Result<DesktopHost, HostError> {
    crate::windows::open(config, gpu)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn open_desktop(_config: &Config, _gpu: &Gpu) -> Result<DesktopHost, HostError> {
    Err(HostError::CaptureNotCompiled)
}
