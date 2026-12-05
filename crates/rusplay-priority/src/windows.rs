use std::io;

use windows_sys::Win32::{
    Media::{TIMERR_NOERROR, timeBeginPeriod},
    System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_HIGHEST,
    },
};

use crate::{PriorityError, ThreadRole, ThreadTuning};

const STRONG_NICE: i8 = -10;
const FINEST_TIMER_MILLIS: u32 = 1;
const MICROS_PER_MILLI: u64 = 1_000;

pub(crate) fn apply(tuning: ThreadTuning, role: ThreadRole) -> Vec<PriorityError> {
    let mut failures = Vec::new();

    if let Some(priority) = thread_priority_for(tuning.nice) {
        let granted = unsafe { SetThreadPriority(GetCurrentThread(), priority) } != 0;

        if !granted {
            failures.push(PriorityError::ThreadPriority {
                nice: tuning.nice,
                priority,
                source: io::Error::last_os_error(),
            });
        }
    }

    if role == ThreadRole::TimerDriven
        && let Some(millis) = tuning.timer_resolution.map(timer_millis)
        && unsafe { timeBeginPeriod(millis) } != TIMERR_NOERROR
    {
        failures.push(PriorityError::TimerResolution { millis });
    }

    failures
}

fn thread_priority_for(nice: i8) -> Option<i32> {
    match nice {
        0 => None,
        nice if nice <= STRONG_NICE => Some(THREAD_PRIORITY_HIGHEST),
        nice if nice < 0 => Some(THREAD_PRIORITY_ABOVE_NORMAL),
        _ => Some(THREAD_PRIORITY_BELOW_NORMAL),
    }
}

fn timer_millis(slack_us: std::num::NonZeroU64) -> u32 {
    u32::try_from(slack_us.get() / MICROS_PER_MILLI)
        .unwrap_or(u32::MAX)
        .max(FINEST_TIMER_MILLIS)
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU64, thread};

    use rusplay_config::NetworkConfig;
    use windows_sys::Win32::System::Threading::GetThreadPriority;

    use super::*;

    fn tuning(nice: i8) -> ThreadTuning {
        ThreadTuning::from_config(&NetworkConfig {
            frame_thread_nice: nice,
            ..NetworkConfig::default()
        })
    }

    #[test]
    fn nice_values_map_to_thread_priorities() {
        assert_eq!(thread_priority_for(0), None);
        assert_eq!(thread_priority_for(-5), Some(THREAD_PRIORITY_ABOVE_NORMAL));
        assert_eq!(thread_priority_for(-15), Some(THREAD_PRIORITY_HIGHEST));
        assert_eq!(thread_priority_for(5), Some(THREAD_PRIORITY_BELOW_NORMAL));
    }

    #[test]
    fn sub_millisecond_slack_asks_for_the_finest_timer() {
        assert_eq!(timer_millis(NonZeroU64::new(50).unwrap()), 1);
        assert_eq!(timer_millis(NonZeroU64::new(4_000).unwrap()), 4);
    }

    #[test]
    fn a_raised_frame_thread_takes_its_priority() {
        let (failures, priority) = thread::spawn(|| {
            let failures = tuning(-5).apply(ThreadRole::Frame).len();

            (failures, unsafe { GetThreadPriority(GetCurrentThread()) })
        })
        .join()
        .unwrap();

        assert_eq!(failures, 0);
        assert_eq!(priority, THREAD_PRIORITY_ABOVE_NORMAL);
    }
}
