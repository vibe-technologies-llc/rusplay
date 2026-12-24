use std::{
    fmt,
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use rusplay_config::NetworkConfig;
use rusplay_input::{HeldInput, InputError, InputEvent, InputRecord, PadFeedback, StateRecord};
use rusplay_net::NetError;
use rusplay_priority::{ThreadRole, ThreadTuning};
use rusplay_protocol::{ControlMessage, InputAdmission, InputPacket, InputRecords, InputSequence};

use crate::{
    HostError, Stage,
    datagrams::ForwardedDatagram,
    outbox::ControlOutbox,
    shared::{Shared, StopOnDrop},
    tuning::TuningRefusals,
};

const SERVICE_INTERVAL: Duration = Duration::from_millis(4);
const MAX_BATCH_EVENTS: usize = 128;
const IDLE_SERVICE_INTERVAL: Duration = Duration::from_millis(50);
const STALLED_INJECTOR_WAIT: Duration = Duration::from_millis(250);
const INJECTOR_THREAD: &str = "rusplay-host-injector";
const INJECTOR_ROLE: ThreadRole = ThreadRole::Frame;
const INJECTOR_PANICKED: HostError = HostError::StagePanicked {
    stage: Stage::Input,
};

pub trait InputTarget {
    fn inject(&mut self, event: InputEvent) -> Result<(), InputError>;

    fn inject_batch(&mut self, events: &[InputEvent], results: &mut Vec<Result<(), InputError>>) {
        results.clear();
        results.extend(events.iter().map(|event| self.inject(*event)));
    }

    fn service(&mut self, feedback: &mut Vec<PadFeedback>) -> Result<(), InputError>;
}

pub struct InputFeed {
    sessions: Sender<InputSession>,
    refusals: TuningRefusals,
}

impl InputFeed {
    pub fn spawn<T, F>(network: &NetworkConfig, build: F) -> Result<Arc<Self>, HostError>
    where
        T: InputTarget + 'static,
        F: FnOnce() -> Result<T, HostError> + Send + 'static,
    {
        Self::tallying(network, TuningRefusals::default(), build)
    }

    pub(crate) fn tallying<T, F>(
        network: &NetworkConfig,
        refusals: TuningRefusals,
        build: F,
    ) -> Result<Arc<Self>, HostError>
    where
        T: InputTarget + 'static,
        F: FnOnce() -> Result<T, HostError> + Send + 'static,
    {
        let (sessions, waiting) = mpsc::channel();
        let (ready_sender, ready) = mpsc::channel();
        let tuning = ThreadTuning::from_config(network);
        let tally = refusals.clone();

        thread::Builder::new()
            .name(INJECTOR_THREAD.to_owned())
            .spawn(move || {
                tally.tune(tuning, INJECTOR_ROLE);

                match build() {
                    Ok(target) => {
                        ready_sender.send(Ok(())).ok();
                        serve_sessions(target, &waiting);
                    }

                    Err(error) => {
                        ready_sender.send(Err(error)).ok();
                    }
                }
            })
            .map_err(|source| HostError::SpawnStage {
                stage: Stage::Input,
                source,
            })?;

        match ready.recv() {
            Ok(Ok(())) => Ok(Arc::new(Self { sessions, refusals })),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(INJECTOR_PANICKED),
        }
    }

    pub(crate) fn serve(&self, links: InputLinks) -> Result<(), HostError> {
        let (finished, outcome) = mpsc::channel();
        let shared = Arc::clone(&links.shared);

        self.sessions
            .send(InputSession { links, finished })
            .map_err(|_| INJECTOR_PANICKED)?;

        wait_for_injector(&shared, &outcome)
    }

    pub(crate) fn thread_priority_failures(&self) -> u64 {
        self.refusals.count()
    }
}

fn wait_for_injector(
    shared: &Shared,
    outcome: &Receiver<Result<(), HostError>>,
) -> Result<(), HostError> {
    let mut stopping = false;

    loop {
        match outcome.recv_timeout(STALLED_INJECTOR_WAIT) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Disconnected) => return Err(INJECTOR_PANICKED),

            Err(RecvTimeoutError::Timeout) if stopping => {
                shared.counters.input_failures.increment();
                return Ok(());
            }

            Err(RecvTimeoutError::Timeout) => stopping = shared.stopped(),
        }
    }
}

struct InputSession {
    links: InputLinks,
    finished: Sender<Result<(), HostError>>,
}

impl InputSession {
    fn serve(self, target: &mut dyn InputTarget) {
        let result = run(&self.links, target);

        self.finished.send(result).ok();
    }
}

fn serve_sessions(mut target: impl InputTarget, sessions: &Receiver<InputSession>) {
    let mut idle = Vec::new();

    loop {
        match sessions.recv_timeout(IDLE_SERVICE_INTERVAL) {
            Ok(session) => session.serve(&mut target),

            Err(RecvTimeoutError::Timeout) => {
                idle.clear();
                target.service(&mut idle).ok();
            }

            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn control_message(feedback: PadFeedback) -> ControlMessage {
    match feedback {
        PadFeedback::Rumble(command) => ControlMessage::Rumble {
            slot: command.slot,
            strong: command.strong,
            weak: command.weak,
            delay_ms: command.delay_ms,
            duration_ms: command.duration_ms,
        },
        PadFeedback::Lightbar {
            slot,
            red,
            green,
            blue,
        } => ControlMessage::Lightbar {
            slot,
            red,
            green,
            blue,
        },
        PadFeedback::PlayerLeds { slot, mask } => ControlMessage::PlayerLeds { slot, mask },
        PadFeedback::TriggerEffect {
            slot,
            right,
            effect,
        } => ControlMessage::TriggerEffect {
            slot,
            right,
            effect,
        },
    }
}

impl fmt::Debug for InputFeed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("InputFeed").finish_non_exhaustive()
    }
}

pub(crate) struct InputLinks {
    pub shared: Arc<Shared>,
    pub datagrams: Receiver<ForwardedDatagram>,
    pub outbox: Arc<ControlOutbox>,
}

fn run(links: &InputLinks, target: &mut dyn InputTarget) -> Result<(), HostError> {
    let _stop = StopOnDrop(Arc::clone(&links.shared));
    let mut stage = InputStage::new(&links.shared, &links.outbox);

    let result = stage.serve(target, &links.datagrams);

    stage.release_all(target);

    result
}

struct InputStage<'a> {
    shared: &'a Shared,
    outbox: &'a ControlOutbox,
    sequence: InputSequence,
    epoch: u32,
    held: HeldInput,
    pending: Vec<InputEvent>,
    repairs: Vec<InputEvent>,
    outcomes: Vec<Result<(), InputError>>,
    commands: Vec<PadFeedback>,
    access_reported: bool,
}

impl<'a> InputStage<'a> {
    fn new(shared: &'a Shared, outbox: &'a ControlOutbox) -> Self {
        Self {
            shared,
            outbox,
            sequence: InputSequence::new(),
            epoch: shared.client.epoch(),
            held: HeldInput::new(),
            pending: Vec::new(),
            repairs: Vec::new(),
            outcomes: Vec::new(),
            commands: Vec::new(),
            access_reported: false,
        }
    }

    fn serve(
        &mut self,
        target: &mut dyn InputTarget,
        datagrams: &Receiver<ForwardedDatagram>,
    ) -> Result<(), HostError> {
        self.serve_every(SERVICE_INTERVAL, target, datagrams)
    }

    fn serve_every(
        &mut self,
        interval: Duration,
        target: &mut dyn InputTarget,
        datagrams: &Receiver<ForwardedDatagram>,
    ) -> Result<(), HostError> {
        let mut cadence = ServiceCadence::starting(Instant::now(), interval);

        while !self.shared.stopped() {
            self.follow_client(target);

            match datagrams.recv_timeout(cadence.wait(Instant::now())) {
                Ok(datagram) => {
                    self.admit(target, &datagram);
                    self.admit_queued(target, datagrams, cadence);
                    self.flush(target);
                }

                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }

            let now = Instant::now();

            if cadence.is_due(now) {
                self.service(target)?;
                cadence.serviced(now);
            }
        }

        Ok(())
    }

    fn admit_queued(
        &mut self,
        target: &mut dyn InputTarget,
        datagrams: &Receiver<ForwardedDatagram>,
        cadence: ServiceCadence,
    ) {
        while !cadence.is_due(Instant::now())
            && let Ok(next) = datagrams.try_recv()
        {
            self.admit(target, &next);
        }
    }

    fn follow_client(&mut self, target: &mut dyn InputTarget) {
        let epoch = self.shared.client.epoch();

        if epoch == self.epoch {
            return;
        }

        self.release_all(target);
        self.held = HeldInput::new();
        self.sequence.reset();
        self.epoch = epoch;
    }

    fn admit(&mut self, target: &mut dyn InputTarget, datagram: &ForwardedDatagram) {
        self.follow_client(target);

        if datagram.epoch == self.epoch {
            self.queue_datagram(target, &datagram.bytes);
        } else {
            self.shared.counters.input_packets_stale.increment();
        }
    }

    fn queue_datagram(&mut self, target: &mut dyn InputTarget, datagram: &[u8]) {
        let counters = &self.shared.counters;
        let Ok(packet) = InputPacket::read(datagram) else {
            counters.malformed_datagrams.increment();
            return;
        };

        counters.input_packets.increment();

        match self.sequence.admit(packet.sequence) {
            InputAdmission::Stale => counters.input_packets_stale.increment(),
            InputAdmission::Current => self.queue_section(target, packet.current_records()),

            InputAdmission::PreviousAndCurrent => {
                self.queue_section(target, packet.previous_records());
                self.queue_section(target, packet.current_records());
            }
        }
    }

    fn queue_section(&mut self, target: &mut dyn InputTarget, records: InputRecords<'_>) {
        for bytes in records {
            let decoded = bytes.ok().and_then(|bytes| InputRecord::decode(bytes).ok());

            match decoded {
                Some(InputRecord::Event(event)) => self.pending.push(event),

                Some(InputRecord::State(state)) => {
                    self.flush(target);
                    self.reconcile(target, &state);
                }

                None => self.shared.counters.malformed_datagrams.increment(),
            }
        }

        if self.pending.len() >= MAX_BATCH_EVENTS {
            self.flush(target);
        }
    }

    fn flush(&mut self, target: &mut dyn InputTarget) {
        let mut events = std::mem::take(&mut self.pending);

        self.inject_all(target, &events);
        events.clear();
        self.pending = events;
    }

    fn reconcile(&mut self, target: &mut dyn InputTarget, state: &StateRecord) {
        self.shared.counters.input_state_records.increment();

        let mut events = std::mem::take(&mut self.repairs);

        events.clear();
        self.held.reconcile(state, &mut events);

        let repaired = self.inject_all(target, &events);

        self.shared
            .counters
            .input_events_repaired
            .add(repaired as u64);
        self.repairs = events;
    }

    fn inject_all(&mut self, target: &mut dyn InputTarget, events: &[InputEvent]) -> usize {
        if events.is_empty() {
            return 0;
        }

        let counters = &self.shared.counters;
        let mut injected = 0;

        target.inject_batch(events, &mut self.outcomes);

        for (event, outcome) in events.iter().zip(&self.outcomes) {
            match outcome {
                Ok(()) => {
                    self.held.observe(event);
                    counters.input_events.increment();
                    injected += 1;
                }

                Err(error) if error.is_device_access_denied() && !self.access_reported => {
                    self.access_reported = true;
                    eprintln!("rusplay-host: input: {error}");
                }

                Err(_) => {}
            }
        }

        let failed = events.len() - injected;

        counters.input_failures.add(failed as u64);

        injected
    }

    fn service(&mut self, target: &mut dyn InputTarget) -> Result<(), HostError> {
        let counters = &self.shared.counters;

        self.commands.clear();

        if target.service(&mut self.commands).is_err() {
            counters.input_failures.increment();
        }

        if self.commands.is_empty() || self.shared.stopped() {
            return Ok(());
        }

        for feedback in self.commands.drain(..) {
            let rumble = matches!(feedback, PadFeedback::Rumble(_));
            let sent = self
                .outbox
                .channel()
                .send(control_message(feedback), Instant::now());
            let (delivered, dropped) = if rumble {
                (&counters.rumble_sent, &counters.rumble_dropped)
            } else {
                (&counters.feedback_sent, &counters.feedback_dropped)
            };

            match sent {
                Ok(_) => delivered.increment(),
                Err(NetError::ControlWindowFull { .. }) => dropped.increment(),
                Err(error) => return Err(error.into()),
            }
        }

        self.outbox.flush()
    }

    fn release_all(&mut self, target: &mut dyn InputTarget) {
        self.flush(target);

        let mut events = Vec::new();

        self.held.release_all(&mut events);

        self.inject_all(target, &events);
    }
}

#[derive(Clone, Copy, Debug)]
struct ServiceCadence {
    interval: Duration,
    due: Instant,
}

impl ServiceCadence {
    fn starting(now: Instant, interval: Duration) -> Self {
        Self {
            interval,
            due: now + interval,
        }
    }

    fn wait(self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }

    fn is_due(self, now: Instant) -> bool {
        now >= self.due
    }

    fn serviced(&mut self, started: Instant) {
        self.due = started + self.interval;
    }
}

#[cfg(test)]
mod tests {
    use std::{
        marker::PhantomData,
        net::SocketAddr,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };

    use parking_lot::Mutex;
    use rusplay_input::{GamepadButton, GamepadEvent, RumbleCommand};
    use rusplay_net::{ControlChannel, ControlConfig, Transport, TransportOptions};
    use rusplay_protocol::push_input_record;

    use super::*;
    #[cfg(target_os = "linux")]
    use crate::tests::{TEST_NICE, current_thread_nice};
    use crate::{
        stats::HostStats,
        tests::{network_with_nice, refusals_of},
    };

    fn untuned() -> NetworkConfig {
        network_with_nice(0)
    }

    const NEVER: Duration = Duration::from_secs(3600);
    const WAIT: Duration = Duration::from_secs(5);
    const POLL: Duration = Duration::from_millis(1);
    const QUEUE_DATAGRAMS: usize = 256;
    const SERVICES_AWAITED: usize = 5;
    const FLOOD_DATAGRAMS: u64 = 2_000;

    impl InputStage<'_> {
        fn apply_datagram(&mut self, target: &mut dyn InputTarget, datagram: &[u8]) {
            self.queue_datagram(target, datagram);
            self.flush(target);
        }
    }

    #[derive(Default)]
    struct Recorder {
        events: Vec<InputEvent>,
        failing: bool,
    }

    impl InputTarget for Recorder {
        fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
            if self.failing {
                return Err(InputError::SinkClosed);
            }

            self.events.push(event);
            Ok(())
        }

        fn service(&mut self, _feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            Ok(())
        }
    }

    struct Rig {
        shared: Arc<Shared>,
        outbox: Arc<ControlOutbox>,
    }

    impl Rig {
        fn new() -> Self {
            let network = rusplay_config::NetworkConfig::default();
            let transport = Transport::bind(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                TransportOptions::from(&network),
            )
            .unwrap();
            let address = transport.local_addr().unwrap();

            let shared = Arc::new(Shared::new(address));
            let outbox = Arc::new(ControlOutbox::new(
                ControlChannel::new(ControlConfig::from(&network)),
                Arc::new(transport),
                Arc::clone(&shared.client),
            ));

            Self { shared, outbox }
        }

        fn stage(&self) -> InputStage<'_> {
            InputStage::new(&self.shared, &self.outbox)
        }

        fn links(&self, datagrams: Receiver<ForwardedDatagram>) -> InputLinks {
            InputLinks {
                shared: Arc::clone(&self.shared),
                datagrams,
                outbox: Arc::clone(&self.outbox),
            }
        }

        fn serve_on(
            &self,
            feed: &Arc<InputFeed>,
            datagrams: Receiver<ForwardedDatagram>,
        ) -> thread::JoinHandle<Result<(), HostError>> {
            let feed = Arc::clone(feed);
            let links = self.links(datagrams);

            thread::spawn(move || feed.serve(links))
        }

        fn stats(&self) -> HostStats {
            self.shared.counters.snapshot()
        }
    }

    fn key(keycode: u32, pressed: bool) -> InputEvent {
        InputEvent::Key { keycode, pressed }
    }

    fn section(records: &[InputRecord]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoded = Vec::new();

        for record in records {
            encoded.clear();
            record.encode_into(&mut encoded);
            push_input_record(&mut out, &encoded).unwrap();
        }
        out
    }

    fn datagram(sequence: u32, current: &[InputRecord], previous: &[InputRecord]) -> Vec<u8> {
        let current = section(current);
        let previous = section(previous);
        let mut out = Vec::new();

        InputPacket {
            sequence,
            current: &current,
            previous: &previous,
        }
        .write(&mut out)
        .unwrap();
        out
    }

    fn event(event: InputEvent) -> InputRecord {
        InputRecord::Event(event)
    }

    fn snapshot_of(events: &[InputEvent]) -> Vec<InputRecord> {
        let mut held = HeldInput::new();

        for event in events {
            held.observe(event);
        }

        let mut records = Vec::new();

        held.snapshot(&mut records);
        records.into_iter().map(InputRecord::State).collect()
    }

    struct ThreadBound {
        events: Arc<Mutex<Vec<InputEvent>>>,
        rumble: PadFeedback,
        _not_send: PhantomData<*const ()>,
    }

    impl InputTarget for ThreadBound {
        fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
            self.events.lock().push(event);
            Ok(())
        }

        fn service(&mut self, feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            feedback.push(self.rumble);
            Ok(())
        }
    }

    #[test]
    fn a_target_that_cannot_leave_its_thread_is_driven_through_the_injector_thread() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let rumble = PadFeedback::Rumble(RumbleCommand {
            slot: 1,
            strong: 7,
            weak: 3,
            delay_ms: 0,
            duration_ms: 100,
        });
        let recorded = Arc::clone(&events);

        let feed = InputFeed::spawn(&untuned(), move || {
            Ok(ThreadBound {
                events: recorded,
                rumble,
                _not_send: PhantomData,
            })
        })
        .unwrap();
        let rig = Rig::new();
        let (sender, datagrams) = mpsc::sync_channel(QUEUE_DATAGRAMS);

        sender
            .send(forwarded(&rig, 0, &[event(key(30, true))]))
            .unwrap();

        let serving = rig.serve_on(&feed, datagrams);
        let rumbled = wait_until(|| rig.stats().rumble_sent > 0);

        rig.shared.stop();
        serving.join().unwrap().unwrap();

        assert!(rumbled);
        assert_eq!(*events.lock(), vec![key(30, true), key(30, false)]);
    }

    #[test]
    fn the_feed_serves_one_session_after_another() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&events);
        let feed = InputFeed::spawn(&untuned(), move || {
            Ok(ThreadBound {
                events: recorded,
                rumble: PadFeedback::Rumble(RumbleCommand::stop(0)),
                _not_send: PhantomData,
            })
        })
        .unwrap();

        for keycode in [1, 2] {
            let rig = Rig::new();
            let datagrams = queued(vec![forwarded(&rig, 0, &[event(key(keycode, true))])]);

            feed.serve(rig.links(datagrams)).unwrap();

            assert!(rig.shared.stopped());
        }

        assert_eq!(
            *events.lock(),
            vec![key(1, true), key(1, false), key(2, true), key(2, false)]
        );
    }

    struct Gated {
        open: Arc<AtomicBool>,
        events: Arc<Mutex<Vec<InputEvent>>>,
    }

    impl InputTarget for Gated {
        fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
            self.events.lock().push(event);
            wait_until(|| self.open.load(Ordering::Acquire));

            Ok(())
        }

        fn service(&mut self, feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            feedback.push(PadFeedback::Rumble(RumbleCommand::stop(0)));
            Ok(())
        }
    }

    #[test]
    fn a_session_ends_without_a_stalled_injector_which_lifts_the_held_input_once_it_recovers() {
        let open = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(Vec::new()));

        let gated = Gated {
            open: Arc::clone(&open),
            events: Arc::clone(&events),
        };
        let feed = InputFeed::spawn(&untuned(), move || Ok(gated)).unwrap();
        let rig = Rig::new();
        let datagrams = queued(vec![forwarded(&rig, 0, &[event(key(30, true))])]);

        let serving = rig.serve_on(&feed, datagrams);
        let stalled = wait_until(|| !events.lock().is_empty());

        rig.shared.stop();
        serving.join().unwrap().unwrap();

        assert!(stalled);
        assert_eq!(*events.lock(), vec![key(30, true)]);
        assert_eq!(rig.stats().input_failures, 1);

        open.store(true, Ordering::Release);

        let lifted = wait_until(|| events.lock().len() == 2);

        assert!(lifted);
        assert_eq!(*events.lock(), vec![key(30, true), key(30, false)]);
        assert_eq!(rig.stats().rumble_sent, 0);
    }

    struct Panics;

    impl InputTarget for Panics {
        fn inject(&mut self, _event: InputEvent) -> Result<(), InputError> {
            panic!("the target panics")
        }

        fn service(&mut self, _feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            Ok(())
        }
    }

    #[test]
    fn a_panicking_injector_stops_the_session_and_every_later_one() {
        let feed = InputFeed::spawn(&untuned(), || Ok(Panics)).unwrap();

        for _ in 0..2 {
            let rig = Rig::new();
            let datagrams = queued(vec![forwarded(&rig, 0, &[event(key(30, true))])]);

            let result = feed.serve(rig.links(datagrams));

            assert!(matches!(
                result,
                Err(HostError::StagePanicked {
                    stage: Stage::Input
                })
            ));
        }
    }

    #[test]
    fn a_target_that_fails_to_build_reports_why() {
        let built = InputFeed::spawn(&untuned(), || -> Result<Recorder, HostError> {
            Err(HostError::CaptureNotCompiled)
        });

        assert!(matches!(built, Err(HostError::CaptureNotCompiled)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_injector_thread_is_tuned_before_it_builds_its_target() {
        let (observed, building_nice) = mpsc::channel();

        let feed = InputFeed::spawn(&network_with_nice(TEST_NICE), move || {
            observed.send(current_thread_nice()).ok();
            Ok(Recorder::default())
        })
        .unwrap();

        assert_eq!(building_nice.recv().unwrap(), i32::from(TEST_NICE));
        assert_eq!(feed.thread_priority_failures(), 0);
    }

    #[test]
    fn a_refused_injector_tuning_is_counted_and_the_feed_still_injects() {
        let network = network_with_nice(-20);

        let feed = InputFeed::spawn(&network, || Ok(Recorder::default())).unwrap();
        let rig = Rig::new();
        let datagrams = queued(vec![forwarded(&rig, 0, &[event(key(30, true))])]);

        feed.serve(rig.links(datagrams)).unwrap();

        assert_eq!(rig.stats().input_events, 2);
        assert_eq!(
            feed.thread_priority_failures(),
            refusals_of(&network, INJECTOR_ROLE)
        );
    }

    #[test]
    fn dropping_the_feed_stops_the_injector_thread_and_drops_the_target() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&events);
        let feed = InputFeed::spawn(&untuned(), move || {
            Ok(ThreadBound {
                events: recorded,
                rumble: PadFeedback::Rumble(RumbleCommand::stop(0)),
                _not_send: PhantomData,
            })
        })
        .unwrap();

        assert_eq!(Arc::strong_count(&events), 2);

        drop(feed);

        let deadline = Instant::now() + Duration::from_secs(5);

        while Arc::strong_count(&events) > 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(Arc::strong_count(&events), 1);
    }

    #[test]
    fn events_reach_the_target_in_order() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(
            &mut target,
            &datagram(0, &[event(key(30, true)), event(key(31, true))], &[]),
        );
        stage.apply_datagram(&mut target, &datagram(1, &[event(key(30, false))], &[]));

        assert_eq!(
            target.events,
            vec![key(30, true), key(31, true), key(30, false)]
        );
        assert_eq!(rig.stats().input_events, 3);
        assert_eq!(rig.stats().input_packets, 2);
    }

    #[derive(Default)]
    struct Batches {
        sizes: Vec<usize>,
        rejected: Vec<InputEvent>,
    }

    impl InputTarget for Batches {
        fn inject(&mut self, _event: InputEvent) -> Result<(), InputError> {
            Ok(())
        }

        fn inject_batch(
            &mut self,
            events: &[InputEvent],
            results: &mut Vec<Result<(), InputError>>,
        ) {
            self.sizes.push(events.len());
            results.clear();
            results.extend(events.iter().map(|event| {
                if self.rejected.contains(event) {
                    Err(InputError::SinkClosed)
                } else {
                    Ok(())
                }
            }));
        }

        fn service(&mut self, _feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            Ok(())
        }
    }

    #[test]
    fn the_events_of_a_datagram_reach_the_target_as_one_batch() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Batches::default();

        stage.apply_datagram(
            &mut target,
            &datagram(
                0,
                &[
                    event(key(1, true)),
                    event(key(2, true)),
                    event(key(3, true)),
                ],
                &[],
            ),
        );

        assert_eq!(target.sizes, vec![3]);
        assert_eq!(rig.stats().input_events, 3);
    }

    #[test]
    fn a_state_record_sees_the_outcome_of_the_events_before_it() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Batches::default();
        let mut records = vec![event(key(30, true))];

        records.extend(snapshot_of(&[]));

        stage.apply_datagram(&mut target, &datagram(0, &records, &[]));

        assert_eq!(target.sizes, vec![1, 1]);
        assert_eq!(rig.stats().input_events_repaired, 1);
    }

    #[test]
    fn each_event_of_a_batch_keeps_its_own_outcome() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Batches {
            rejected: vec![key(2, true)],
            ..Batches::default()
        };

        stage.apply_datagram(
            &mut target,
            &datagram(0, &[event(key(1, true)), event(key(2, true))], &[]),
        );
        stage.release_all(&mut target);

        assert_eq!(rig.stats().input_events, 2);
        assert_eq!(rig.stats().input_failures, 1);
        assert_eq!(target.sizes, vec![2, 1]);
    }

    #[test]
    fn a_lost_datagram_is_recovered_from_the_next_ones_previous_section() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(&mut target, &datagram(0, &[event(key(1, true))], &[]));
        stage.apply_datagram(
            &mut target,
            &datagram(2, &[event(key(3, true))], &[event(key(2, true))]),
        );

        assert_eq!(
            target.events,
            vec![key(1, true), key(2, true), key(3, true)]
        );
    }

    #[test]
    fn duplicates_and_reordered_datagrams_are_dropped() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(&mut target, &datagram(5, &[event(key(1, true))], &[]));
        stage.apply_datagram(&mut target, &datagram(5, &[event(key(1, true))], &[]));
        stage.apply_datagram(&mut target, &datagram(4, &[event(key(2, true))], &[]));

        assert_eq!(target.events, vec![key(1, true)]);
        assert_eq!(rig.stats().input_packets_stale, 2);
    }

    #[test]
    fn a_new_client_address_restarts_the_datagram_sequence() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(&mut target, &datagram(50, &[event(key(1, true))], &[]));
        rig.shared
            .client
            .switch(SocketAddr::from(([127, 0, 0, 1], 9)));
        stage.follow_client(&mut target);
        target.events.clear();
        stage.apply_datagram(&mut target, &datagram(0, &[event(key(2, true))], &[]));

        assert_eq!(target.events, vec![key(2, true)]);
        assert_eq!(rig.stats().input_packets_stale, 0);
    }

    #[test]
    fn a_takeover_lifts_what_the_old_client_held() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();
        let pad = InputEvent::Gamepad {
            slot: 1,
            event: GamepadEvent::Connected,
        };

        stage.apply_datagram(
            &mut target,
            &datagram(0, &[event(key(30, true)), event(pad)], &[]),
        );
        target.events.clear();
        rig.shared
            .client
            .switch(SocketAddr::from(([127, 0, 0, 1], 9)));
        stage.follow_client(&mut target);

        let lifted = target.events.len();

        stage.apply_datagram(&mut target, &datagram(0, &snapshot_of(&[]), &[]));

        assert_eq!(lifted, 2);
        assert!(target.events.contains(&key(30, false)));
        assert_eq!(target.events.len(), 2);
        assert!(stage.held.is_idle());
    }

    #[test]
    fn datagrams_forwarded_for_the_old_client_are_dropped_after_a_takeover() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();
        let old_epoch = rig.shared.client.epoch();

        rig.shared
            .client
            .switch(SocketAddr::from(([127, 0, 0, 1], 9)));

        let new_epoch = rig.shared.client.epoch();

        stage.admit(
            &mut target,
            &ForwardedDatagram {
                epoch: old_epoch,
                bytes: datagram(900, &[event(key(1, true))], &[]),
            },
        );
        stage.admit(
            &mut target,
            &ForwardedDatagram {
                epoch: new_epoch,
                bytes: datagram(0, &[event(key(2, true))], &[]),
            },
        );
        stage.flush(&mut target);

        assert_eq!(target.events, vec![key(2, true)]);
        assert_eq!(rig.stats().input_packets_stale, 1);
    }

    #[test]
    fn a_snapshot_releases_a_key_whose_release_was_lost_twice() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(&mut target, &datagram(0, &[event(key(30, true))], &[]));
        stage.apply_datagram(&mut target, &datagram(3, &snapshot_of(&[]), &[]));

        assert_eq!(target.events, vec![key(30, true), key(30, false)]);
        assert_eq!(rig.stats().input_events_repaired, 1);
        assert_eq!(rig.stats().input_state_records, 4);
    }

    #[test]
    fn a_snapshot_presses_a_key_whose_press_was_lost_and_builds_pads() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();
        let pad = |event| InputEvent::Gamepad { slot: 1, event };
        let records = snapshot_of(&[
            key(57, true),
            pad(GamepadEvent::Connected),
            pad(GamepadEvent::Button {
                button: GamepadButton::SOUTH,
                pressed: true,
            }),
        ]);

        stage.apply_datagram(&mut target, &datagram(0, &records, &[]));

        assert_eq!(
            target.events,
            vec![
                key(57, true),
                pad(GamepadEvent::Connected),
                pad(GamepadEvent::Button {
                    button: GamepadButton::SOUTH,
                    pressed: true,
                }),
            ]
        );
    }

    #[test]
    fn an_agreeing_snapshot_injects_nothing() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(&mut target, &datagram(0, &[event(key(30, true))], &[]));
        stage.apply_datagram(
            &mut target,
            &datagram(1, &snapshot_of(&[key(30, true)]), &[]),
        );

        assert_eq!(target.events, vec![key(30, true)]);
        assert_eq!(rig.stats().input_events_repaired, 0);
    }

    #[test]
    fn a_failed_release_is_retried_by_the_next_snapshot() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(&mut target, &datagram(0, &[event(key(30, true))], &[]));
        target.failing = true;
        stage.apply_datagram(&mut target, &datagram(1, &[event(key(30, false))], &[]));
        target.failing = false;
        stage.apply_datagram(&mut target, &datagram(2, &snapshot_of(&[]), &[]));

        assert_eq!(target.events, vec![key(30, true), key(30, false)]);
        assert_eq!(rig.stats().input_failures, 1);
    }

    #[test]
    fn malformed_records_are_counted_and_the_rest_still_applies() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();
        let mut current = Vec::new();

        push_input_record(&mut current, &[200]).unwrap();

        let mut good = Vec::new();

        event(key(9, true)).encode_into(&mut good);
        push_input_record(&mut current, &good).unwrap();

        let mut bytes = Vec::new();

        InputPacket {
            sequence: 0,
            current: &current,
            previous: &[],
        }
        .write(&mut bytes)
        .unwrap();

        stage.apply_datagram(&mut target, &bytes);
        stage.apply_datagram(&mut target, &bytes[..8]);

        assert_eq!(target.events, vec![key(9, true)]);
        assert_eq!(rig.stats().malformed_datagrams, 2);
    }

    #[test]
    fn ending_the_session_lifts_what_was_still_held() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();

        stage.apply_datagram(
            &mut target,
            &datagram(
                0,
                &[
                    event(key(30, true)),
                    event(InputEvent::PointerButton {
                        button: 0x110,
                        pressed: true,
                    }),
                    event(InputEvent::Gamepad {
                        slot: 2,
                        event: GamepadEvent::Connected,
                    }),
                ],
                &[],
            ),
        );
        target.events.clear();
        stage.release_all(&mut target);

        assert_eq!(
            target.events,
            vec![
                key(30, false),
                InputEvent::PointerButton {
                    button: 0x110,
                    pressed: false,
                },
                InputEvent::Gamepad {
                    slot: 2,
                    event: GamepadEvent::Disconnected,
                },
            ]
        );
    }

    fn forwarded(rig: &Rig, sequence: u32, records: &[InputRecord]) -> ForwardedDatagram {
        ForwardedDatagram {
            epoch: rig.shared.client.epoch(),
            bytes: datagram(sequence, records, &[]),
        }
    }

    fn queued(datagrams: Vec<ForwardedDatagram>) -> Receiver<ForwardedDatagram> {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_DATAGRAMS);

        for datagram in datagrams {
            sender.send(datagram).unwrap();
        }

        receiver
    }

    fn wait_until(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + WAIT;

        while !done() {
            if Instant::now() >= deadline {
                return false;
            }

            thread::sleep(POLL);
        }

        true
    }

    #[derive(Default)]
    struct BatchLog {
        batches: Vec<Vec<InputEvent>>,
    }

    impl InputTarget for BatchLog {
        fn inject(&mut self, _event: InputEvent) -> Result<(), InputError> {
            Ok(())
        }

        fn inject_batch(
            &mut self,
            events: &[InputEvent],
            results: &mut Vec<Result<(), InputError>>,
        ) {
            self.batches.push(events.to_vec());
            results.clear();
            results.extend(events.iter().map(|_| Ok(())));
        }

        fn service(&mut self, _feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            Ok(())
        }
    }

    #[test]
    fn datagrams_queued_together_are_injected_as_one_batch_up_to_a_state_record() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = BatchLog::default();
        let mut repaired = vec![event(key(3, true))];

        repaired.extend(snapshot_of(&[]));

        let datagrams = queued(vec![
            forwarded(&rig, 0, &[event(key(1, true))]),
            forwarded(&rig, 1, &[event(key(2, true))]),
            forwarded(&rig, 2, &repaired),
            forwarded(&rig, 3, &[event(key(4, true))]),
        ]);

        stage.serve_every(NEVER, &mut target, &datagrams).unwrap();

        assert_eq!(
            target.batches,
            vec![
                vec![key(1, true), key(2, true), key(3, true)],
                vec![key(1, false), key(2, false), key(3, false)],
                vec![key(4, true)],
            ]
        );
        assert_eq!(rig.stats().input_packets, 4);
        assert_eq!(rig.stats().input_events_repaired, 3);
    }

    #[test]
    fn a_batch_is_flushed_once_it_holds_the_event_limit() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = BatchLog::default();
        let count = u32::try_from(MAX_BATCH_EVENTS + 72).unwrap();

        let datagrams = queued(
            (0..count)
                .map(|sequence| forwarded(&rig, sequence, &[event(key(sequence, true))]))
                .collect(),
        );

        stage.serve_every(NEVER, &mut target, &datagrams).unwrap();

        let sizes: Vec<usize> = target.batches.iter().map(Vec::len).collect();

        assert_eq!(sizes, vec![MAX_BATCH_EVENTS, 72]);
        assert_eq!(
            target.batches.concat(),
            (0..count).map(|code| key(code, true)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_takeover_injects_what_was_queued_before_lifting_it() {
        let rig = Rig::new();
        let mut stage = rig.stage();
        let mut target = Recorder::default();
        let old = forwarded(&rig, 0, &[event(key(1, true))]);

        stage.admit(&mut target, &old);
        rig.shared
            .client
            .switch(SocketAddr::from(([127, 0, 0, 1], 9)));
        stage.admit(&mut target, &forwarded(&rig, 0, &[event(key(2, true))]));
        stage.flush(&mut target);

        assert_eq!(
            target.events,
            vec![key(1, true), key(1, false), key(2, true)]
        );
    }

    struct Counting {
        services: Arc<AtomicUsize>,
        injected: Sender<()>,
    }

    impl InputTarget for Counting {
        fn inject(&mut self, _event: InputEvent) -> Result<(), InputError> {
            self.injected.send(()).ok();
            Ok(())
        }

        fn service(&mut self, _feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
            self.services.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    fn motion(epoch: u32, sequence: u32) -> ForwardedDatagram {
        ForwardedDatagram {
            epoch,
            bytes: datagram(
                sequence,
                &[event(InputEvent::PointerMotion { dx: 1.0, dy: 0.0 })],
                &[],
            ),
        }
    }

    #[test]
    fn datagrams_arriving_back_to_back_do_not_service_the_target() {
        const DATAGRAMS: u32 = 200;

        let rig = Rig::new();
        let mut stage = rig.stage();

        let services = Arc::new(AtomicUsize::new(0));
        let (injected, injections) = mpsc::channel();

        let mut target = Counting {
            services: Arc::clone(&services),
            injected,
        };
        let epoch = rig.shared.client.epoch();
        let (sender, datagrams) = mpsc::sync_channel(QUEUE_DATAGRAMS);

        let feeder = thread::spawn(move || {
            for sequence in 0..DATAGRAMS {
                sender.send(motion(epoch, sequence)).unwrap();
                injections.recv_timeout(WAIT).unwrap();
            }
        });

        stage.serve_every(NEVER, &mut target, &datagrams).unwrap();
        feeder.join().unwrap();

        assert_eq!(rig.stats().input_events, u64::from(DATAGRAMS));
        assert_eq!(services.load(Ordering::Relaxed), 0);
    }

    fn serviced_within(services: usize, elapsed: Duration) -> bool {
        SERVICE_INTERVAL * u32::try_from(services).unwrap() <= elapsed
    }

    #[test]
    fn an_idle_stage_services_the_target_every_interval() {
        let rig = Rig::new();
        let mut stage = rig.stage();

        let services = Arc::new(AtomicUsize::new(0));
        let (injected, _injections) = mpsc::channel();

        let mut target = Counting {
            services: Arc::clone(&services),
            injected,
        };
        let (_sender, datagrams) = mpsc::sync_channel(QUEUE_DATAGRAMS);
        let watcher = {
            let shared = Arc::clone(&rig.shared);
            let services = Arc::clone(&services);
            thread::spawn(move || {
                let reached = wait_until(|| services.load(Ordering::Relaxed) >= SERVICES_AWAITED);

                shared.stop();
                reached
            })
        };

        let started = Instant::now();

        stage.serve(&mut target, &datagrams).unwrap();

        let elapsed = started.elapsed();
        let count = services.load(Ordering::Relaxed);

        assert!(watcher.join().unwrap());
        assert!(count >= SERVICES_AWAITED);
        assert!(serviced_within(count, elapsed));
    }

    #[test]
    fn a_flooded_stage_still_services_the_target_every_interval() {
        let rig = Rig::new();
        let mut stage = rig.stage();

        let services = Arc::new(AtomicUsize::new(0));
        let (injected, _injections) = mpsc::channel();

        let mut target = Counting {
            services: Arc::clone(&services),
            injected,
        };
        let epoch = rig.shared.client.epoch();
        let (sender, datagrams) = mpsc::sync_channel(QUEUE_DATAGRAMS);

        let flood = {
            let shared = Arc::clone(&rig.shared);
            thread::spawn(move || {
                let mut sequence = 0;

                while !shared.stopped() {
                    if sender.try_send(motion(epoch, sequence)).is_ok() {
                        sequence += 1;
                    }
                }
            })
        };
        let watcher = {
            let shared = Arc::clone(&rig.shared);
            let services = Arc::clone(&services);
            thread::spawn(move || {
                let flooded =
                    wait_until(|| shared.counters.snapshot().input_packets >= FLOOD_DATAGRAMS);
                let before = services.load(Ordering::Relaxed);
                let kept_up =
                    wait_until(|| services.load(Ordering::Relaxed) >= before + SERVICES_AWAITED);

                shared.stop();
                flooded && kept_up
            })
        };

        let started = Instant::now();

        stage.serve(&mut target, &datagrams).unwrap();

        let elapsed = started.elapsed();

        flood.join().unwrap();

        assert!(watcher.join().unwrap());
        assert!(rig.stats().input_packets >= FLOOD_DATAGRAMS);
        assert!(serviced_within(services.load(Ordering::Relaxed), elapsed));
    }

    #[test]
    fn the_receive_wait_ends_when_the_next_service_is_due() {
        let start = Instant::now();
        let cadence = ServiceCadence::starting(start, SERVICE_INTERVAL);

        assert_eq!(cadence.wait(start), SERVICE_INTERVAL);
        assert_eq!(
            cadence.wait(start + Duration::from_millis(3)),
            Duration::from_millis(1)
        );
        assert_eq!(cadence.wait(start + SERVICE_INTERVAL), Duration::ZERO);
        assert_eq!(cadence.wait(start + Duration::from_secs(1)), Duration::ZERO);
    }

    #[test]
    fn a_service_is_due_one_interval_after_the_last_one_started() {
        let start = Instant::now();
        let mut cadence = ServiceCadence::starting(start, SERVICE_INTERVAL);
        let late = start + Duration::from_millis(9);

        assert!(!cadence.is_due(start));
        assert!(!cadence.is_due(start + Duration::from_millis(3)));
        assert!(cadence.is_due(start + SERVICE_INTERVAL));

        cadence.serviced(late);

        assert!(!cadence.is_due(late + Duration::from_millis(3)));
        assert!(cadence.is_due(late + SERVICE_INTERVAL));
        assert_eq!(cadence.wait(late), SERVICE_INTERVAL);
    }
}
