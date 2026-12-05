#[cfg(not(target_os = "linux"))]
use std::io;

#[cfg(target_os = "linux")]
use rustix::io::Errno;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PriorityError {
    #[cfg(target_os = "linux")]
    #[error("nice value {nice} was refused")]
    Nice {
        nice: i8,
        #[source]
        source: Errno,
    },
    #[cfg(target_os = "linux")]
    #[error("timer slack of {nanos} ns was refused")]
    TimerSlack {
        nanos: u64,
        #[source]
        source: Errno,
    },
    #[cfg(target_os = "linux")]
    #[error("cannot reach rtkit on the system bus")]
    RtkitUnreachable(#[source] zbus::Error),
    #[cfg(target_os = "linux")]
    #[error("rtkit did not report its limits")]
    RtkitLimits(#[source] zbus::Error),
    #[cfg(target_os = "linux")]
    #[error("rtkit grants no realtime priority")]
    RtkitNoRealtime,
    #[cfg(target_os = "linux")]
    #[error("cannot lower the realtime CPU time limit to {microseconds} us")]
    RealtimeTimeLimit {
        microseconds: u64,
        #[source]
        source: Errno,
    },
    #[cfg(target_os = "linux")]
    #[error("rtkit refused realtime priority {priority}")]
    RtkitRefused {
        priority: u32,
        #[source]
        source: zbus::Error,
    },
    #[cfg(target_os = "macos")]
    #[error("quality of service class {class} was refused")]
    QosClass {
        class: &'static str,
        #[source]
        source: io::Error,
    },
    #[cfg(windows)]
    #[error("thread priority {priority} for nice value {nice} was refused")]
    ThreadPriority {
        nice: i8,
        priority: i32,
        #[source]
        source: io::Error,
    },
    #[cfg(windows)]
    #[error("a {millis} ms timer resolution was refused")]
    TimerResolution { millis: u32 },
}
