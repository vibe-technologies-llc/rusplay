use std::{
    net::SocketAddr,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use rusplay_config::{Config, NetworkConfig};
use rusplay_net::{
    ControlChannel, ControlConfig, ControlEvent, NetError, PeerSecret, RecvBatch, Transport,
    TransportOptions, proves_peer_liveness,
};
use rusplay_protocol::{ControlMessage, PacketHeader, ProbePacket, StreamKind};

use crate::{
    ClientError, Credentials,
    session::{authenticate, bind_address, report_dscp_refusals},
};

const GOODPUT_PERCENT: u64 = 90;
const PERCENT: u64 = 100;
const PERMILLE_PER_PERCENT: u32 = 10;
const PERMILLE: u64 = 1_000;
const BISECT_STEPS: u8 = 3;
const MIN_BISECT_GAP_KBPS: u32 = 1_000;
const MIN_SUGGESTED_KBPS: u32 = 1_000;
const BITS_PER_BYTE: u64 = 8;
const RECV_BATCH_DATAGRAMS: usize = 64;
const IDLE_WAKE: Duration = Duration::from_millis(20);
const SETTLE: Duration = Duration::from_millis(30);
const GOODBYE_LINGER_RETRANSMITS: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkTestPhase {
    Ramp,
    Bisect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkTestOutcome {
    Ceiling,
    Measured,
    BelowStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeSample {
    pub kbps: u32,
    pub sent: u32,
    pub received: u32,
    pub goodput_kbps: u32,
}

impl ProbeSample {
    pub fn loss_permille(&self) -> u32 {
        if self.sent == 0 {
            return u32::try_from(PERMILLE).unwrap_or(u32::MAX);
        }

        let lost = u64::from(self.sent - self.received.min(self.sent));

        u32::try_from(lost * PERMILLE / u64::from(self.sent)).unwrap_or(u32::MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTestStepResult {
    pub step: u16,
    pub phase: LinkTestPhase,
    pub sample: ProbeSample,
    pub clean: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTestVerdict {
    pub clean_kbps: u32,
    pub suggested_kbps: u32,
    pub outcome: LinkTestOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTestPlan {
    max_kbps: u32,
    loss_percent: u8,
    headroom_percent: u8,
    max_steps: u16,
    phase: LinkTestPhase,
    next: Option<u32>,
    clean: Option<u32>,
    failing: Option<u32>,
    best_goodput: u32,
    bisections_left: u8,
    steps: u16,
}

impl LinkTestPlan {
    pub fn new(network: &NetworkConfig) -> Self {
        let (start, max) = network.link_test_kbps_range();

        let start = start.clamp(1, max.max(1));

        Self {
            max_kbps: max.max(start),
            loss_percent: network.link_test_loss_percent,
            headroom_percent: network.link_test_headroom_percent,
            max_steps: ramp_steps(start, max) + u16::from(BISECT_STEPS),
            phase: LinkTestPhase::Ramp,
            next: Some(start),
            clean: None,
            failing: None,
            best_goodput: 0,
            bisections_left: BISECT_STEPS,
            steps: 0,
        }
    }

    pub const fn next_kbps(&self) -> Option<u32> {
        self.next
    }

    pub const fn phase(&self) -> LinkTestPhase {
        self.phase
    }

    pub const fn steps_done(&self) -> u16 {
        self.steps
    }

    pub const fn max_steps(&self) -> u16 {
        self.max_steps
    }

    pub const fn clean_kbps(&self) -> Option<u32> {
        self.clean
    }

    pub fn is_clean(&self, sample: &ProbeSample) -> bool {
        let loss_ok = sample.loss_permille() <= u32::from(self.loss_percent) * PERMILLE_PER_PERCENT;
        let goodput_ok =
            u64::from(sample.goodput_kbps) * PERCENT >= u64::from(sample.kbps) * GOODPUT_PERCENT;

        loss_ok && goodput_ok
    }

    pub fn record(&mut self, sample: ProbeSample) -> bool {
        let clean = self.is_clean(&sample);
        let kbps = sample.kbps;

        self.steps = self.steps.saturating_add(1);
        self.best_goodput = self.best_goodput.max(sample.goodput_kbps);

        if clean {
            self.clean = Some(self.clean.map_or(kbps, |known| known.max(kbps)));
        } else {
            self.failing = Some(self.failing.map_or(kbps, |known| known.min(kbps)));
        }

        self.next = match self.phase {
            LinkTestPhase::Ramp if clean && kbps >= self.max_kbps => None,
            LinkTestPhase::Ramp if clean => Some(kbps.saturating_mul(2).min(self.max_kbps)),
            LinkTestPhase::Ramp if self.clean.is_none() => None,

            LinkTestPhase::Ramp => {
                self.phase = LinkTestPhase::Bisect;
                self.midpoint()
            }

            LinkTestPhase::Bisect => {
                self.bisections_left = self.bisections_left.saturating_sub(1);
                self.midpoint()
            }
        };

        clean
    }

    fn midpoint(&self) -> Option<u32> {
        if self.bisections_left == 0 {
            return None;
        }

        let (clean, failing) = self.clean.zip(self.failing)?;

        let gap = failing.checked_sub(clean)?;

        (gap > MIN_BISECT_GAP_KBPS).then_some(clean + gap / 2)
    }

    pub fn verdict(&self) -> Option<LinkTestVerdict> {
        if self.next.is_some() || self.steps == 0 {
            return None;
        }

        let (clean_kbps, outcome) = match (self.clean, self.failing) {
            (Some(clean), None) => (clean, LinkTestOutcome::Ceiling),
            (Some(clean), Some(_)) => (clean, LinkTestOutcome::Measured),
            (None, _) => (self.best_goodput, LinkTestOutcome::BelowStart),
        };

        Some(LinkTestVerdict {
            clean_kbps,
            suggested_kbps: suggested_kbps(clean_kbps, self.headroom_percent),
            outcome,
        })
    }
}

fn ramp_steps(start: u32, max: u32) -> u16 {
    let mut kbps = start;
    let mut steps = 1;

    while kbps < max {
        kbps = kbps.saturating_mul(2).min(max);
        steps += 1;
    }

    steps
}

fn suggested_kbps(clean_kbps: u32, headroom_percent: u8) -> u32 {
    let kept = PERCENT.saturating_sub(u64::from(headroom_percent));
    let suggested = u64::from(clean_kbps) * kept / PERCENT;

    u32::try_from(suggested)
        .unwrap_or(u32::MAX)
        .max(MIN_SUGGESTED_KBPS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTestProgress {
    pub step: u16,
    pub max_steps: u16,
    pub kbps: u32,
    pub phase: LinkTestPhase,
    pub clean_kbps: Option<u32>,
    pub last: Option<LinkTestStepResult>,
}

#[derive(Clone, Debug)]
pub struct LinkTestResult {
    pub clean_kbps: u32,
    pub suggested_kbps: u32,
    pub outcome: LinkTestOutcome,
    pub rtt: Option<Duration>,
    pub steps: Vec<LinkTestStepResult>,
    pub stray_probes: u64,
    pub paired: Option<PeerSecret>,
}

#[derive(Clone, Debug)]
pub struct LinkTest {
    config: Config,
}

impl LinkTest {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn run(
        &self,
        host: SocketAddr,
        credentials: &Credentials,
        mut progress: impl FnMut(LinkTestProgress),
        cancel: &AtomicBool,
    ) -> Result<LinkTestResult, ClientError> {
        let network = &self.config.network;
        let transport = Transport::bind(
            SocketAddr::new(bind_address(network.bind_address, host), 0),
            TransportOptions::from(network),
        )?;

        report_dscp_refusals(&transport);

        let paired = authenticate(&transport, host, credentials, &self.config)?;

        let mut prober = Prober::new(transport, host, network);
        let mut plan = LinkTestPlan::new(network);
        let duration = Duration::from_millis(u64::from(network.link_test_step_ms));

        let measured = prober.measure(&mut plan, duration, &mut progress, cancel);

        prober.say_goodbye();

        let steps = measured?;
        let verdict = plan.verdict().ok_or(ClientError::LinkTestCancelled)?;

        Ok(LinkTestResult {
            clean_kbps: verdict.clean_kbps,
            suggested_kbps: verdict.suggested_kbps,
            outcome: verdict.outcome,
            rtt: prober.control.rtt(),
            steps,
            stray_probes: prober.stray,
            paired,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StepTally {
    received: u32,
    bytes: u64,
    sent: Option<u32>,
}

impl StepTally {
    fn sample(&self, kbps: u32, duration: Duration) -> ProbeSample {
        let millis = u64::try_from(duration.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        let goodput = self.bytes * BITS_PER_BYTE / millis;

        ProbeSample {
            kbps,
            sent: self.sent.unwrap_or(0),
            received: self.received,
            goodput_kbps: u32::try_from(goodput).unwrap_or(u32::MAX),
        }
    }
}

struct Prober {
    transport: Transport,
    host: SocketAddr,
    control: ControlChannel,
    batch: RecvBatch,
    events: Vec<ControlEvent>,
    peer_timeout: Duration,
    goodbye_linger: Duration,
    last_heard: Instant,
    stray: u64,
}

impl Prober {
    fn new(transport: Transport, host: SocketAddr, network: &NetworkConfig) -> Self {
        let batch = RecvBatch::new(RECV_BATCH_DATAGRAMS, usize::from(transport.mtu()));

        Self {
            transport,
            host,
            control: ControlChannel::new(ControlConfig::from(network)),
            batch,
            events: Vec::new(),
            peer_timeout: Duration::from_millis(u64::from(network.peer_timeout_ms)),
            goodbye_linger: Duration::from_millis(u64::from(network.control_retransmit_ms))
                * GOODBYE_LINGER_RETRANSMITS,
            last_heard: Instant::now(),
            stray: 0,
        }
    }

    fn measure(
        &mut self,
        plan: &mut LinkTestPlan,
        duration: Duration,
        progress: &mut impl FnMut(LinkTestProgress),
        cancel: &AtomicBool,
    ) -> Result<Vec<LinkTestStepResult>, ClientError> {
        let mut steps: Vec<LinkTestStepResult> = Vec::new();

        while let Some(kbps) = plan.next_kbps() {
            let step = plan.steps_done();
            let phase = plan.phase();

            progress(LinkTestProgress {
                step: step + 1,
                max_steps: plan.max_steps(),
                kbps,
                phase,
                clean_kbps: plan.clean_kbps(),
                last: steps.last().copied(),
            });

            let sample = self.run_step(step, kbps, duration, cancel)?;

            if sample.sent == 0 {
                return Err(ClientError::LinkTestNothingSent { step });
            }

            if steps.is_empty() && sample.received == 0 {
                return Err(ClientError::LinkTestNoProbes { sent: sample.sent });
            }

            let clean = plan.record(sample);

            steps.push(LinkTestStepResult {
                step,
                phase,
                sample,
                clean,
            });
        }

        Ok(steps)
    }

    fn run_step(
        &mut self,
        step: u16,
        kbps: u32,
        duration: Duration,
        cancel: &AtomicBool,
    ) -> Result<ProbeSample, ClientError> {
        let duration_ms = u16::try_from(duration.as_millis()).unwrap_or(u16::MAX);
        let started = Instant::now();
        let answer_deadline = started + duration + self.peer_timeout;
        let mut tally = StepTally::default();
        let mut settled_at: Option<Instant> = None;

        self.control.send(
            ControlMessage::LinkTestStep {
                step,
                kbps,
                duration_ms,
            },
            started,
        )?;
        self.control.flush(&self.transport, self.host)?;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ClientError::LinkTestCancelled);
            }

            let now = Instant::now();

            if settled_at.is_some_and(|settled| now >= settled) {
                return Ok(tally.sample(kbps, duration));
            }

            if settled_at.is_none() && now >= answer_deadline {
                return Err(ClientError::LinkTestUnanswered { step });
            }

            if now.saturating_duration_since(self.last_heard) >= self.peer_timeout {
                return Err(ClientError::HostSilent(self.peer_timeout));
            }

            let wake = [
                self.control.next_deadline(),
                settled_at,
                Some(answer_deadline),
                Some(self.last_heard + self.peer_timeout),
            ]
            .into_iter()
            .flatten()
            .fold(now + IDLE_WAKE, Instant::min);

            self.transport
                .recv_batch_timeout(&mut self.batch, wake.saturating_duration_since(now))?;

            let now = Instant::now();

            for (datagram, from) in self.batch.iter() {
                if from != self.host {
                    continue;
                }

                if proves_peer_liveness(datagram) {
                    self.last_heard = now;
                }

                let Ok(header) = PacketHeader::read(datagram) else {
                    continue;
                };

                match header.stream {
                    StreamKind::Control => {
                        self.control
                            .handle_datagram(datagram, now, &mut self.events)
                            .ok();
                    }

                    StreamKind::Probe => match ProbePacket::from_header(&header) {
                        Ok(probe) if probe.step == step => {
                            tally.received = tally.received.saturating_add(1);
                            tally.bytes += datagram.len() as u64;
                        }

                        _ => self.stray += 1,
                    },
                    _ => {}
                }
            }

            self.control.poll(now, &mut self.events);

            for event in self.events.drain(..) {
                match event {
                    ControlEvent::Received(ControlMessage::LinkTestSent {
                        step: reported,
                        datagrams,
                    }) if reported == step => {
                        tally.sent = Some(datagrams);
                        settled_at.get_or_insert(now + SETTLE);
                    }

                    ControlEvent::Received(ControlMessage::Goodbye) => {
                        return Err(ClientError::LinkTestEndedByHost);
                    }

                    ControlEvent::Undeliverable {
                        message: ControlMessage::LinkTestStep { step: lost, .. },
                        ..
                    } if lost == step => {
                        return Err(ClientError::LinkTestUnanswered { step });
                    }

                    _ => {}
                }
            }

            self.control.flush(&self.transport, self.host)?;
        }
    }

    fn say_goodbye(&mut self) {
        let deadline = Instant::now() + self.goodbye_linger;
        let mut goodbye = None;

        loop {
            let now = Instant::now();

            if goodbye.is_none() {
                goodbye = self.control.send(ControlMessage::Goodbye, now).ok();
            }

            if self.control.flush(&self.transport, self.host).is_err() {
                return;
            }

            let acknowledged =
                goodbye.is_some_and(|id| self.events.contains(&ControlEvent::Acked { id }));

            if now >= deadline || acknowledged {
                return;
            }

            let wait = self
                .control
                .next_deadline()
                .unwrap_or(deadline)
                .min(deadline)
                .saturating_duration_since(now);

            if self.receive_control(wait).is_err() {
                return;
            }

            self.control.poll(Instant::now(), &mut self.events);
        }
    }

    fn receive_control(&mut self, wait: Duration) -> Result<(), NetError> {
        self.transport.recv_batch_timeout(&mut self.batch, wait)?;

        for (datagram, from) in self.batch.iter() {
            if from == self.host
                && PacketHeader::read(datagram)
                    .is_ok_and(|header| header.stream == StreamKind::Control)
            {
                self.control
                    .handle_datagram(datagram, Instant::now(), &mut self.events)
                    .ok();
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(start_mbps: u32, max_mbps: u32) -> NetworkConfig {
        NetworkConfig {
            link_test_start_mbps: start_mbps,
            link_test_max_mbps: max_mbps,
            link_test_loss_percent: 1,
            link_test_headroom_percent: 20,
            ..NetworkConfig::default()
        }
    }

    fn delivered(kbps: u32, capacity_kbps: u32) -> ProbeSample {
        let sent = 1_000;
        let carried = kbps.min(capacity_kbps);

        let received =
            u32::try_from(u64::from(sent) * u64::from(carried) / u64::from(kbps)).unwrap();

        ProbeSample {
            kbps,
            sent,
            received,
            goodput_kbps: carried,
        }
    }

    fn run_against(plan: &mut LinkTestPlan, capacity_kbps: u32) -> Vec<u32> {
        let mut asked = Vec::new();

        while let Some(kbps) = plan.next_kbps() {
            asked.push(kbps);
            plan.record(delivered(kbps, capacity_kbps));
        }

        asked
    }

    #[test]
    fn the_ramp_doubles_until_a_step_fails_then_bisects_three_times() {
        let mut plan = LinkTestPlan::new(&network(20, 2_500));

        let asked = run_against(&mut plan, 700_000);

        assert_eq!(
            asked,
            [
                20_000, 40_000, 80_000, 160_000, 320_000, 640_000, 1_280_000, 960_000, 800_000,
                720_000
            ]
        );
        assert_eq!(plan.phase(), LinkTestPhase::Bisect);
        assert_eq!(
            plan.verdict(),
            Some(LinkTestVerdict {
                clean_kbps: 640_000,
                suggested_kbps: 512_000,
                outcome: LinkTestOutcome::Measured,
            })
        );
    }

    #[test]
    fn a_link_above_the_maximum_stops_at_the_maximum() {
        let mut plan = LinkTestPlan::new(&network(20, 100));

        let asked = run_against(&mut plan, u32::MAX);

        assert_eq!(asked, [20_000, 40_000, 80_000, 100_000]);
        assert_eq!(plan.max_steps(), 4 + u16::from(BISECT_STEPS));
        assert_eq!(
            plan.verdict(),
            Some(LinkTestVerdict {
                clean_kbps: 100_000,
                suggested_kbps: 80_000,
                outcome: LinkTestOutcome::Ceiling,
            })
        );
    }

    #[test]
    fn a_failing_first_step_reports_the_goodput_it_measured() {
        let mut plan = LinkTestPlan::new(&network(20, 2_500));

        let asked = run_against(&mut plan, 9_000);

        assert_eq!(asked, [20_000]);
        assert_eq!(
            plan.verdict(),
            Some(LinkTestVerdict {
                clean_kbps: 9_000,
                suggested_kbps: 7_200,
                outcome: LinkTestOutcome::BelowStart,
            })
        );
    }

    #[test]
    fn a_first_step_that_lost_everything_still_suggests_the_minimum() {
        let mut plan = LinkTestPlan::new(&network(20, 2_500));

        plan.record(ProbeSample {
            kbps: 20_000,
            sent: 1_000,
            received: 0,
            goodput_kbps: 0,
        });

        assert_eq!(plan.next_kbps(), None);
        assert_eq!(
            plan.verdict(),
            Some(LinkTestVerdict {
                clean_kbps: 0,
                suggested_kbps: MIN_SUGGESTED_KBPS,
                outcome: LinkTestOutcome::BelowStart,
            })
        );
    }

    #[test]
    fn loss_above_the_threshold_fails_a_step_that_delivered_its_rate() {
        let plan = LinkTestPlan::new(&network(20, 2_500));
        let lossy = ProbeSample {
            kbps: 20_000,
            sent: 1_000,
            received: 989,
            goodput_kbps: 19_800,
        };
        let tolerable = ProbeSample {
            received: 990,
            ..lossy
        };
        let slow = ProbeSample {
            received: 1_000,
            goodput_kbps: 17_999,
            ..lossy
        };

        assert!(!plan.is_clean(&lossy));
        assert!(plan.is_clean(&tolerable));
        assert!(!plan.is_clean(&slow));
        assert_eq!(lossy.loss_permille(), 11);
    }

    #[test]
    fn more_received_than_sent_is_no_loss_and_nothing_sent_is_all_loss() {
        let duplicated = ProbeSample {
            kbps: 1,
            sent: 10,
            received: 12,
            goodput_kbps: 1,
        };
        let silent = ProbeSample {
            sent: 0,
            received: 0,
            ..duplicated
        };

        assert_eq!(duplicated.loss_permille(), 0);
        assert_eq!(silent.loss_permille(), 1_000);
    }

    #[test]
    fn bisection_stops_once_the_bracket_is_narrower_than_a_megabit() {
        let mut plan = LinkTestPlan::new(&network(1, 2));

        let asked = run_against(&mut plan, 1_500);

        assert_eq!(asked, [1_000, 2_000]);
        assert_eq!(plan.verdict().unwrap().clean_kbps, 1_000);
    }

    #[test]
    fn the_suggestion_keeps_the_headroom_and_never_drops_below_a_megabit() {
        assert_eq!(suggested_kbps(640_000, 20), 512_000);
        assert_eq!(suggested_kbps(640_000, 0), 640_000);
        assert_eq!(suggested_kbps(1_100, 50), MIN_SUGGESTED_KBPS);
        assert_eq!(suggested_kbps(u32::MAX, 0), u32::MAX);
    }

    #[test]
    fn no_verdict_before_the_plan_is_done() {
        let mut plan = LinkTestPlan::new(&network(20, 2_500));

        assert_eq!(plan.verdict(), None);

        plan.record(delivered(20_000, u32::MAX));

        assert_eq!(plan.verdict(), None);
        assert_eq!(plan.clean_kbps(), Some(20_000));
        assert_eq!(plan.steps_done(), 1);
    }

    #[test]
    fn a_tally_turns_its_bytes_into_goodput_over_the_step() {
        let tally = StepTally {
            received: 689,
            bytes: 689 * 1_452,
            sent: Some(689),
        };

        let sample = tally.sample(40_000, Duration::from_millis(200));

        assert_eq!(sample.goodput_kbps, 40_017);
        assert_eq!(sample.sent, 689);
        assert_eq!(sample.loss_permille(), 0);
    }
}
