use std::time::{Duration, Instant};

const NANOS_PER_SECOND: u128 = 1_000_000_000;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SilenceFill {
    rate: u32,
    idle_after: Duration,
    last_audio: Instant,
    owed_frames: u64,
}

impl SilenceFill {
    pub(crate) fn new(rate: u32, idle_after: Duration, now: Instant) -> Self {
        Self {
            rate,
            idle_after,
            last_audio: now,
            owed_frames: 0,
        }
    }

    pub(crate) fn audio_arrived(&mut self, now: Instant) {
        self.last_audio = now;
        self.owed_frames = 0;
    }

    pub(crate) fn due(&mut self, now: Instant) -> usize {
        let idle = now.saturating_duration_since(self.last_audio);

        if idle < self.idle_after {
            return 0;
        }

        let owed = u64::try_from(idle.as_nanos() * u128::from(self.rate) / NANOS_PER_SECOND)
            .unwrap_or(u64::MAX);
        let due = owed.saturating_sub(self.owed_frames);

        self.owed_frames = owed;
        usize::try_from(due).unwrap_or(usize::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const IDLE_AFTER: Duration = Duration::from_millis(30);

    #[test]
    fn nothing_is_due_while_audio_keeps_arriving() {
        let start = Instant::now();
        let mut fill = SilenceFill::new(RATE, IDLE_AFTER, start);

        for step in 1..10 {
            let now = start + Duration::from_millis(step * 10);

            fill.audio_arrived(now);

            assert_eq!(fill.due(now + Duration::from_millis(5)), 0);
        }
    }

    #[test]
    fn an_idle_stream_owes_the_whole_gap_then_keeps_the_cadence() {
        let start = Instant::now();
        let mut fill = SilenceFill::new(RATE, IDLE_AFTER, start);

        assert_eq!(fill.due(start + Duration::from_millis(20)), 0);
        assert_eq!(fill.due(start + Duration::from_millis(30)), 1_440);
        assert_eq!(fill.due(start + Duration::from_millis(40)), 480);
        assert_eq!(fill.due(start + Duration::from_millis(40)), 0);
        assert_eq!(fill.due(start + Duration::from_millis(1_030)), 47_520);
    }

    #[test]
    fn audio_resets_the_gap() {
        let start = Instant::now();
        let mut fill = SilenceFill::new(RATE, IDLE_AFTER, start);

        assert_eq!(fill.due(start + Duration::from_millis(50)), 2_400);

        fill.audio_arrived(start + Duration::from_millis(60));

        assert_eq!(fill.due(start + Duration::from_millis(80)), 0);
        assert_eq!(fill.due(start + Duration::from_millis(90)), 1_440);
    }
}
