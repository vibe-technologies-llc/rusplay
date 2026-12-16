use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rusplay_net::{DatagramArena, Pacer, Transport};
use rusplay_priority::{ThreadRole, ThreadTuning};
use rusplay_protocol::{PacketHeader, ProbePacket};

use crate::{HostError, Stage, datagrams::SEND_RETRY_WAIT, shared::Shared};

const IDLE_WAKE: Duration = Duration::from_millis(20);
const MIN_BURST_GAP: Duration = Duration::from_micros(250);
const QUEUED_STEPS: usize = 4;
const MICROS_PER_KBIT_BYTE: u128 = 8_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProbeStep {
    pub step: u16,
    pub kbps: u32,
    pub duration: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProbeReport {
    pub step: u16,
    pub datagrams: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProbePlan {
    pub datagrams: u32,
    pub datagrams_per_burst: u32,
    datagram_len: usize,
    pacer: Pacer,
}

impl ProbePlan {
    pub(crate) fn new(kbps: u32, duration: Duration, datagram_len: usize) -> Self {
        let datagram_len = datagram_len.max(1);
        let bytes = u128::from(kbps) * duration.as_micros() / MICROS_PER_KBIT_BYTE;

        let datagrams = u32::try_from(bytes.div_ceil(datagram_len as u128)).unwrap_or(u32::MAX);
        let bursts = u32::try_from(duration.as_nanos() / MIN_BURST_GAP.as_nanos())
            .unwrap_or(u32::MAX)
            .clamp(1, datagrams.max(1));

        Self {
            datagrams,
            datagrams_per_burst: datagrams.div_ceil(bursts).max(1),
            datagram_len,
            pacer: Pacer::from_kbps(kbps),
        }
    }

    pub(crate) fn due(&self, sent: u32) -> Duration {
        self.pacer
            .interval_for(usize::try_from(sent).unwrap_or(usize::MAX) * self.datagram_len)
    }

    pub(crate) fn bursts(&self) -> impl Iterator<Item = (u32, u32)> + use<> {
        let total = self.datagrams;
        let per_burst = self.datagrams_per_burst;

        (0..total)
            .step_by(usize::try_from(per_burst).unwrap_or(usize::MAX))
            .map(move |first| (first, per_burst.min(total - first)))
    }
}

pub(crate) struct ProbeLinks {
    pub shared: Arc<Shared>,
    pub transport: Arc<Transport>,
    pub tuning: ThreadTuning,
}

pub(crate) struct ProbeSender {
    steps: Option<SyncSender<ProbeStep>>,
    reports: Receiver<Result<ProbeReport, HostError>>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ProbeSender {
    pub(crate) fn spawn(links: ProbeLinks) -> Result<Self, HostError> {
        let (steps, queue) = mpsc::sync_channel(QUEUED_STEPS);
        let (report, reports) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);

        let thread = thread::Builder::new()
            .name(format!("rusplay-host-{}", Stage::Probe))
            .spawn(move || {
                let refused = links.tuning.apply(ThreadRole::TimerDriven).len() as u64;

                links.shared.counters.thread_priority_failures.add(refused);
                serve(&links, &queue, &report, &cancelled);
            })
            .map_err(|source| HostError::SpawnStage {
                stage: Stage::Probe,
                source,
            })?;

        Ok(Self {
            steps: Some(steps),
            reports,
            cancel,
            thread: Some(thread),
        })
    }

    pub(crate) fn queue(&self, step: ProbeStep) -> bool {
        self.steps
            .as_ref()
            .is_some_and(|steps| steps.try_send(step).is_ok())
    }

    pub(crate) fn take_report(&mut self) -> Option<Result<ProbeReport, HostError>> {
        match self.reports.try_recv() {
            Ok(report) => Some(report),
            Err(TryRecvError::Empty) => None,

            Err(TryRecvError::Disconnected) => {
                let panicked = self
                    .thread
                    .take()
                    .is_some_and(|thread| thread.join().is_err());

                panicked.then_some(Err(HostError::StagePanicked {
                    stage: Stage::Probe,
                }))
            }
        }
    }
}

impl Drop for ProbeSender {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.steps = None;

        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

fn serve(
    links: &ProbeLinks,
    queue: &Receiver<ProbeStep>,
    report: &Sender<Result<ProbeReport, HostError>>,
    cancel: &AtomicBool,
) {
    let mut arena = DatagramArena::new();

    while !ended(links, cancel) {
        match queue.recv_timeout(IDLE_WAKE) {
            Ok(step) => {
                let sent = send_step(step, &mut arena, links, cancel);
                let failed = sent.is_err();
                let reported = sent.map(|datagrams| ProbeReport {
                    step: step.step,
                    datagrams,
                });

                if report.send(reported).is_err() || failed {
                    return;
                }
            }

            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn ended(links: &ProbeLinks, cancel: &AtomicBool) -> bool {
    links.shared.stopped() || cancel.load(Ordering::Relaxed)
}

fn send_step(
    step: ProbeStep,
    arena: &mut DatagramArena,
    links: &ProbeLinks,
    cancel: &AtomicBool,
) -> Result<u32, HostError> {
    let client = links.shared.client.address();
    let datagram_len = links.transport.max_datagram_len(&client);
    let plan = ProbePlan::new(step.kbps, step.duration, datagram_len);
    let payload_len = datagram_len.saturating_sub(PacketHeader::SIZE);
    let started = Instant::now();
    let deadline = started + step.duration;
    let mut sent = 0;

    for (first, count) in plan.bursts() {
        let wait = (started + plan.due(first)).saturating_duration_since(Instant::now());

        if !wait.is_zero() {
            thread::sleep(wait);
        }

        if ended(links, cancel) || Instant::now() >= deadline {
            break;
        }

        fill(arena, step.step, first, count, payload_len)?;

        let progress = send_burst(arena, client, deadline, links, cancel)?;

        sent += progress;

        if progress != count {
            break;
        }
    }

    links
        .shared
        .counters
        .probe_datagrams_sent
        .add(u64::from(sent));

    Ok(sent)
}

fn fill(
    arena: &mut DatagramArena,
    step: u16,
    first: u32,
    count: u32,
    payload_len: usize,
) -> Result<(), HostError> {
    arena.clear();

    for offset in 0..count {
        let probe = ProbePacket {
            step,
            sequence: first.wrapping_add(offset),
        };

        arena.push(&probe.header(), None, payload_len)?.fill(0);
    }

    Ok(())
}

fn send_burst(
    arena: &mut DatagramArena,
    client: SocketAddr,
    deadline: Instant,
    links: &ProbeLinks,
    cancel: &AtomicBool,
) -> Result<u32, HostError> {
    let mut sent = 0;

    while sent < arena.len() {
        if ended(links, cancel) || Instant::now() >= deadline {
            break;
        }

        let progress = links
            .transport
            .send_arena(arena, sent..arena.len(), client)?;

        if progress == 0 {
            thread::sleep(SEND_RETRY_WAIT);
        }

        sent += progress;
    }

    Ok(u32::try_from(sent).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use rusplay_config::NetworkConfig;
    use rusplay_net::TransportOptions;

    use super::*;

    fn loopback() -> Transport {
        Transport::bind(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            TransportOptions::from(&NetworkConfig::default()),
        )
        .unwrap()
    }

    #[test]
    fn a_step_on_loopback_sends_its_bytes_across_its_duration() {
        let receiver = loopback();
        let links = ProbeLinks {
            shared: Arc::new(Shared::new(receiver.local_addr().unwrap())),
            transport: Arc::new(loopback()),
            tuning: ThreadTuning::from_config(&NetworkConfig::default()),
        };
        let step = ProbeStep {
            step: 3,
            kbps: 40_000,
            duration: Duration::from_millis(500),
        };
        let datagram_len = links
            .transport
            .max_datagram_len(&links.shared.client.address());
        let target_bytes = 40_000 * 500 / 8;

        let started = Instant::now();
        let sent = send_step(
            step,
            &mut DatagramArena::new(),
            &links,
            &AtomicBool::new(false),
        )
        .unwrap();
        let elapsed = started.elapsed();

        let sent_bytes = u64::from(sent) * datagram_len as u64;

        assert!(sent_bytes.abs_diff(target_bytes) * 20 <= target_bytes);
        assert!(elapsed >= Duration::from_millis(475), "{elapsed:?}");
        assert!(elapsed <= Duration::from_millis(525), "{elapsed:?}");
        assert_eq!(
            links.shared.counters.snapshot().probe_datagrams_sent,
            u64::from(sent)
        );
    }

    #[test]
    fn a_cancelled_step_stops_sending() {
        let receiver = loopback();
        let links = ProbeLinks {
            shared: Arc::new(Shared::new(receiver.local_addr().unwrap())),
            transport: Arc::new(loopback()),
            tuning: ThreadTuning::from_config(&NetworkConfig::default()),
        };
        let step = ProbeStep {
            step: 0,
            kbps: 40_000,
            duration: Duration::from_secs(5),
        };

        let started = Instant::now();
        let sent = send_step(
            step,
            &mut DatagramArena::new(),
            &links,
            &AtomicBool::new(true),
        )
        .unwrap();

        assert_eq!(sent, 0);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    const DATAGRAM: usize = 1_452;

    fn planned_bytes(plan: &ProbePlan) -> u128 {
        u128::from(plan.datagrams) * DATAGRAM as u128
    }

    #[test]
    fn a_step_plans_the_asked_rate_over_its_duration() {
        let plan = ProbePlan::new(40_000, Duration::from_millis(200), DATAGRAM);
        let target = 1_000_000;

        assert_eq!(plan.datagrams, 689);
        assert!(planned_bytes(&plan) >= target);
        assert!(planned_bytes(&plan) < target + DATAGRAM as u128);
        assert_eq!(plan.datagrams_per_burst, 1);
    }

    #[test]
    fn every_burst_is_due_before_the_step_ends_and_at_least_a_gap_apart() {
        let duration = Duration::from_secs(1);
        let plan = ProbePlan::new(2_500_000, duration, DATAGRAM);
        let starts: Vec<Duration> = plan.bursts().map(|(first, _)| plan.due(first)).collect();

        assert_eq!(
            plan.bursts().map(|(_, count)| count).sum::<u32>(),
            plan.datagrams
        );
        assert!(starts.len() <= 4_000);
        assert!(*starts.last().unwrap() < duration);
        assert!(starts.windows(2).all(|pair| pair[1].saturating_sub(pair[0])
            + Duration::from_micros(1)
            >= MIN_BURST_GAP));
    }

    #[test]
    fn the_last_burst_leaves_one_burst_gap_before_the_end_at_any_rate() {
        for kbps in [5_000, 40_000, 640_000, 10_000_000] {
            let duration = Duration::from_millis(500);
            let plan = ProbePlan::new(kbps, duration, DATAGRAM);
            let (last, _) = plan.bursts().last().unwrap();

            let spent = plan.due(last);

            assert!(spent < duration, "{kbps} kbps ends at {spent:?}");
            assert!(
                duration.saturating_sub(spent) <= Duration::from_millis(3),
                "{kbps} kbps ends early at {spent:?}"
            );
        }
    }

    #[test]
    fn a_zero_rate_sends_nothing() {
        let plan = ProbePlan::new(0, Duration::from_secs(1), DATAGRAM);

        assert_eq!(plan.datagrams, 0);
        assert_eq!(plan.bursts().count(), 0);
    }
}
