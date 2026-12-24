use std::{
    ops::Range,
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use rusplay_core::FrameRate;
use rusplay_net::{
    DatagramArena, FecScheme, FrameDatagrams, MAX_DATAGRAMS_PER_CALL, Pacer, Packetizer, Transport,
};
use rusplay_protocol::{StreamKind, VideoFrameHeader};

use crate::{HostError, datagrams::SEND_RETRY_WAIT, encode::Outgoing, shared::Shared};

const IDLE_WAKE: Duration = Duration::from_millis(20);
const MIN_BURST_GAP: Duration = Duration::from_micros(250);
const MICROS_PER_MILLI: u128 = 1_000;
const BITS_PER_BYTE: u128 = 8;
const PERCENT: u32 = 100;
const CADENCE_SMOOTHING: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pacing {
    pub frame_interval: Duration,
    pub window_percent: u8,
    pub bitrate_multiple: Option<u32>,
    pub max_kbps: Option<u32>,
}

impl Pacing {
    fn following(self, agreed: Option<FrameRate>) -> Self {
        let frame_interval = agreed
            .and_then(FrameRate::frame_interval)
            .unwrap_or(self.frame_interval);

        Self {
            frame_interval,
            ..self
        }
    }

    fn window(self, measured: Option<Duration>) -> Duration {
        let interval = measured.map_or(self.frame_interval, |measured| {
            measured.min(self.frame_interval)
        });

        interval * u32::from(self.window_percent) / PERCENT
    }

    fn rate_kbps(self, stream_kbps: Option<u32>) -> Option<u32> {
        let proportional = self
            .bitrate_multiple
            .zip(stream_kbps)
            .map(|(multiple, kbps)| kbps.saturating_mul(multiple));

        match (proportional, self.max_kbps) {
            (Some(proportional), Some(cap)) => Some(proportional.min(cap)),
            (proportional, cap) => proportional.or(cap),
        }
    }

    fn for_frame(self, measured: Option<Duration>, stream_kbps: Option<u32>) -> FramePacing {
        FramePacing {
            window: self.window(measured),
            rate_kbps: self.rate_kbps(stream_kbps),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FramePacing {
    window: Duration,
    rate_kbps: Option<u32>,
}

impl FramePacing {
    fn span(self, bytes: usize) -> Duration {
        self.rate_kbps.map_or(self.window, |kbps| {
            Pacer::from_kbps(kbps).interval_for(bytes).min(self.window)
        })
    }
}

#[derive(Debug, Default)]
struct FrameCadence {
    last_captured_micros: Option<u64>,
    smoothed: Option<Duration>,
}

impl FrameCadence {
    fn observe(&mut self, captured_micros: u64) {
        let gap = self
            .last_captured_micros
            .replace(captured_micros)
            .and_then(|last| captured_micros.checked_sub(last))
            .filter(|gap| *gap > 0)
            .map(Duration::from_micros);
        let Some(gap) = gap else {
            return;
        };

        self.smoothed = Some(self.smoothed.map_or(gap, |smoothed| {
            (smoothed * (CADENCE_SMOOTHING - 1) + gap) / CADENCE_SMOOTHING
        }));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SendOptions {
    pub fec: FecScheme,
    pub pacing: Option<Pacing>,
}

pub(crate) struct SendLinks {
    pub shared: Arc<Shared>,
    pub queue: Receiver<Outgoing>,
    pub transport: Arc<Transport>,
}

pub(crate) fn run(options: SendOptions, links: &SendLinks) -> Result<(), HostError> {
    let result = serve(options, links);

    links.shared.stop();

    result
}

fn serve(options: SendOptions, links: &SendLinks) -> Result<(), HostError> {
    let mut packetizer = Packetizer::new(
        StreamKind::Video,
        links
            .transport
            .max_datagram_len(&links.shared.client.address()),
        options.fec,
    )?;

    let mut header = Vec::with_capacity(VideoFrameHeader::SIZE);
    let mut arena = DatagramArena::new();
    let mut cadence = FrameCadence::default();

    while !links.shared.stopped() {
        match links.queue.recv_timeout(IDLE_WAKE) {
            Ok(outgoing) if links.shared.mailbox.suspensions() != outgoing.suspensions => {
                links.shared.counters.frames_dropped.increment();
            }

            Ok(outgoing) => {
                cadence.observe(outgoing.captured_micros);

                let agreed = links.shared.agreed_rate();
                let stream_kbps = links.shared.counters.bitrate_target();

                let pacing = options.pacing.map(|pacing| {
                    pacing
                        .following(agreed)
                        .for_frame(cadence.smoothed, stream_kbps)
                });

                send_frame(
                    &mut packetizer,
                    &mut arena,
                    &mut header,
                    pacing,
                    &outgoing,
                    links,
                )?;
            }

            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    Ok(())
}

fn send_frame(
    packetizer: &mut Packetizer,
    arena: &mut DatagramArena,
    header: &mut Vec<u8>,
    pacing: Option<FramePacing>,
    outgoing: &Outgoing,
    links: &SendLinks,
) -> Result<(), HostError> {
    header.clear();
    VideoFrameHeader {
        captured_micros: outgoing.captured_micros,
        recovers_from: outgoing.recovers_from,
        stacked: outgoing.stacked,
    }
    .write(header);

    let mut frame = packetizer.begin_frame(
        arena,
        outgoing.number,
        outgoing.frame.keyframe,
        header,
        &outgoing.frame.data,
    )?;

    let count = frame.count();
    let plan = pacing.map_or_else(
        || BurstPlan::single(count),
        |pacing| BurstPlan::new(count, frame.plain_bytes(), pacing),
    );

    if plan.leaves_in_one_call(count) {
        frame.encode_up_to(count)?;
    }

    let sent = send_bursts(&mut frame, plan, outgoing.suspensions, links)?;

    let counters = &links.shared.counters;

    counters.datagrams_sent.add(sent as u64);

    if sent != count {
        counters.frames_dropped.increment();
        return Ok(());
    }

    counters.frames_sent.increment();

    if outgoing.frame.keyframe {
        counters.keyframes_sent.increment();
    }

    Ok(())
}

fn send_bursts(
    frame: &mut FrameDatagrams<'_>,
    plan: BurstPlan,
    suspensions: u32,
    links: &SendLinks,
) -> Result<usize, HostError> {
    let count = frame.count();
    let started = Instant::now();
    let mut sent_bytes = 0;
    let mut sent = 0;

    while sent < count {
        if sent > 0 {
            encode_parity_until(frame, started + plan.pacer.interval_for(sent_bytes))?;
        }

        let burst = sent..count.min(sent + plan.datagrams_per_burst);
        let progress = send_burst(frame, burst.clone(), suspensions, links)?;

        sent += progress;

        if progress != burst.len() {
            break;
        }

        sent_bytes += frame.arena().plain_bytes(burst);
    }

    Ok(sent)
}

fn encode_parity_until(frame: &mut FrameDatagrams<'_>, due: Instant) -> Result<(), HostError> {
    while !frame.is_complete() && Instant::now() < due {
        frame.encode_next_block()?;
    }

    let wait = due.saturating_duration_since(Instant::now());

    if !wait.is_zero() {
        thread::sleep(wait);
    }

    Ok(())
}

fn send_burst(
    frame: &mut FrameDatagrams<'_>,
    burst: Range<usize>,
    suspensions: u32,
    links: &SendLinks,
) -> Result<usize, HostError> {
    let ready = burst.start..burst.end.min(frame.ready());
    let sent = send_all(frame.arena(), ready.clone(), suspensions, links)?;

    if sent != ready.len() || ready.end == burst.end {
        return Ok(sent);
    }

    frame.encode_up_to(burst.end)?;

    Ok(sent + send_all(frame.arena(), ready.end..burst.end, suspensions, links)?)
}

fn send_all(
    arena: &mut DatagramArena,
    range: Range<usize>,
    suspensions: u32,
    links: &SendLinks,
) -> Result<usize, HostError> {
    let mut sent = range.start;

    while sent < range.end {
        let client = links.shared.client.address();

        if links.shared.stopped() || links.shared.mailbox.suspensions() != suspensions {
            return Ok(sent - range.start);
        }

        let progress = links.transport.send_arena(arena, sent..range.end, client)?;

        if progress == 0 {
            thread::sleep(SEND_RETRY_WAIT);
        }

        sent += progress;
    }

    Ok(sent - range.start)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BurstPlan {
    datagrams_per_burst: usize,
    pacer: Pacer,
}

impl BurstPlan {
    fn single(datagrams: usize) -> Self {
        Self {
            datagrams_per_burst: datagrams.max(1),
            pacer: Pacer::from_kbps(0),
        }
    }

    fn leaves_in_one_call(self, datagrams: usize) -> bool {
        datagrams <= self.datagrams_per_burst.min(MAX_DATAGRAMS_PER_CALL)
    }

    fn new(datagrams: usize, bytes: usize, pacing: FramePacing) -> Self {
        let span = pacing.span(bytes);
        let bursts = usize::try_from(span.as_nanos() / MIN_BURST_GAP.as_nanos())
            .unwrap_or(usize::MAX)
            .clamp(1, datagrams.max(1));
        let span_micros = span.as_micros().max(1);
        let kbps = (bytes as u128 * BITS_PER_BYTE * MICROS_PER_MILLI).div_ceil(span_micros);

        Self {
            datagrams_per_burst: datagrams.div_ceil(bursts).max(1),
            pacer: Pacer::from_kbps(u32::try_from(kbps).unwrap_or(u32::MAX).max(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_spread_across_the_pacing_window() {
        let window = Duration::from_millis(8);
        let pacing = FramePacing {
            window,
            rate_kbps: None,
        };

        let plan = BurstPlan::new(100, 100_000, pacing);

        assert_eq!(plan.datagrams_per_burst, 4);
        assert!(plan.pacer.interval_for(100_000) <= window);
        assert!(
            plan.pacer.interval_for(100_000)
                >= window.checked_sub(Duration::from_micros(10)).unwrap()
        );
    }

    #[test]
    fn the_cadence_follows_the_spacing_of_captured_frames() {
        let mut cadence = FrameCadence::default();

        cadence.observe(1_000);

        let first = cadence.smoothed;

        cadence.observe(8_000);

        let second = cadence.smoothed;

        for step in 2..200 {
            cadence.observe(1_000 + step * 8_000);
        }

        assert_eq!(first, None);
        assert_eq!(second, Some(Duration::from_millis(7)));
        assert!(
            cadence.smoothed.unwrap().abs_diff(Duration::from_millis(8))
                < Duration::from_micros(10)
        );
    }

    #[test]
    fn the_window_is_a_share_of_the_faster_of_the_measured_and_configured_interval() {
        let pacing = Pacing {
            frame_interval: Duration::from_millis(16),
            window_percent: 50,
            bitrate_multiple: None,
            max_kbps: None,
        };

        assert_eq!(pacing.window(None), Duration::from_millis(8));
        assert_eq!(
            pacing.window(Some(Duration::from_millis(4))),
            Duration::from_millis(2)
        );
        assert_eq!(
            pacing.window(Some(Duration::from_millis(33))),
            Duration::from_millis(8)
        );
    }

    #[test]
    fn only_a_frame_that_fits_one_burst_and_one_call_leaves_in_one_call() {
        let paced = BurstPlan {
            datagrams_per_burst: 8,
            pacer: Pacer::from_kbps(1_000),
        };

        assert!(paced.leaves_in_one_call(8));
        assert!(!paced.leaves_in_one_call(9));
        assert!(BurstPlan::single(64).leaves_in_one_call(64));
        assert!(!BurstPlan::single(65).leaves_in_one_call(65));
    }

    #[test]
    fn a_small_frame_leaves_in_one_burst_per_datagram() {
        let pacing = FramePacing {
            window: Duration::from_millis(8),
            rate_kbps: None,
        };

        let plan = BurstPlan::new(3, 3_000, pacing);

        assert_eq!(plan.datagrams_per_burst, 1);
    }

    #[test]
    fn a_rate_cap_shortens_a_frame_that_fits_inside_the_window() {
        let pacing = FramePacing {
            window: Duration::from_millis(8),
            rate_kbps: Some(1_000_000),
        };

        let plan = BurstPlan::new(100, 100_000, pacing);

        assert_eq!(pacing.span(100_000), Duration::from_micros(800));
        assert_eq!(plan.datagrams_per_burst, 34);
        assert!(plan.pacer.interval_for(100_000) <= Duration::from_micros(801));
    }

    #[test]
    fn the_window_still_bounds_a_frame_too_large_for_the_cap() {
        let pacing = FramePacing {
            window: Duration::from_millis(8),
            rate_kbps: Some(100_000),
        };

        assert_eq!(pacing.span(1_000_000), Duration::from_millis(8));
        assert_eq!(pacing.span(10_000), Duration::from_micros(800));
    }

    fn pacing(bitrate_multiple: Option<u32>, max_kbps: Option<u32>) -> Pacing {
        Pacing {
            frame_interval: Duration::from_millis(16),
            window_percent: 50,
            bitrate_multiple,
            max_kbps,
        }
    }

    #[test]
    fn the_cap_travels_from_the_configuration_into_each_frame() {
        let frame = pacing(None, Some(500_000)).for_frame(None, Some(80_000));

        assert_eq!(frame.window, Duration::from_millis(8));
        assert_eq!(frame.rate_kbps, Some(500_000));
    }

    #[test]
    fn a_frame_is_paced_at_a_multiple_of_the_stream_bitrate() {
        let frame = pacing(Some(4), None).for_frame(None, Some(80_000));
        let average_frame_bytes = 80_000_000 / 8 / 60;

        assert_eq!(frame.rate_kbps, Some(320_000));
        assert_eq!(
            frame.span(average_frame_bytes),
            Duration::from_nanos(4_166_650)
        );
        assert_eq!(
            frame.span(average_frame_bytes / 10),
            Duration::from_nanos(416_650)
        );
        assert_eq!(
            frame.span(average_frame_bytes * 3),
            Duration::from_millis(8)
        );
    }

    #[test]
    fn the_multiple_follows_the_bitrate_in_force_and_needs_one() {
        let proportional = pacing(Some(4), None);

        assert_eq!(proportional.rate_kbps(Some(20_000)), Some(80_000));
        assert_eq!(proportional.rate_kbps(None), None);
        assert_eq!(
            proportional.for_frame(None, None).span(1_000),
            Duration::from_millis(8)
        );
    }

    #[test]
    fn the_rate_cap_bounds_the_multiple() {
        assert_eq!(
            pacing(Some(4), Some(200_000)).rate_kbps(Some(80_000)),
            Some(200_000)
        );
        assert_eq!(
            pacing(Some(4), Some(900_000)).rate_kbps(Some(80_000)),
            Some(320_000)
        );
        assert_eq!(
            pacing(Some(4), Some(200_000)).rate_kbps(None),
            Some(200_000)
        );
        assert_eq!(pacing(None, None).rate_kbps(Some(80_000)), None);
    }
}
