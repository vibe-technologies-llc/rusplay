use std::{
    error::Error,
    iter,
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use crate::{AudioError, AudioInput, AudioOutput, AudioOutputStats};

const FIRST_RETRY_PAUSE: Duration = Duration::from_millis(250);
const LONGEST_RETRY_PAUSE: Duration = Duration::from_secs(2);
const STARVED_AFTER: Duration = Duration::from_secs(1);

pub type InputOpener = Opener<Box<dyn AudioInput>>;
pub type OutputOpener = Opener<Box<dyn AudioOutput>>;
type Opener<T> = Arc<dyn Fn() -> Result<T, AudioError> + Send + Sync>;

enum State<T> {
    Opening(Receiver<Result<T, AudioError>>),
    Open { device: T, since: Instant },
    Waiting { until: Instant },
}

impl<T: Send + 'static> State<T> {
    fn opening(opener: &Opener<T>) -> Self {
        let (outcome, result) = mpsc::channel();
        let refused = outcome.clone();
        let opener = Arc::clone(opener);

        let spawned = thread::Builder::new()
            .name("rusplay-audio-open".to_owned())
            .spawn(move || {
                outcome.send(opener()).ok();
            });

        if let Err(error) = spawned {
            refused.send(Err(AudioError::ThreadSpawn(error))).ok();
        }

        Self::Opening(result)
    }

    fn open(device: T) -> Self {
        Self::Open {
            device,
            since: Instant::now(),
        }
    }
}

struct Recovery<T> {
    name: &'static str,
    opener: Opener<T>,
    state: State<T>,
    pause: Duration,
    lost: bool,
    interruptions: u64,
}

impl<T: Send + 'static> Recovery<T> {
    fn new(name: &'static str, opener: Opener<T>, state: State<T>) -> Self {
        Self {
            name,
            opener,
            state,
            pause: FIRST_RETRY_PAUSE,
            lost: false,
            interruptions: 0,
        }
    }

    fn device(&mut self, deadline: Instant) -> Result<Option<&mut T>, AudioError> {
        self.advance(deadline)?;

        match &mut self.state {
            State::Open { device, .. } => Ok(Some(device)),
            State::Opening(_) | State::Waiting { .. } => Ok(None),
        }
    }

    fn advance(&mut self, deadline: Instant) -> Result<(), AudioError> {
        if let State::Waiting { until } = self.state {
            thread::sleep(
                until
                    .min(deadline)
                    .saturating_duration_since(Instant::now()),
            );

            if deadline < until {
                return Ok(());
            }

            self.state = State::opening(&self.opener);
        }

        let State::Opening(result) = &self.state else {
            return Ok(());
        };

        match result.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(device)) => {
                self.state = State::open(device);
                Ok(())
            }

            Ok(Err(error)) => self.fail(error),
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => self.fail(AudioError::DeviceOpenAborted),
        }
    }

    fn fail(&mut self, error: AudioError) -> Result<(), AudioError> {
        if !error.is_recoverable() {
            return Err(error);
        }

        if let State::Open { since, .. } = &self.state
            && since.elapsed() >= LONGEST_RETRY_PAUSE
        {
            self.pause = FIRST_RETRY_PAUSE;
        }

        self.state = State::Waiting {
            until: Instant::now() + self.pause,
        };
        self.pause = (self.pause * 2).min(LONGEST_RETRY_PAUSE);

        self.lose(|| cause_chain(&error));

        Ok(())
    }

    fn lose(&mut self, reason: impl FnOnce() -> String) {
        if self.lost {
            return;
        }

        self.lost = true;
        self.interruptions += 1;
        eprintln!(
            "rusplay-audio: {} is unavailable, going on without it until it is back: {}",
            self.name,
            reason()
        );
    }

    fn works(&mut self) {
        if self.lost {
            self.lost = false;
            eprintln!("rusplay-audio: {} is back", self.name);
        }
    }
}

fn cause_chain(error: &AudioError) -> String {
    let causes = iter::successors(error.source(), |&cause| cause.source());

    causes.fold(error.to_string(), |chain, cause| {
        format!("{chain}: {cause}")
    })
}

pub struct RecoveringInput {
    recovery: Recovery<Box<dyn AudioInput>>,
    starving_since: Option<Instant>,
    overruns: u64,
    past_overruns: u64,
}

impl RecoveringInput {
    pub fn start(name: &'static str, opener: InputOpener) -> Self {
        let state = State::opening(&opener);

        Self {
            recovery: Recovery::new(name, opener, state),
            starving_since: None,
            overruns: 0,
            past_overruns: 0,
        }
    }

    pub fn interruptions(&self) -> u64 {
        self.recovery.interruptions
    }
}

impl AudioInput for RecoveringInput {
    fn read_frame(&mut self, frame: &mut [f32], timeout: Duration) -> Result<bool, AudioError> {
        let deadline = Instant::now() + timeout;
        let Some(input) = self.recovery.device(deadline)? else {
            return Ok(false);
        };

        let read = input.read_frame(frame, deadline.saturating_duration_since(Instant::now()));

        self.overruns = self.past_overruns + input.overruns();

        match read {
            Ok(true) => {
                self.starving_since = None;
                self.recovery.works();
                Ok(true)
            }

            Ok(false) => {
                let since = *self.starving_since.get_or_insert_with(Instant::now);

                if since.elapsed() >= STARVED_AFTER {
                    self.recovery
                        .lose(|| format!("nothing arrived for {STARVED_AFTER:?}"));
                }

                Ok(false)
            }

            Err(error) => {
                self.starving_since = None;
                self.past_overruns = self.overruns;
                self.recovery.fail(error)?;
                Ok(false)
            }
        }
    }

    fn overruns(&self) -> u64 {
        self.overruns
    }
}

pub struct RecoveringOutput {
    recovery: Recovery<Box<dyn AudioOutput>>,
    stats: AudioOutputStats,
    past: AudioOutputStats,
}

impl RecoveringOutput {
    pub fn start(name: &'static str, opener: OutputOpener) -> Self {
        let state = State::opening(&opener);

        Self::with_state(name, opener, state)
    }

    pub fn start_with(
        name: &'static str,
        output: Box<dyn AudioOutput>,
        opener: OutputOpener,
    ) -> Self {
        Self::with_state(name, opener, State::open(output))
    }

    fn with_state(
        name: &'static str,
        opener: OutputOpener,
        state: State<Box<dyn AudioOutput>>,
    ) -> Self {
        Self {
            recovery: Recovery::new(name, opener, state),
            stats: AudioOutputStats::default(),
            past: AudioOutputStats::default(),
        }
    }
}

impl AudioOutput for RecoveringOutput {
    fn submit(&mut self, pcm: &[f32]) -> Result<usize, AudioError> {
        let Some(output) = self.recovery.device(Instant::now())? else {
            return Ok(pcm.len());
        };

        let submitted = output.submit(pcm);

        self.stats = self.past.followed_by(output.stats());

        match submitted {
            Ok(dropped) => {
                self.recovery.works();
                Ok(dropped)
            }

            Err(error) => {
                self.past = self.stats;
                self.recovery.fail(error)?;
                Ok(pcm.len())
            }
        }
    }

    fn stats(&self) -> AudioOutputStats {
        self.stats
    }
}

impl AudioOutputStats {
    fn followed_by(self, current: Self) -> Self {
        Self {
            underruns: self.underruns + current.underruns,
            trims: self.trims + current.trims,
            overflows: self.overflows + current.overflows,
            jitter_target_us: current.jitter_target_us,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    const SLICE: Duration = Duration::from_millis(5);
    const PATIENCE: Duration = Duration::from_secs(10);

    struct Scripted {
        good_calls: usize,
        marker: f32,
        failure: fn() -> AudioError,
    }

    impl Scripted {
        fn call(&mut self) -> Result<(), AudioError> {
            self.good_calls = self.good_calls.checked_sub(1).ok_or_else(self.failure)?;
            Ok(())
        }
    }

    impl AudioInput for Scripted {
        fn read_frame(
            &mut self,
            frame: &mut [f32],
            _timeout: Duration,
        ) -> Result<bool, AudioError> {
            self.call()?;
            frame.fill(self.marker);
            Ok(true)
        }

        fn overruns(&self) -> u64 {
            2
        }
    }

    impl AudioOutput for Scripted {
        fn submit(&mut self, _pcm: &[f32]) -> Result<usize, AudioError> {
            self.call()?;
            Ok(0)
        }

        fn stats(&self) -> AudioOutputStats {
            AudioOutputStats {
                underruns: 1,
                trims: 2,
                overflows: 3,
                jitter_target_us: 10_000,
            }
        }
    }

    fn device_gone() -> AudioError {
        AudioError::DeviceOpenAborted
    }

    fn caller_mistake() -> AudioError {
        AudioError::UnalignedSamples {
            channels: 2,
            samples: 3,
        }
    }

    fn scripted_opener<T: Send + 'static>(
        refusals: usize,
        make: impl Fn(usize) -> T + Send + Sync + 'static,
    ) -> (Opener<T>, Arc<AtomicUsize>) {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let opener: Opener<T> = Arc::new(move || {
            let attempt = counted.fetch_add(1, Ordering::Relaxed);

            if attempt < refusals {
                return Err(device_gone());
            }

            Ok(make(attempt))
        });

        (opener, attempts)
    }

    fn input_opener(refusals: usize, good_calls: usize) -> (InputOpener, Arc<AtomicUsize>) {
        scripted_opener(refusals, move |attempt| {
            Box::new(Scripted {
                good_calls,
                marker: f32::from(u8::try_from(attempt).unwrap()),
                failure: device_gone,
            }) as Box<dyn AudioInput>
        })
    }

    fn next_frame(input: &mut RecoveringInput) -> f32 {
        let deadline = Instant::now() + PATIENCE;
        let mut frame = [f32::NAN];

        while !input.read_frame(&mut frame, SLICE).unwrap() {
            assert!(
                Instant::now() < deadline,
                "no frame arrived within {PATIENCE:?}"
            );
        }

        frame[0]
    }

    #[test]
    fn an_input_missing_at_the_start_delivers_once_it_appears() {
        let (opener, attempts) = input_opener(2, 100);
        let started = Instant::now();
        let mut input = RecoveringInput::start("test input", opener);

        let marker = next_frame(&mut input);

        assert!((marker - 2.0).abs() < f32::EPSILON);
        assert_eq!(attempts.load(Ordering::Relaxed), 3);
        assert_eq!(input.interruptions(), 1);
        assert!(started.elapsed() >= FIRST_RETRY_PAUSE * 3);
    }

    #[test]
    fn an_input_lost_midway_is_opened_again_and_keeps_its_overruns() {
        let (opener, attempts) = input_opener(0, 2);
        let mut input = RecoveringInput::start("test input", opener);

        let markers = [
            next_frame(&mut input),
            next_frame(&mut input),
            next_frame(&mut input),
        ];

        assert_eq!(markers.map(f32::to_bits), [0.0, 0.0, 1.0].map(f32::to_bits));
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert_eq!(input.interruptions(), 1);
        assert_eq!(input.overruns(), 4);
    }

    #[test]
    fn an_input_that_goes_quiet_counts_as_lost_but_stays_open() {
        struct Starved;

        impl AudioInput for Starved {
            fn read_frame(
                &mut self,
                _frame: &mut [f32],
                timeout: Duration,
            ) -> Result<bool, AudioError> {
                thread::sleep(timeout);
                Ok(false)
            }
        }

        let (opener, attempts) = scripted_opener(0, |_| Box::new(Starved) as Box<dyn AudioInput>);
        let mut input = RecoveringInput::start("test input", opener);
        let deadline = Instant::now() + STARVED_AFTER * 2;

        input.read_frame(&mut [0.0], SLICE).unwrap();

        let interrupted_at_once = input.interruptions();

        while Instant::now() < deadline {
            input.read_frame(&mut [0.0], SLICE).unwrap();
        }

        assert_eq!(interrupted_at_once, 0);
        assert_eq!(input.interruptions(), 1);
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_read_never_outlasts_its_timeout_while_the_device_opens_or_is_awaited() {
        let gate = Arc::new(Barrier::new(2));
        let held = Arc::clone(&gate);
        let opener: InputOpener = Arc::new(move || {
            held.wait();
            Err(device_gone())
        });
        let mut input = RecoveringInput::start("test input", opener);
        let mut frame = [0.0];

        let opening = Instant::now();
        let delivered_while_opening = input.read_frame(&mut frame, SLICE).unwrap();
        let opening = opening.elapsed();

        gate.wait();

        let deadline = Instant::now() + PATIENCE;

        while input.interruptions() == 0 && Instant::now() < deadline {
            input.read_frame(&mut frame, SLICE).unwrap();
        }

        let waiting = Instant::now();
        let delivered_while_waiting = input.read_frame(&mut frame, SLICE).unwrap();
        let waiting = waiting.elapsed();

        assert!(!delivered_while_opening);
        assert!(!delivered_while_waiting);
        assert!(opening >= SLICE && opening < FIRST_RETRY_PAUSE);
        assert!(waiting >= SLICE && waiting < FIRST_RETRY_PAUSE);
    }

    #[test]
    fn a_failure_no_retry_can_mend_is_reported() {
        let opener: InputOpener = Arc::new(|| Err(caller_mistake()));
        let mut input = RecoveringInput::start("test input", opener);

        let result = input.read_frame(&mut [0.0], PATIENCE);

        assert!(matches!(result, Err(AudioError::UnalignedSamples { .. })));
        assert_eq!(input.interruptions(), 0);
    }

    #[test]
    fn retries_slow_down_to_a_bounded_pace() {
        let (opener, _attempts) = input_opener(usize::MAX, 0);
        let mut recovery = Recovery::new(
            "test input",
            opener,
            State::Waiting {
                until: Instant::now(),
            },
        );

        let pauses: Vec<Duration> = (0..5)
            .map(|_| {
                let pause = recovery.pause;

                recovery.fail(device_gone()).unwrap();
                pause
            })
            .collect();

        assert_eq!(
            pauses,
            [250, 500, 1000, 2000, 2000].map(Duration::from_millis)
        );
        assert_eq!(recovery.interruptions, 1);
    }

    #[test]
    fn an_output_drops_what_it_cannot_play_and_never_blocks() {
        let (opener, attempts) = scripted_opener(1, |_| {
            Box::new(Scripted {
                good_calls: 100,
                marker: 0.0,
                failure: device_gone,
            }) as Box<dyn AudioOutput>
        });
        let first = Box::new(Scripted {
            good_calls: 1,
            marker: 0.0,
            failure: device_gone,
        });

        let mut output = RecoveringOutput::start_with("test output", first, opener);

        let played = output.submit(&[0.0; 4]).unwrap();
        let lost = output.submit(&[0.0; 4]).unwrap();
        let lost_stats = output.stats();
        let started = Instant::now();
        let missing = output.submit(&[0.0; 4]).unwrap();
        let blocked = started.elapsed();

        assert_eq!((played, lost, missing), (0, 4, 4));
        assert!(blocked < FIRST_RETRY_PAUSE);
        assert_eq!(lost_stats.overflows, 3);

        let deadline = Instant::now() + PATIENCE;

        while output.submit(&[0.0; 4]).unwrap() != 0 && Instant::now() < deadline {
            thread::sleep(SLICE);
        }

        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert_eq!(output.stats().underruns, 2);
        assert_eq!(output.stats().overflows, 6);
        assert_eq!(output.stats().jitter_target_us, 10_000);
    }

    #[test]
    fn the_log_line_names_every_cause() {
        let error = AudioError::ThreadSpawn(std::io::Error::other("no threads left"));

        assert_eq!(
            cause_chain(&error),
            "audio thread could not be spawned: no threads left"
        );
    }
}

#[cfg(all(test, feature = "pipewire", target_os = "linux"))]
mod live_tests {
    use std::process::{Child, Command, Stdio};

    use rusplay_config::AudioConfig;

    use super::*;
    use crate::{AudioCapture, AudioPlayback};

    const LATE_SINK: &str = "{ factory.name=support.null-audio-sink node.name=late-sink \
                             media.class=Audio/Sink audio.position=[FL FR] }";
    const LEVEL: f32 = 0.25;

    struct NullSink(Child);

    impl NullSink {
        fn create() -> Self {
            let holder = Command::new("pw-cli")
                .args(["-m", "create-node", "adapter", LATE_SINK])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();

            Self(holder)
        }
    }

    impl Drop for NullSink {
        fn drop(&mut self) {
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }

    struct Link {
        input: RecoveringInput,
        output: RecoveringOutput,
        tone: Vec<f32>,
    }

    impl Link {
        fn frames_heard_in(&mut self, span: Duration) -> usize {
            let deadline = Instant::now() + span;
            let frame_period = Duration::from_millis(5);
            let mut frame = vec![0.0; self.tone.len()];
            let mut next = Instant::now();
            let mut heard = 0;

            while Instant::now() < deadline {
                if next <= Instant::now() {
                    self.output.submit(&self.tone).unwrap();
                    next += frame_period;
                }

                let delivered = self
                    .input
                    .read_frame(&mut frame, Duration::from_millis(1))
                    .unwrap();

                heard += usize::from(delivered && frame.iter().any(|sample| *sample > LEVEL / 2.0));
            }

            heard
        }
    }

    #[test]
    #[ignore = "needs a private PipeWire without a sink and RUSPLAY_PRIVATE_PIPEWIRE set"]
    fn sound_follows_a_sink_that_comes_and_goes() {
        assert!(
            std::env::var_os("RUSPLAY_PRIVATE_PIPEWIRE").is_some(),
            "this test adds a sink, so it only runs on a private PipeWire"
        );

        let config = AudioConfig::default();
        let samples = config.frame_samples() * usize::from(config.channels.channel_count());

        let input = RecoveringInput::start(
            "the test capture",
            Arc::new(move || Ok(Box::new(AudioCapture::start(&config)?) as Box<dyn AudioInput>)),
        );
        let output = RecoveringOutput::start(
            "the test output",
            Arc::new(move || Ok(Box::new(AudioPlayback::start(&config)?) as Box<dyn AudioOutput>)),
        );

        let mut link = Link {
            input,
            output,
            tone: vec![LEVEL; samples],
        };

        let heard_without_a_sink = link.frames_heard_in(Duration::from_secs(2));
        let sink = NullSink::create();
        let heard_with_a_sink = link.frames_heard_in(Duration::from_secs(5));

        drop(sink);
        link.frames_heard_in(Duration::from_millis(500));

        let heard_after_it_left = link.frames_heard_in(Duration::from_secs(2));
        let _sink = NullSink::create();
        let heard_when_it_returned = link.frames_heard_in(Duration::from_secs(5));

        assert_eq!(heard_without_a_sink, 0);
        assert!(heard_with_a_sink > 300, "{heard_with_a_sink} frames");
        assert_eq!(heard_after_it_left, 0);
        assert!(
            heard_when_it_returned > 300,
            "{heard_when_it_returned} frames"
        );
        assert_eq!(link.input.interruptions(), 2);
    }
}
