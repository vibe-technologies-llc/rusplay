use std::{
    fmt,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex, MutexGuard};
use rusplay_config::InputConfig;
use rusplay_input::{
    FeedbackOutcome, GamepadEvent, HeldInput, InputError, InputEvent, InputRecord, PadFeedback,
    StateRecord, TouchEvent,
    capture::EventCoalescer,
    gamepad::{PhysicalGamepads, PhysicalOptions},
};
use rusplay_net::Transport;
use rusplay_protocol::{InputPacket, push_input_record};

use crate::{ClientError, stats::Counters};

const IDLE_WAKE: Duration = Duration::from_millis(10);
const GAMEPAD_POLL: Duration = Duration::from_millis(5);
const MAX_RECORD_LEN: usize = StateRecord::MAX_ENCODED_LEN + 1;
const FOLLOW_UP_RESEND_DELAYS: u32 = 4;
const FOLLOW_UP_BACKOFF: u32 = 4;

#[derive(Clone)]
pub struct InputHandle {
    lane: Arc<InputLane>,
}

impl InputHandle {
    pub(crate) fn new(lane: Arc<InputLane>) -> Self {
        Self { lane }
    }

    pub(crate) fn lane(&self) -> Arc<InputLane> {
        Arc::clone(&self.lane)
    }

    pub fn send(&self, event: InputEvent) -> bool {
        self.send_all([event])
    }

    pub fn send_all(&self, events: impl IntoIterator<Item = InputEvent>) -> bool {
        self.lane.send(events)
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn leave_to_stage(&self, events: impl IntoIterator<Item = InputEvent>) -> bool {
        self.lane.leave_to_stage(events)
    }
}

impl fmt::Debug for InputHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InputHandle")
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(crate) struct InputPacketer {
    sequence: u32,
    section_limit: usize,
    previous: Vec<u8>,
    tail_pending: bool,
}

impl InputPacketer {
    pub(crate) fn new(datagram_budget: usize) -> Self {
        let sections = datagram_budget.saturating_sub(InputPacket::OVERHEAD);

        Self {
            sequence: 0,
            section_limit: (sections / 2).max(MAX_RECORD_LEN),
            previous: Vec::new(),
            tail_pending: false,
        }
    }

    pub(crate) fn needs_repeat(&self) -> bool {
        self.tail_pending
    }

    pub(crate) fn pack(
        &mut self,
        events: &[InputEvent],
        out: &mut Vec<Vec<u8>>,
    ) -> Result<(), ClientError> {
        self.pack_records(events.iter().copied().map(InputRecord::Event), out)
    }

    pub(crate) fn pack_state(
        &mut self,
        records: &[StateRecord],
        out: &mut Vec<Vec<u8>>,
    ) -> Result<(), ClientError> {
        self.pack_records(records.iter().copied().map(InputRecord::State), out)
    }

    fn pack_records(
        &mut self,
        records: impl Iterator<Item = InputRecord>,
        out: &mut Vec<Vec<u8>>,
    ) -> Result<(), ClientError> {
        let mut current = Vec::new();
        let mut encoded = Vec::new();
        let mut stateful = false;

        for record in records {
            encoded.clear();
            record.encode_into(&mut encoded);

            if !current.is_empty() && current.len() + 1 + encoded.len() > self.section_limit {
                self.emit(std::mem::take(&mut current), stateful, out)?;
                stateful = false;
            }

            push_input_record(&mut current, &encoded)?;
            stateful |= matches!(record, InputRecord::Event(event) if changes_state(&event));
        }

        if current.is_empty() {
            Ok(())
        } else {
            self.emit(current, stateful, out)
        }
    }

    pub(crate) fn repeat(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), ClientError> {
        let mut datagram = Vec::new();

        InputPacket {
            sequence: self.sequence,
            current: &[],
            previous: &self.previous,
        }
        .write(&mut datagram)?;

        out.push(datagram);
        self.sequence = self.sequence.wrapping_add(1);
        self.tail_pending = false;

        Ok(())
    }

    fn emit(
        &mut self,
        current: Vec<u8>,
        stateful: bool,
        out: &mut Vec<Vec<u8>>,
    ) -> Result<(), ClientError> {
        let mut datagram = Vec::new();

        InputPacket {
            sequence: self.sequence,
            current: &current,
            previous: &self.previous,
        }
        .write(&mut datagram)?;

        out.push(datagram);
        self.sequence = self.sequence.wrapping_add(1);
        self.previous = current;
        self.tail_pending = stateful;

        Ok(())
    }
}

fn changes_state(event: &InputEvent) -> bool {
    match event {
        InputEvent::Key { .. } | InputEvent::PointerButton { .. } | InputEvent::Locks(_) => true,
        InputEvent::Touch { event, .. } => !matches!(event, TouchEvent::Motion { .. }),
        InputEvent::Gamepad { event, .. } => !matches!(
            event,
            GamepadEvent::Axis { .. }
                | GamepadEvent::Sensor { .. }
                | GamepadEvent::TouchpadMotion { .. }
        ),
        InputEvent::PointerMotion { .. }
        | InputEvent::PointerAbsolute { .. }
        | InputEvent::Scroll { .. } => false,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct InputTiming {
    pub resend_delay: Duration,
    pub snapshot_interval: Duration,
}

impl From<&InputConfig> for InputTiming {
    fn from(config: &InputConfig) -> Self {
        Self {
            resend_delay: Duration::from_millis(u64::from(config.resend_delay_ms)),
            snapshot_interval: Duration::from_millis(u64::from(config.snapshot_interval_ms)),
        }
    }
}

#[derive(Debug)]
struct SnapshotSchedule {
    interval: Duration,
    first_follow_up: Duration,
    follow_up: Duration,
    due: Option<Instant>,
}

impl SnapshotSchedule {
    fn new(timing: InputTiming, now: Instant) -> Self {
        let interval = timing.snapshot_interval;

        Self {
            interval,
            first_follow_up: timing.resend_delay * FOLLOW_UP_RESEND_DELAYS,
            follow_up: interval,
            due: (!interval.is_zero()).then(|| now + interval),
        }
    }

    fn due(&self) -> Option<Instant> {
        self.due
    }

    fn state_changed(&mut self, now: Instant) {
        let Some(due) = self.due else {
            return;
        };

        if self.first_follow_up.is_zero() {
            return;
        }

        self.due = Some(due.min(now + self.first_follow_up));
        self.follow_up = self.first_follow_up.saturating_mul(FOLLOW_UP_BACKOFF);
    }

    fn sent(&mut self, now: Instant) {
        self.due = Some(now + self.follow_up.min(self.interval));
        self.follow_up = self.follow_up.saturating_mul(FOLLOW_UP_BACKOFF);
    }
}

struct Outbound {
    timing: InputTiming,
    packeter: InputPacketer,
    waiting: EventCoalescer,
    held: HeldInput,
    repeat_at: Option<Instant>,
    snapshots: SnapshotSchedule,
    events: Vec<InputEvent>,
    records: Vec<StateRecord>,
}

impl Outbound {
    fn new(datagram_budget: usize, timing: InputTiming, now: Instant) -> Self {
        Self {
            timing,
            packeter: InputPacketer::new(datagram_budget),
            waiting: EventCoalescer::new(),
            held: HeldInput::new(),
            repeat_at: None,
            snapshots: SnapshotSchedule::new(timing, now),
            events: Vec::new(),
            records: Vec::new(),
        }
    }

    fn next_due(&self) -> Option<Instant> {
        [self.repeat_at, self.snapshots.due()]
            .into_iter()
            .flatten()
            .min()
    }

    fn pack_due(
        &mut self,
        counters: &Counters,
        datagrams: &mut Vec<Vec<u8>>,
    ) -> Result<(), ClientError> {
        if !self.waiting.is_empty() {
            self.pack_waiting(counters, datagrams)?;
        } else if self.repeat_at.is_some_and(|due| Instant::now() >= due) {
            self.packeter.repeat(datagrams)?;
            self.repeat_at = None;
        }

        let now = Instant::now();

        if self.snapshots.due().is_some_and(|due| now >= due) {
            self.records.clear();
            self.held.snapshot(&mut self.records);
            self.packeter.pack_state(&self.records, datagrams)?;
            counters.input_snapshots_sent.increment();
            self.snapshots.sent(now);

            if !self.packeter.needs_repeat() {
                self.repeat_at = None;
            }
        }

        Ok(())
    }

    fn pack_waiting(
        &mut self,
        counters: &Counters,
        datagrams: &mut Vec<Vec<u8>>,
    ) -> Result<(), ClientError> {
        self.events.clear();
        self.waiting.drain_into(&mut self.events);

        for event in &self.events {
            self.held.observe(event);
        }

        self.packeter.pack(&self.events, datagrams)?;
        counters
            .input_events_sent
            .add(u64::try_from(self.events.len()).unwrap_or(u64::MAX));

        let changed_at = self.packeter.needs_repeat().then(Instant::now);

        self.repeat_at = changed_at
            .filter(|_| !self.timing.resend_delay.is_zero())
            .map(|at| at + self.timing.resend_delay);

        if let Some(at) = changed_at {
            self.snapshots.state_changed(at);
        }

        Ok(())
    }
}

type Wire = Box<dyn Fn(&[u8]) -> Result<(), ClientError> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LanePhase {
    AwaitingHandshake,
    Open,
    Closed,
}

struct LaneState {
    phase: LanePhase,
    sending: bool,
    outbound: Outbound,
    datagrams: Vec<Vec<u8>>,
    stage_wakes_at: Instant,
    failure: Option<ClientError>,
}

pub(crate) struct InputLane {
    wire: Wire,
    counters: Arc<Counters>,
    state: Mutex<LaneState>,
    stage: Condvar,
}

impl InputLane {
    pub(crate) fn over(
        transport: Arc<Transport>,
        host: SocketAddr,
        timing: InputTiming,
        counters: Arc<Counters>,
    ) -> Arc<Self> {
        let budget = transport.max_datagram_len(&host);

        Self::with_wire(budget, timing, counters, move |datagram| {
            Ok(transport.send_to(datagram, host)?)
        })
    }

    fn with_wire(
        datagram_budget: usize,
        timing: InputTiming,
        counters: Arc<Counters>,
        wire: impl Fn(&[u8]) -> Result<(), ClientError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        let now = Instant::now();

        Arc::new(Self {
            wire: Box::new(wire),
            counters,
            state: Mutex::new(LaneState {
                phase: LanePhase::AwaitingHandshake,
                sending: false,
                outbound: Outbound::new(datagram_budget, timing, now),
                datagrams: Vec::new(),
                stage_wakes_at: now,
                failure: None,
            }),
            stage: Condvar::new(),
        })
    }

    fn send(&self, events: impl IntoIterator<Item = InputEvent>) -> bool {
        let mut state = self.state.lock();

        if !state.admit(events) {
            return false;
        }

        self.transmit(&mut state);

        state.phase != LanePhase::Closed
    }

    #[cfg(any(target_os = "macos", test))]
    fn leave_to_stage(&self, events: impl IntoIterator<Item = InputEvent>) -> bool {
        let admitted = self.state.lock().admit(events);

        self.stage.notify_one();

        admitted
    }

    fn transmit(&self, state: &mut MutexGuard<'_, LaneState>) {
        if state.phase != LanePhase::Open || state.sending {
            return;
        }

        state.sending = true;

        let mut datagrams = std::mem::take(&mut state.datagrams);

        let result = self.send_due(state, &mut datagrams);

        state.sending = false;
        state.datagrams = datagrams;

        if let Err(error) = result {
            state.phase = LanePhase::Closed;
            state.failure = Some(error);
        }

        if state.failure.is_some() || state.is_due_before_the_stage_wakes() {
            self.stage.notify_one();
        }
    }

    fn send_due(
        &self,
        state: &mut MutexGuard<'_, LaneState>,
        datagrams: &mut Vec<Vec<u8>>,
    ) -> Result<(), ClientError> {
        loop {
            state.outbound.pack_due(&self.counters, datagrams)?;

            if datagrams.is_empty() {
                return Ok(());
            }

            MutexGuard::unlocked(state, || {
                datagrams.drain(..).try_for_each(|datagram| {
                    (self.wire)(&datagram)?;
                    self.counters.input_packets_sent.increment();

                    Ok::<(), ClientError>(())
                })
            })?;
        }
    }
}

impl LaneState {
    fn admit(&mut self, events: impl IntoIterator<Item = InputEvent>) -> bool {
        if self.phase == LanePhase::Closed {
            return false;
        }

        for event in events {
            self.outbound.waiting.push(event);
        }

        true
    }

    fn is_due_before_the_stage_wakes(&self) -> bool {
        self.outbound
            .next_due()
            .is_some_and(|due| due < self.stage_wakes_at)
    }
}

pub(crate) struct InputStage {
    pub lane: Arc<InputLane>,
    pub gamepads_done: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
}

impl InputStage {
    pub(crate) fn run(self) -> Result<(), ClientError> {
        let result = self.serve();

        self.stop.store(true, Ordering::Relaxed);

        result
    }

    fn serve(&self) -> Result<(), ClientError> {
        let mut state = self.lane.state.lock();

        state.phase = LanePhase::Open;

        loop {
            let finishing =
                self.stop.load(Ordering::Relaxed) && self.gamepads_done.load(Ordering::Relaxed);

            self.lane.transmit(&mut state);

            if let Some(error) = state.failure.take() {
                return Err(error);
            }

            if finishing && !state.sending {
                state.phase = LanePhase::Closed;
                return Ok(());
            }

            let idle_until = Instant::now() + IDLE_WAKE;

            state.stage_wakes_at = state
                .outbound
                .next_due()
                .filter(|_| !state.sending)
                .map_or(idle_until, |due| due.min(idle_until));

            let wakes_at = state.stage_wakes_at;

            self.lane.stage.wait_until(&mut state, wakes_at);
        }
    }
}

#[derive(Debug)]
struct DoneOnDrop(Arc<AtomicBool>);

impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub(crate) struct GamepadLinks {
    pub pad_feedback: Receiver<PadFeedback>,
    pub input: InputHandle,
    pub done: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
    pub counters: Arc<Counters>,
}

fn count_feedback(
    counters: &Counters,
    feedback: &PadFeedback,
    result: &Result<FeedbackOutcome, InputError>,
) {
    if matches!(feedback, PadFeedback::Rumble(_)) {
        counters.rumble_commands.increment();

        if result.is_err() {
            counters.rumble_failures.increment();
        }

        return;
    }

    match result {
        Ok(FeedbackOutcome::Applied) => counters.feedback_commands.increment(),
        Ok(FeedbackOutcome::Dropped) => counters.feedback_dropped.increment(),
        Err(_) => counters.feedback_failures.increment(),
    }
}

pub(crate) fn run_gamepads(options: PhysicalOptions, links: &GamepadLinks) {
    let _done = DoneOnDrop(Arc::clone(&links.done));
    let mut pads = PhysicalGamepads::new(options);
    let mut events = Vec::new();

    while !links.stop.load(Ordering::Relaxed) {
        while let Ok(feedback) = links.pad_feedback.try_recv() {
            let result = pads.apply(&feedback);

            count_feedback(&links.counters, &feedback, &result);
        }

        if pads.poll(GAMEPAD_POLL, &mut events).is_err() {
            links.counters.gamepad_failures.increment();
            break;
        }

        links.input.send_all(events.drain(..));
    }

    pads.disconnect_all(&mut events);
    links.input.send_all(events.drain(..));
}

#[cfg(test)]
mod tests {
    use std::{
        sync::mpsc::{self, Sender},
        thread::{self, JoinHandle, ThreadId},
    };

    use rusplay_input::{GamepadAxis, GamepadButton, LockState, SensorKind};
    use rusplay_protocol::{InputAdmission, InputSequence, PacketHeader, StreamKind};

    use super::*;
    use crate::Stage;

    const TRIGGER: PadFeedback = PadFeedback::TriggerEffect {
        slot: 0,
        right: true,
        effect: [0; 11],
    };

    fn counts(counters: &Counters) -> [u64; 5] {
        [
            counters.feedback_commands.get(),
            counters.feedback_dropped.get(),
            counters.feedback_failures.get(),
            counters.rumble_commands.get(),
            counters.rumble_failures.get(),
        ]
    }

    #[test]
    fn only_an_applied_feedback_counts_as_a_command() {
        let counters = Counters::default();

        count_feedback(&counters, &TRIGGER, &Ok(FeedbackOutcome::Applied));
        count_feedback(&counters, &TRIGGER, &Ok(FeedbackOutcome::Dropped));
        count_feedback(&counters, &TRIGGER, &Ok(FeedbackOutcome::Dropped));

        assert_eq!(counts(&counters), [1, 2, 0, 0, 0]);
    }

    #[test]
    fn a_failed_feedback_counts_as_a_failure_and_not_as_applied() {
        let counters = Counters::default();
        let failed = Err(InputError::SinkClosed);

        count_feedback(&counters, &TRIGGER, &failed);

        assert_eq!(counts(&counters), [0, 0, 1, 0, 0]);
    }

    #[test]
    fn rumble_keeps_its_own_counters() {
        let counters = Counters::default();
        let rumble = PadFeedback::Rumble(rusplay_input::RumbleCommand::stop(0));
        let failed = Err(InputError::SinkClosed);

        count_feedback(&counters, &rumble, &Ok(FeedbackOutcome::Applied));
        count_feedback(&counters, &rumble, &failed);

        assert_eq!(counts(&counters), [0, 0, 0, 2, 1]);
    }

    const BUDGET: usize = 1200;
    const SMALL_BUDGET: usize = 300;

    fn key(keycode: u32, pressed: bool) -> InputEvent {
        InputEvent::Key { keycode, pressed }
    }

    fn motion(dx: f64) -> InputEvent {
        InputEvent::PointerMotion { dx, dy: 0.0 }
    }

    fn decode(datagram: &[u8]) -> (u32, Vec<InputEvent>, Vec<InputEvent>) {
        let packet = InputPacket::read(datagram).unwrap();
        let events = |records: rusplay_protocol::InputRecords<'_>| {
            records
                .map(|record| InputEvent::decode(record.unwrap()).unwrap())
                .collect()
        };

        (
            packet.sequence,
            events(packet.current_records()),
            events(packet.previous_records()),
        )
    }

    fn received(datagrams: &[Vec<u8>], lose: &[usize]) -> Vec<InputEvent> {
        let mut sequence = InputSequence::new();
        let mut applied = Vec::new();

        for (index, datagram) in datagrams.iter().enumerate() {
            if lose.contains(&index) {
                continue;
            }

            let (number, current, previous) = decode(datagram);
            match sequence.admit(number) {
                InputAdmission::Stale => {}
                InputAdmission::Current => applied.extend(current),

                InputAdmission::PreviousAndCurrent => {
                    applied.extend(previous);
                    applied.extend(current);
                }
            }
        }

        applied
    }

    #[test]
    fn events_become_one_datagram_with_a_running_sequence() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut out = Vec::new();

        packeter
            .pack(&[key(30, true), motion(2.0)], &mut out)
            .unwrap();
        packeter.pack(&[key(30, false)], &mut out).unwrap();

        assert_eq!(out.len(), 2);
        assert_eq!(
            decode(&out[0]),
            (0, vec![key(30, true), motion(2.0)], Vec::new())
        );
        assert_eq!(
            decode(&out[1]),
            (1, vec![key(30, false)], vec![key(30, true), motion(2.0)])
        );
        assert_eq!(
            PacketHeader::parse(&out[0]).unwrap().0.stream,
            StreamKind::Input
        );
    }

    #[test]
    fn a_long_batch_is_split_into_datagrams_within_budget() {
        let mut packeter = InputPacketer::new(SMALL_BUDGET);
        let mut out = Vec::new();
        let events: Vec<_> = (0..60).map(|code| key(code, true)).collect();

        packeter.pack(&events, &mut out).unwrap();

        assert!(out.len() > 1);
        assert!(out.iter().all(|datagram| datagram.len() <= SMALL_BUDGET));
        assert_eq!(received(&out, &[]), events);
    }

    #[test]
    fn a_lost_datagram_is_recovered_from_the_next_one() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut out = Vec::new();

        for code in 1..=4 {
            packeter.pack(&[key(code, true)], &mut out).unwrap();
        }

        let applied = received(&out, &[1]);

        assert_eq!(
            applied,
            (1..=4).map(|code| key(code, true)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_tail_repeat_recovers_the_final_datagram() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut out = Vec::new();

        packeter.pack(&[key(30, true)], &mut out).unwrap();
        packeter.pack(&[key(30, false)], &mut out).unwrap();

        assert!(packeter.needs_repeat());

        packeter.repeat(&mut out).unwrap();

        assert!(!packeter.needs_repeat());
        assert_eq!(received(&out, &[1]), vec![key(30, true), key(30, false)]);
        assert_eq!(received(&out, &[]), vec![key(30, true), key(30, false)]);
    }

    #[test]
    fn motion_alone_never_asks_for_a_repeat() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut out = Vec::new();

        packeter.pack(&[motion(1.0)], &mut out).unwrap();

        assert!(!packeter.needs_repeat());
    }

    #[test]
    fn only_state_changes_ask_for_a_repeat() {
        let axis = InputEvent::Gamepad {
            slot: 0,
            event: GamepadEvent::Axis {
                axis: GamepadAxis::LEFT_X,
                value: 0.5,
            },
        };
        let press = InputEvent::Gamepad {
            slot: 0,
            event: GamepadEvent::Button {
                button: GamepadButton::SOUTH,
                pressed: true,
            },
        };
        let connected = InputEvent::Gamepad {
            slot: 1,
            event: GamepadEvent::Connected,
        };

        let sensor = InputEvent::Gamepad {
            slot: 0,
            event: GamepadEvent::Sensor {
                sensor: SensorKind::Gyro,
                x: 0.0,
                y: 0.0,
                z: 1.0,
            },
        };
        let finger = |event| InputEvent::Gamepad { slot: 0, event };

        assert!(!changes_state(&axis));
        assert!(!changes_state(&sensor));
        assert!(!changes_state(&finger(GamepadEvent::TouchpadMotion {
            finger: 0,
            x: 0.5,
            y: 0.5
        })));
        assert!(changes_state(&finger(GamepadEvent::TouchpadDown {
            finger: 0,
            x: 0.5,
            y: 0.5
        })));
        assert!(changes_state(&finger(GamepadEvent::TouchpadUp {
            finger: 0
        })));
        assert!(changes_state(&press));
        assert!(changes_state(&connected));
        assert!(changes_state(&key(1, false)));
        assert!(changes_state(&InputEvent::Locks(LockState::default())));
        assert!(changes_state(&InputEvent::Touch {
            slot: 0,
            event: TouchEvent::Up
        }));
        assert!(!changes_state(&InputEvent::Touch {
            slot: 0,
            event: TouchEvent::Motion { x: 0.5, y: 0.5 }
        }));
        assert!(!changes_state(&InputEvent::Scroll { dx: 0.0, dy: 1.0 }));
    }

    fn decode_records(datagram: &[u8]) -> (u32, Vec<InputRecord>, Vec<InputRecord>) {
        let packet = InputPacket::read(datagram).unwrap();
        let records = |records: rusplay_protocol::InputRecords<'_>| {
            records
                .map(|record| InputRecord::decode(record.unwrap()).unwrap())
                .collect()
        };

        (
            packet.sequence,
            records(packet.current_records()),
            records(packet.previous_records()),
        )
    }

    fn host_view(datagrams: &[Vec<u8>], lose: &[usize]) -> HeldInput {
        let mut sequence = InputSequence::new();
        let mut host = HeldInput::new();

        for (index, datagram) in datagrams.iter().enumerate() {
            if lose.contains(&index) {
                continue;
            }

            let (number, current, previous) = decode_records(datagram);

            let records: Vec<_> = match sequence.admit(number) {
                InputAdmission::Stale => Vec::new(),
                InputAdmission::Current => current,
                InputAdmission::PreviousAndCurrent => previous.into_iter().chain(current).collect(),
            };

            for record in records {
                let mut events = Vec::new();

                match record {
                    InputRecord::Event(event) => events.push(event),
                    InputRecord::State(state) => host.reconcile(&state, &mut events),
                }

                for event in &events {
                    host.observe(event);
                }
            }
        }

        host
    }

    fn snapshot_of(client: &HeldInput, packeter: &mut InputPacketer, out: &mut Vec<Vec<u8>>) {
        let mut records = Vec::new();

        client.snapshot(&mut records);
        packeter.pack_state(&records, out).unwrap();
    }

    #[test]
    fn a_snapshot_is_one_datagram_of_state_records() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut client = HeldInput::new();

        client.observe(&key(30, true));

        let mut out = Vec::new();

        snapshot_of(&client, &mut packeter, &mut out);

        let (sequence, current, previous) = decode_records(&out[0]);
        let mut expected = Vec::new();

        client.snapshot(&mut expected);

        assert_eq!(out.len(), 1);
        assert_eq!(sequence, 0);
        assert_eq!(
            current,
            expected
                .into_iter()
                .map(InputRecord::State)
                .collect::<Vec<_>>()
        );
        assert_eq!(previous, Vec::new());
        assert!(!packeter.needs_repeat());
    }

    #[test]
    fn a_snapshot_repairs_a_release_lost_with_its_repeat() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut client = HeldInput::new();
        let mut out = Vec::new();

        for events in [vec![key(30, true)], vec![key(30, false)], vec![motion(1.0)]] {
            for event in &events {
                client.observe(event);
            }

            packeter.pack(&events, &mut out).unwrap();
        }

        snapshot_of(&client, &mut packeter, &mut out);

        let without_snapshot = host_view(&out[..3], &[1, 2]);
        let with_snapshot = host_view(&out, &[1, 2]);

        assert!(without_snapshot.keys().contains(30));
        assert!(with_snapshot.is_idle());
        assert_eq!(with_snapshot, client);
    }

    #[test]
    fn a_snapshot_repairs_lock_state_lost_with_its_event() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut client = HeldInput::new();
        let mut out = Vec::new();
        let locks = InputEvent::Locks(LockState {
            caps: true,
            num: false,
        });

        client.observe(&locks);
        packeter.pack(&[locks], &mut out).unwrap();
        packeter.pack(&[motion(1.0)], &mut out).unwrap();
        packeter.pack(&[motion(2.0)], &mut out).unwrap();
        snapshot_of(&client, &mut packeter, &mut out);

        let without_snapshot = host_view(&out[..3], &[0, 1]);
        let with_snapshot = host_view(&out, &[0, 1]);

        assert_eq!(without_snapshot.locks(), None);
        assert_eq!(with_snapshot.locks(), client.locks());
    }

    #[test]
    fn a_lost_snapshot_leaves_the_host_as_it_was() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut client = HeldInput::new();
        let mut out = Vec::new();

        client.observe(&key(30, true));
        packeter.pack(&[key(30, true)], &mut out).unwrap();
        snapshot_of(&client, &mut packeter, &mut out);

        let host = host_view(&out, &[1]);

        assert!(host.keys().contains(30));
    }

    #[test]
    fn many_pads_split_a_snapshot_across_datagrams_within_budget() {
        let mut packeter = InputPacketer::new(SMALL_BUDGET);
        let mut client = HeldInput::new();

        for slot in 0..8 {
            client.observe(&InputEvent::Gamepad {
                slot,
                event: GamepadEvent::Connected,
            });
            client.observe(&InputEvent::Gamepad {
                slot,
                event: GamepadEvent::Axis {
                    axis: GamepadAxis::LEFT_X,
                    value: 0.5,
                },
            });
        }

        let mut out = Vec::new();

        snapshot_of(&client, &mut packeter, &mut out);

        assert!(out.len() > 1);
        assert!(out.iter().all(|datagram| datagram.len() <= SMALL_BUDGET));
        assert_eq!(host_view(&out, &[]), client);
    }

    fn timing(resend_delay_ms: u64, snapshot_interval_ms: u64) -> InputTiming {
        InputTiming {
            resend_delay: Duration::from_millis(resend_delay_ms),
            snapshot_interval: Duration::from_millis(snapshot_interval_ms),
        }
    }

    fn snapshot_delays(schedule: &mut SnapshotSchedule, from: Instant, count: usize) -> Vec<u64> {
        let mut last = from;

        (0..count)
            .map(|_| {
                let due = schedule.due().unwrap();
                let delay = due.duration_since(last);

                schedule.sent(due);
                last = due;

                u64::try_from(delay.as_millis()).unwrap()
            })
            .collect()
    }

    #[test]
    fn snapshots_without_state_changes_keep_the_interval() {
        let start = Instant::now();
        let mut schedule = SnapshotSchedule::new(timing(2, 1000), start);

        assert_eq!(snapshot_delays(&mut schedule, start, 3), [1000, 1000, 1000]);
    }

    #[test]
    fn a_state_change_is_followed_by_snapshots_that_back_off_to_the_interval() {
        let start = Instant::now();
        let mut schedule = SnapshotSchedule::new(timing(2, 1000), start);

        schedule.state_changed(start);

        assert_eq!(
            snapshot_delays(&mut schedule, start, 6),
            [8, 32, 128, 512, 1000, 1000]
        );
    }

    #[test]
    fn a_later_state_change_restarts_the_back_off_and_never_postpones_a_snapshot() {
        let start = Instant::now();
        let mut schedule = SnapshotSchedule::new(timing(2, 1000), start);
        let second_change = start + Duration::from_millis(5);

        schedule.state_changed(start);
        schedule.state_changed(second_change);

        assert_eq!(snapshot_delays(&mut schedule, start, 3), [8, 32, 128]);

        let third_change = start + Duration::from_millis(200);

        schedule.state_changed(third_change);

        assert_eq!(
            schedule.due(),
            Some(third_change + Duration::from_millis(8))
        );
    }

    #[test]
    fn snapshots_stay_off_at_a_zero_interval_and_plain_without_a_resend_delay() {
        let start = Instant::now();
        let mut off = SnapshotSchedule::new(timing(2, 0), start);
        let mut plain = SnapshotSchedule::new(timing(0, 1000), start);

        off.state_changed(start);
        plain.state_changed(start);

        assert_eq!(off.due(), None);
        assert_eq!(snapshot_delays(&mut plain, start, 2), [1000, 1000]);
    }

    #[test]
    fn nothing_to_pack_sends_nothing() {
        let mut packeter = InputPacketer::new(BUDGET);
        let mut out = Vec::new();

        packeter.pack(&[], &mut out).unwrap();

        assert_eq!(out, Vec::<Vec<u8>>::new());
    }

    const WAIT: Duration = Duration::from_secs(5);
    const LONG_AFTER: u64 = 3_600_000;

    struct Sent {
        datagram: Vec<u8>,
        thread: ThreadId,
    }

    struct LaneRig {
        input: InputHandle,
        sent: Receiver<Sent>,
        counters: Arc<Counters>,
        stop: Arc<AtomicBool>,
        gamepads_done: Arc<AtomicBool>,
    }

    impl LaneRig {
        fn new(timing: InputTiming) -> Self {
            Self::with_wire(timing, || Ok(()))
        }

        fn with_wire(
            timing: InputTiming,
            before_send: impl Fn() -> Result<(), ClientError> + Send + Sync + 'static,
        ) -> Self {
            let counters = Arc::new(Counters::default());
            let (sender, sent) = mpsc::channel();

            let lane =
                InputLane::with_wire(BUDGET, timing, Arc::clone(&counters), move |datagram| {
                    sender
                        .send(Sent {
                            datagram: datagram.to_vec(),
                            thread: thread::current().id(),
                        })
                        .unwrap();
                    before_send()
                });

            Self {
                input: InputHandle::new(lane),
                sent,
                counters,
                stop: Arc::new(AtomicBool::new(false)),
                gamepads_done: Arc::new(AtomicBool::new(true)),
            }
        }

        fn start(&self) -> JoinHandle<Result<(), ClientError>> {
            let stage = InputStage {
                lane: self.input.lane(),
                gamepads_done: Arc::clone(&self.gamepads_done),
                stop: Arc::clone(&self.stop),
            };

            thread::spawn(move || stage.run())
        }

        fn start_open(&self) -> JoinHandle<Result<(), ClientError>> {
            let stage = self.start();
            let deadline = Instant::now() + WAIT;

            while self.input.lane.state.lock().phase != LanePhase::Open {
                assert!(Instant::now() < deadline);

                thread::sleep(Duration::from_millis(1));
            }

            stage
        }

        fn next(&self) -> (Sent, Vec<InputEvent>) {
            let sent = self.sent.recv_timeout(WAIT).unwrap();
            let (_, events, _) = decode(&sent.datagram);

            (sent, events)
        }

        fn finish(&self, stage: JoinHandle<Result<(), ClientError>>) -> Result<(), ClientError> {
            self.stop.store(true, Ordering::Relaxed);
            stage.join().unwrap()
        }
    }

    #[test]
    fn an_event_is_sent_by_the_thread_that_captured_it() {
        let rig = LaneRig::new(timing(0, 0));
        let stage = rig.start_open();

        rig.input.send(motion(1.0));

        let (sent, events) = rig.next();

        assert_eq!(sent.thread, thread::current().id());
        assert_eq!(events, vec![motion(1.0)]);

        rig.finish(stage).unwrap();

        assert_eq!(rig.counters.input_packets_sent.get(), 1);
        assert_eq!(rig.counters.input_events_sent.get(), 1);
    }

    #[test]
    fn events_left_to_the_stage_are_sent_by_it() {
        let rig = LaneRig::new(timing(0, 0));
        let stage = rig.start_open();

        assert!(rig.input.leave_to_stage([motion(1.0), motion(2.0)]));

        let (sent, events) = rig.next();

        assert_eq!(sent.thread, stage.thread().id());
        assert_eq!(events, vec![motion(3.0)]);

        rig.finish(stage).unwrap();
    }

    #[test]
    fn events_from_before_the_handshake_go_out_once_the_stage_starts() {
        let rig = LaneRig::new(timing(0, 0));

        assert!(rig.input.send(key(30, true)));
        assert!(rig.input.send(key(30, false)));
        assert!(rig.sent.try_recv().is_err());

        let stage = rig.start();
        let (_, events) = rig.next();

        assert_eq!(events, vec![key(30, true), key(30, false)]);

        rig.finish(stage).unwrap();
    }

    #[test]
    fn a_batch_captured_together_is_one_datagram_with_its_motion_summed() {
        let rig = LaneRig::new(timing(0, 0));
        let stage = rig.start_open();

        rig.input
            .send_all([motion(1.0), motion(2.0), key(30, true), motion(4.0)]);

        let (_, events) = rig.next();

        assert_eq!(events, vec![motion(3.0), key(30, true), motion(4.0)]);

        rig.finish(stage).unwrap();

        assert_eq!(rig.counters.input_packets_sent.get(), 1);
    }

    fn gated_wire(timing: InputTiming) -> (LaneRig, Sender<()>) {
        let (open, gate) = mpsc::channel();
        let gate = Mutex::new(gate);

        let rig = LaneRig::with_wire(timing, move || {
            gate.lock().recv_timeout(WAIT).ok();
            Ok(())
        });

        (rig, open)
    }

    #[test]
    fn motion_captured_while_a_send_blocks_waits_for_nobody_and_leaves_as_one_event() {
        let (rig, open) = gated_wire(timing(0, 0));
        let stage = rig.start_open();
        let input = rig.input.clone();

        let blocked = thread::spawn(move || input.send(key(30, true)));
        let (first, pressed) = rig.next();

        for _ in 0..5 {
            assert!(rig.input.send(motion(1.0)));
        }

        assert!(!blocked.is_finished());
        assert!(rig.sent.try_recv().is_err());

        open.send(()).unwrap();
        open.send(()).unwrap();

        let (second, piled_up) = rig.next();

        assert!(blocked.join().unwrap());
        assert_eq!(pressed, vec![key(30, true)]);
        assert_eq!(piled_up, vec![motion(5.0)]);
        assert_eq!(second.thread, first.thread);

        rig.finish(stage).unwrap();
    }

    #[test]
    fn a_repeat_that_falls_due_while_a_send_blocks_still_goes_out() {
        let (rig, open) = gated_wire(timing(2, 0));
        let stage = rig.start_open();
        let input = rig.input.clone();

        let blocked = thread::spawn(move || input.send(key(30, true)));

        rig.next();
        thread::sleep(IDLE_WAKE);

        assert!(rig.sent.try_recv().is_err());

        open.send(()).unwrap();
        open.send(()).unwrap();

        let repeat = rig.sent.recv_timeout(WAIT).unwrap();

        assert!(blocked.join().unwrap());
        assert_eq!(
            decode(&repeat.datagram),
            (1, Vec::new(), vec![key(30, true)])
        );

        rig.finish(stage).unwrap();
    }

    #[test]
    fn the_stage_repeats_a_state_change_and_follows_it_with_a_snapshot() {
        let rig = LaneRig::new(timing(2, LONG_AFTER));
        let stage = rig.start_open();

        rig.input.send(key(30, true));

        let (pressed, _) = rig.next();
        let repeat = rig.sent.recv_timeout(WAIT).unwrap();
        let snapshot = rig.sent.recv_timeout(WAIT).unwrap();

        rig.finish(stage).unwrap();

        assert_eq!(
            decode(&pressed.datagram),
            (0, vec![key(30, true)], Vec::new())
        );
        assert_eq!(
            decode(&repeat.datagram),
            (1, Vec::new(), vec![key(30, true)])
        );
        assert!(host_view(&[snapshot.datagram], &[]).keys().contains(30));
        assert!(rig.counters.input_snapshots_sent.get() >= 1);
    }

    #[test]
    fn the_stage_waits_for_the_gamepads_before_it_closes_the_lane() {
        let rig = LaneRig::new(timing(0, 0));

        rig.gamepads_done.store(false, Ordering::Relaxed);

        let stage = rig.start_open();

        rig.stop.store(true, Ordering::Relaxed);
        thread::sleep(IDLE_WAKE * 3);

        assert!(!stage.is_finished());
        assert!(rig.input.send(key(30, false)));

        rig.gamepads_done.store(true, Ordering::Relaxed);
        stage.join().unwrap().unwrap();

        assert_eq!(rig.next().1, vec![key(30, false)]);
        assert!(!rig.input.send(key(31, true)));
        assert!(rig.sent.try_recv().is_err());
    }

    #[test]
    fn a_failed_send_ends_the_stage_with_its_error() {
        let rig = LaneRig::with_wire(timing(0, 0), || {
            Err(ClientError::StageNotReady {
                stage: Stage::Input,
            })
        });
        let stage = rig.start_open();

        let accepted = rig.input.send(motion(1.0));
        let result = stage.join().unwrap();

        assert!(!accepted);
        assert!(matches!(
            result,
            Err(ClientError::StageNotReady {
                stage: Stage::Input
            })
        ));
        assert!(rig.stop.load(Ordering::Relaxed));
        assert!(!rig.input.send(motion(1.0)));
    }
}
