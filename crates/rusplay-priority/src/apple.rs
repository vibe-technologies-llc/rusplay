use std::{cmp::Ordering, io};

use libc::qos_class_t;

use crate::{PriorityError, ThreadRole, ThreadTuning};

pub(crate) fn apply(tuning: ThreadTuning, _role: ThreadRole) -> Vec<PriorityError> {
    let Some((class, name)) = qos_class_for(tuning.nice) else {
        return Vec::new();
    };

    let status = unsafe { libc::pthread_set_qos_class_self_np(class, 0) };

    if status == 0 {
        return Vec::new();
    }

    vec![PriorityError::QosClass {
        class: name,
        source: io::Error::from_raw_os_error(status),
    }]
}

fn qos_class_for(nice: i8) -> Option<(qos_class_t, &'static str)> {
    match nice.cmp(&0) {
        Ordering::Less => Some((qos_class_t::QOS_CLASS_USER_INTERACTIVE, "user-interactive")),
        Ordering::Greater => Some((qos_class_t::QOS_CLASS_UTILITY, "utility")),
        Ordering::Equal => None,
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use rusplay_config::NetworkConfig;

    use super::*;

    fn tuning(nice: i8) -> ThreadTuning {
        ThreadTuning::from_config(&NetworkConfig {
            frame_thread_nice: nice,
            ..NetworkConfig::default()
        })
    }

    #[test]
    fn a_raised_frame_thread_becomes_user_interactive() {
        let (failures, class) = thread::spawn(|| {
            let failures = tuning(-5).apply(ThreadRole::Frame).len();
            let mut class = qos_class_t::QOS_CLASS_UNSPECIFIED;
            let mut priority = 0;

            unsafe {
                libc::pthread_get_qos_class_np(
                    libc::pthread_self(),
                    &raw mut class,
                    &raw mut priority,
                );
            }

            (failures, class)
        })
        .join()
        .unwrap();

        assert_eq!(failures, 0);
        assert!(matches!(class, qos_class_t::QOS_CLASS_USER_INTERACTIVE));
    }

    #[test]
    fn nice_zero_leaves_the_class_alone() {
        assert!(qos_class_for(0).is_none());
        assert!(tuning(0).apply(ThreadRole::TimerDriven).is_empty());
    }
}
