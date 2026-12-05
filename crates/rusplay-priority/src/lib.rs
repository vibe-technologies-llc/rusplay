#[cfg(target_os = "macos")]
mod apple;
mod error;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod rtkit;
#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "linux", windows))]
use std::num::NonZeroU64;

pub use error::PriorityError;
use rusplay_config::NetworkConfig;

#[cfg(target_os = "linux")]
const NANOS_PER_MICRO: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadRole {
    Frame,
    TimerDriven,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadTuning {
    nice: i8,
    #[cfg(target_os = "linux")]
    rtkit_priority: Option<u8>,
    #[cfg(target_os = "linux")]
    timer_slack: Option<NonZeroU64>,
    #[cfg(windows)]
    timer_resolution: Option<NonZeroU64>,
}

impl ThreadTuning {
    pub fn from_config(network: &NetworkConfig) -> Self {
        Self {
            nice: network.frame_thread_nice,
            #[cfg(target_os = "linux")]
            rtkit_priority: Some(network.rtkit_priority).filter(|priority| *priority != 0),
            #[cfg(target_os = "linux")]
            timer_slack: NonZeroU64::new(u64::from(network.send_timer_slack_us) * NANOS_PER_MICRO),
            #[cfg(windows)]
            timer_resolution: NonZeroU64::new(u64::from(network.send_timer_slack_us)),
        }
    }

    pub fn apply(self, role: ThreadRole) -> Vec<PriorityError> {
        #[cfg(target_os = "linux")]
        return linux::apply(self, role);
        #[cfg(target_os = "macos")]
        return apple::apply(self, role);
        #[cfg(windows)]
        return windows::apply(self, role);
    }
}
