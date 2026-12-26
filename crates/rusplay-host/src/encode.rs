use std::{
    collections::VecDeque,
    sync::{
        Arc,
        mpsc::{SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

use rusplay_capture::OutputRequest;
use rusplay_core::{CodecFormat, EncodedFrame, FormatOffer, FrameRate, Resolution, Timestamp};

use crate::{
    CaptureFeed, HostError,
    capture::Captured,
    mailbox::{Delivery, Mailbox, RecoveryRequest, Waited},
    negotiate::NegotiatedFormat,
    outbox::ControlOutbox,
    picture::Picture,
    pipeline::{
        Finished, OutputRef, PipelineNotices, PipelineRecovery, StreamFormat, StreamSize,
        VideoPipeline,
    },
    quality::{QualitySampler, QualitySettings, QualitySink},
    shared::Shared,
    stats::Counters,
};

const IDLE_WAKE: Duration = Duration::from_millis(20);
const CONVERTING_WAKE: Duration = Duration::from_micros(500);
const REFERENCE_HISTORY: usize = 256;
const QUIET_INTERVALS_BEFORE_RESEND: u32 = 2;
const RETAINED_RETRY_BACKOFF: u32 = 2;
const LONGEST_RETAINED_RETRY_DELAY: Duration = Duration::from_millis(250);

pub(crate) trait PipelineFactory: Send {
    fn encodable(&mut self) -> Result<FormatOffer, HostError>;

    fn use_output(&mut self, _request: OutputRequest) {}

    fn use_frame_rate(&mut self, _rate: FrameRate) {}

    fn build(
        self: Box<Self>,
        format: NegotiatedFormat,
    ) -> Result<Box<dyn VideoPipeline>, HostError>;
}

#[derive(Debug)]
pub(crate) struct Outgoing {
    pub number: u32,
    pub captured_micros: u64,
    pub recovers_from: Option<u32>,
    pub stacked: Option<Resolution>,
    pub suspensions: u32,
    pub frame: EncodedFrame,
}

#[derive(Clone, Copy)]
struct Origin {
    captured_micros: u64,
    suspensions: u32,
    stacked: Option<Resolution>,
    output: Option<OutputRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QualityTiming {
    pub interval_ms: u32,
    pub frame_rate: FrameRate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Forwarded {
    Sent(u32),
    Dropped,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Open,
    Closed,
}

#[derive(Debug)]
struct Converting {
    captured: Captured,
    measured: bool,
}

struct Deliverable {
    encoded: Option<EncodedFrame>,
    captured_micros: u64,
    measured: bool,
}

pub(crate) struct EncodeLinks {
    pub first_frame_timeout: Duration,
    pub quality: QualityTiming,
    pub shared: Arc<Shared>,
    pub feed: Arc<CaptureFeed>,
    pub output: SyncSender<Outgoing>,
    pub outbox: Arc<ControlOutbox>,
}

impl EncodeLinks {
    fn quiet_before_resend(&self) -> Duration {
        self.shared
            .frame_rate(self.quality.frame_rate)
            .frame_interval()
            .map_or(IDLE_WAKE, |interval| {
                interval * QUIET_INTERVALS_BEFORE_RESEND
            })
    }
}

pub(crate) fn run(factory: Box<dyn PipelineFactory>, links: &EncodeLinks) -> Result<(), HostError> {
    let result = open_negotiated(factory, links).and_then(|opened| match opened {
        Some(mut opened) => {
            let output = links.shared.output();
            let rate = links.shared.frame_rate(links.quality.frame_rate);
            let sink: Arc<dyn QualitySink> = links.outbox.clone();

            let mut sampler =
                QualitySampler::new(QualitySettings::new(links.quality.interval_ms, rate), sink);
            EncodeStage::holding_first_frame(FirstFrameHold::new(
                output.map(|request| request.resolution),
                links.first_frame_timeout,
            ))
            .serve(
                &mut *opened.pipeline,
                opened.negotiated,
                &mut sampler,
                links,
            )
        }

        None => Ok(()),
    });

    links.shared.stop();

    result
}

struct NegotiatedPipeline {
    pipeline: Box<dyn VideoPipeline>,
    negotiated: NegotiatedFormat,
}

fn open_negotiated(
    mut factory: Box<dyn PipelineFactory>,
    links: &EncodeLinks,
) -> Result<Option<NegotiatedPipeline>, HostError> {
    let negotiation = &links.shared.negotiation;

    negotiation.offer(factory.encodable()?);

    loop {
        if links.shared.stopped() {
            return Ok(None);
        }

        if let Some(negotiated) = negotiation.wait_agreed(IDLE_WAKE) {
            factory.use_frame_rate(links.shared.frame_rate(links.quality.frame_rate));

            if let Some(request) = links.shared.output() {
                factory.use_output(request);
            }

            return Ok(Some(NegotiatedPipeline {
                pipeline: factory.build(negotiated)?,
                negotiated,
            }));
        }
    }
}

fn record_notices(notices: PipelineNotices, counters: &Counters) {
    counters.dmabuf_fallbacks.add(notices.dmabuf_fallbacks);
    counters
        .dmabuf_import_failures
        .add(notices.dmabuf_import_failures);
    counters.handoff_disabled.add(notices.handoff_disabled);
}

#[derive(Debug, Default)]
struct References {
    sent: VecDeque<(u32, OutputRef)>,
}

impl References {
    fn record(&mut self, number: u32, output: OutputRef) {
        if self.sent.len() == REFERENCE_HISTORY {
            self.sent.pop_front();
        }

        self.sent.push_back((number, output));
    }

    fn output_of(&self, number: u32) -> Option<OutputRef> {
        self.sent
            .iter()
            .rev()
            .find(|(sent, _)| *sent == number)
            .map(|(_, output)| *output)
    }

    fn number_of(&self, output: OutputRef) -> Option<u32> {
        self.sent
            .iter()
            .rev()
            .find(|(_, sent)| *sent == output)
            .map(|(number, _)| *number)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Encode,
    Wait,
}

#[derive(Clone, Copy, Debug)]
struct FirstFrameHold {
    wanted: Option<Resolution>,
    timeout: Duration,
    started: Option<Instant>,
    released: bool,
}

impl Default for FirstFrameHold {
    fn default() -> Self {
        Self::new(None, Duration::ZERO)
    }
}

impl FirstFrameHold {
    fn new(wanted: Option<Resolution>, timeout: Duration) -> Self {
        Self {
            wanted,
            timeout,
            started: None,
            released: wanted.is_none() || timeout.is_zero(),
        }
    }

    fn judge(&mut self, resolution: Resolution, now: Instant) -> Held {
        if self.released {
            return Held::Encode;
        }

        if self.wanted == Some(resolution) {
            self.released = true;
            return Held::Encode;
        }

        let started = *self.started.get_or_insert(now);
        if now.saturating_duration_since(started) >= self.timeout {
            self.released = true;
            Held::Encode
        } else {
            Held::Wait
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.started
            .filter(|_| !self.released)
            .map(|started| started + self.timeout)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RetainedRetry {
    due: Option<Instant>,
    delay: Duration,
}

impl RetainedRetry {
    fn after(failed: Option<Self>, quiet: Duration, now: Instant) -> Self {
        let delay = failed.map_or(quiet, |failed| {
            (failed.delay * RETAINED_RETRY_BACKOFF).min(quiet.max(LONGEST_RETAINED_RETRY_DELAY))
        });

        Self {
            due: Some(now + delay),
            delay,
        }
    }
}

#[derive(Debug, Default)]
struct EncodeStage {
    hold: FirstFrameHold,
    held: Option<Captured>,
    converting: VecDeque<Converting>,
    suspensions: u32,
    next_number: u32,
    last_keyframe: Option<u32>,
    last_refresh: Option<u32>,
    force_keyframe: bool,
    recovering: Option<u32>,
    references: References,
    last_input: Option<(Timestamp, Instant)>,
    resend_dropped_at: Option<Instant>,
    retained_retry: Option<RetainedRetry>,
    announced: Option<StreamFormat>,
    generation: u32,
    size: StreamSize,
    proven_size: Option<StreamSize>,
}

impl EncodeStage {
    fn holding_first_frame(hold: FirstFrameHold) -> Self {
        Self {
            hold,
            ..Self::default()
        }
    }

    fn wait_timeout(&self, now: Instant) -> Duration {
        if !self.converting.is_empty() {
            return Duration::ZERO;
        }

        let hold_deadline = self.hold.deadline().filter(|_| self.held.is_some());

        hold_deadline
            .into_iter()
            .chain(self.resend_dropped_at)
            .chain(self.retained_retry.and_then(|retry| retry.due))
            .map(|deadline| deadline.saturating_duration_since(now))
            .fold(IDLE_WAKE, Duration::min)
    }

    fn resend_dropped_when_due(&mut self, mailbox: &Mailbox<Captured>, now: Instant) {
        if self.resend_dropped_at.take_if(|due| *due <= now).is_some() {
            mailbox.force_keyframe();
        }
    }

    fn retry_retained_when_due(&mut self, mailbox: &Mailbox<Captured>, now: Instant) {
        if let Some(retry) = &mut self.retained_retry
            && retry.due.take_if(|due| *due <= now).is_some()
        {
            mailbox.encode_retained();
        }
    }

    fn repeat_wanted(&self) -> bool {
        self.retained_retry.is_none() && (self.force_keyframe || self.recovering.is_some())
    }

    fn serve(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        negotiated: NegotiatedFormat,
        sampler: &mut QualitySampler,
        links: &EncodeLinks,
    ) -> Result<(), HostError> {
        let served = self.serve_until_closed(pipeline, negotiated, sampler, links);

        if let Some(newest) = self.converting.pop_back() {
            links.feed.retain(newest.captured.picture);
        }

        served
    }

    fn serve_until_closed(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        negotiated: NegotiatedFormat,
        sampler: &mut QualitySampler,
        links: &EncodeLinks,
    ) -> Result<(), HostError> {
        let counters = &links.shared.counters;

        loop {
            if self.advance_converting(pipeline, sampler, negotiated, links)? == Flow::Closed {
                return Ok(());
            }

            if !self.converting.is_empty() && !pipeline.accepts_more() {
                continue;
            }

            let delivery = match links.shared.mailbox.wait(self.wait_timeout(Instant::now())) {
                Waited::Delivered(delivery) => delivery,
                Waited::Idle if links.shared.stopped() => return Ok(()),

                Waited::Idle if self.held.is_some() => {
                    Delivery::idle(links.shared.mailbox.suspensions())
                }

                Waited::Idle => {
                    self.resend_dropped_when_due(&links.shared.mailbox, Instant::now());
                    self.retry_retained_when_due(&links.shared.mailbox, Instant::now());
                    continue;
                }

                Waited::Closed => return Ok(()),
            };
            let Delivery {
                frame,
                keyframe_for,
                keyframe_forced,
                encode_retained,
                recovery_for,
                acknowledged,
                bitrate_kbps,
                resize,
                suspensions,
            } = delivery;

            self.suspensions = suspensions;

            if (resize.is_some() || encode_retained)
                && self.finish_all(pipeline, sampler, negotiated, links)? == Flow::Closed
            {
                return Ok(());
            }

            if let Some(kbps) = bitrate_kbps {
                pipeline.set_bitrate(kbps)?;
                counters.bitrate_changes.increment();
            }

            if keyframe_forced {
                self.force_keyframe = true;
            }

            if let Some(frame) = keyframe_for {
                self.request_keyframe(frame, counters);
            }

            if let Some(frame) = acknowledged {
                self.acknowledge(pipeline, frame, counters);
            }

            if let Some(request) = recovery_for {
                self.recover(pipeline, request, counters);
            }

            if frame.is_some() {
                self.held = frame;
                self.retained_retry = None;
            }

            if let Some(size) = resize {
                self.resize(pipeline, size, links);
            }

            if encode_retained {
                self.hold_retained(links);
            }

            let frame = self.release_held(Instant::now());

            if self.held.is_some() {
                continue;
            }

            let (encoded, captured_micros, measured) = match frame {
                Some(captured) => {
                    let measured = plan_sample(pipeline, sampler, links);

                    let Some(captured) = self.begin(pipeline, captured, measured, links)? else {
                        continue;
                    };

                    if self.finish_all(pipeline, sampler, negotiated, links)? == Flow::Closed {
                        return Ok(());
                    }

                    let (encoded, captured_micros) =
                        self.encode_captured(pipeline, captured, links)?;

                    (encoded, captured_micros, measured)
                }

                None if self.converting.is_empty() && self.repeat_wanted() => {
                    sampler.interrupt();

                    let (encoded, captured_micros) = self.repeat(pipeline, links)?;

                    (encoded, captured_micros, false)
                }

                None => continue,
            };

            let deliverable = Deliverable {
                encoded,
                captured_micros,
                measured,
            };

            if self.deliver(pipeline, deliverable, sampler, negotiated, links)? == Flow::Closed {
                return Ok(());
            }
        }
    }

    fn release_held(&mut self, now: Instant) -> Option<Captured> {
        let resolution = self.held.as_ref()?.picture.resolution();

        match self.hold.judge(resolution, now) {
            Held::Encode => self.held.take(),
            Held::Wait => None,
        }
    }

    fn repeat(
        &self,
        pipeline: &mut dyn VideoPipeline,
        links: &EncodeLinks,
    ) -> Result<(Option<EncodedFrame>, u64), HostError> {
        links.shared.counters.frames_repeated.increment();

        let encoded = pipeline.repeat(self.repeat_timestamp(), self.force_keyframe);

        record_notices(pipeline.take_notices(), &links.shared.counters);

        Ok((encoded?, links.shared.clock.micros()))
    }

    fn advance_converting(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        sampler: &mut QualitySampler,
        negotiated: NegotiatedFormat,
        links: &EncodeLinks,
    ) -> Result<Flow, HostError> {
        if self.converting.is_empty() {
            return Ok(Flow::Open);
        }

        if links.shared.stopped() {
            return Ok(Flow::Closed);
        }

        let patience = if pipeline.accepts_more() {
            CONVERTING_WAKE
        } else {
            IDLE_WAKE
        };

        self.finish_oldest(pipeline, patience, sampler, negotiated, links)
    }

    fn begin(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        captured: Captured,
        measured: bool,
        links: &EncodeLinks,
    ) -> Result<Option<Captured>, HostError> {
        let Picture::Single(frame) = &captured.picture else {
            return Ok(Some(captured));
        };

        if !pipeline.begin(frame)? {
            return Ok(Some(captured));
        }

        drop(links.feed.take_retained());
        self.converting.push_back(Converting { captured, measured });

        Ok(None)
    }

    fn finish_oldest(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        patience: Duration,
        sampler: &mut QualitySampler,
        negotiated: NegotiatedFormat,
        links: &EncodeLinks,
    ) -> Result<Flow, HostError> {
        let finished = pipeline.finish(self.force_keyframe, patience)?;

        if matches!(finished, Finished::Pending) {
            return Ok(Flow::Open);
        }

        let Some(Converting { captured, measured }) = self.converting.pop_front() else {
            return Ok(Flow::Open);
        };

        let Finished::Encoded(encoded) = finished else {
            links.shared.counters.frames_superseded.increment();

            if measured {
                sampler.record(None, None, Instant::now());
            }

            return Ok(Flow::Open);
        };

        self.last_input = Some((captured.picture.timestamp(), Instant::now()));
        links.feed.retain(captured.picture);

        let deliverable = Deliverable {
            encoded,
            captured_micros: captured.captured_micros,
            measured,
        };

        self.deliver(pipeline, deliverable, sampler, negotiated, links)
    }

    fn finish_all(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        sampler: &mut QualitySampler,
        negotiated: NegotiatedFormat,
        links: &EncodeLinks,
    ) -> Result<Flow, HostError> {
        while !self.converting.is_empty() {
            if links.shared.stopped()
                || self.finish_oldest(pipeline, IDLE_WAKE, sampler, negotiated, links)?
                    == Flow::Closed
            {
                return Ok(Flow::Closed);
            }
        }

        Ok(Flow::Open)
    }

    fn deliver(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        deliverable: Deliverable,
        sampler: &mut QualitySampler,
        negotiated: NegotiatedFormat,
        links: &EncodeLinks,
    ) -> Result<Flow, HostError> {
        let Deliverable {
            encoded,
            captured_micros,
            measured,
        } = deliverable;
        let sample = pipeline.take_sample();

        let mut record = |sample, number| {
            if measured {
                sampler.record(sample, number, Instant::now());
            }
        };

        let Some(encoded) = encoded else {
            record(sample, None);
            return Ok(Flow::Open);
        };

        let format = pipeline.stream_format();

        self.announce(format, negotiated.configured, links)?;

        let origin = Origin {
            captured_micros,
            suspensions: self.suspensions,
            stacked: format.and_then(StreamFormat::stacked),
            output: pipeline.last_output(),
        };

        match self.forward(encoded, origin, links) {
            Forwarded::Sent(number) => record(sample, Some(number)),
            Forwarded::Dropped => record(sample, None),
            Forwarded::Closed => return Ok(Flow::Closed),
        }

        Ok(Flow::Open)
    }

    fn request_keyframe(&mut self, frame: u32, counters: &Counters) {
        counters.keyframe_requests.increment();
        if self.keyframe_follows(frame) {
            counters.keyframe_requests_ignored.increment();
        } else {
            self.force_keyframe = true;
        }
    }

    fn resize(&mut self, pipeline: &mut dyn VideoPipeline, size: StreamSize, links: &EncodeLinks) {
        if !pipeline.resize(size) {
            return;
        }

        let proven = *self.proven_size.get_or_insert(self.size);

        self.size = size;

        if proven == size {
            self.proven_size = None;
        }

        self.force_keyframe = true;
        self.hold_retained(links);
    }

    fn hold_retained(&mut self, links: &EncodeLinks) {
        if self.held.is_none() {
            self.held = links.feed.take_retained().map(|picture| Captured {
                picture,
                captured_micros: links.shared.clock.micros(),
            });
        }
    }

    fn encode_captured(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        captured: Captured,
        links: &EncodeLinks,
    ) -> Result<(Option<EncodedFrame>, u64), HostError> {
        let Captured {
            picture,
            captured_micros,
        } = captured;

        drop(links.feed.take_retained());

        let encoded = self.encode_trying_size(pipeline, &picture, links)?;

        self.last_input = Some((picture.timestamp(), Instant::now()));
        links.feed.retain(picture);

        Ok((encoded, captured_micros))
    }

    fn encode_noting_import(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        picture: &Picture,
        keyframe: bool,
        links: &EncodeLinks,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let encoded = encode_picture(pipeline, picture, keyframe);
        let notices = pipeline.take_notices();

        let import_failed = matches!(encoded, Ok(None)) && notices.dmabuf_import_failures > 0;

        record_notices(notices, &links.shared.counters);

        self.retained_retry = import_failed.then(|| {
            RetainedRetry::after(
                self.retained_retry,
                links.quiet_before_resend(),
                Instant::now(),
            )
        });

        if import_failed {
            self.resend_dropped_at = None;
        }

        encoded
    }

    fn encode_trying_size(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        picture: &Picture,
        links: &EncodeLinks,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let proven = match self.encode_noting_import(pipeline, picture, self.force_keyframe, links)
        {
            Ok(Some(encoded)) => {
                self.proven_size = None;
                return Ok(Some(encoded));
            }

            Ok(None) => return Ok(None),
            Err(error) => self.proven_size.take().ok_or(error)?,
        };
        let refused = std::mem::replace(&mut self.size, proven);

        pipeline.resize(proven);
        links.shared.counters.resolution_rejections.increment();

        if let StreamSize::Requested(requested) = refused {
            links.outbox.reject_resolution(requested)?;
        }

        self.force_keyframe = true;

        self.encode_noting_import(pipeline, picture, true, links)
    }

    fn announce(
        &mut self,
        format: Option<StreamFormat>,
        configured: CodecFormat,
        links: &EncodeLinks,
    ) -> Result<(), HostError> {
        let Some(format) = format.filter(|format| self.announced != Some(*format)) else {
            return Ok(());
        };

        self.generation = self.generation.wrapping_add(1);
        self.announced = Some(format);
        links.shared.negotiation.carry(format.packing);
        links
            .outbox
            .announce(format.describe(self.generation, configured))
    }

    fn acknowledge(&self, pipeline: &mut dyn VideoPipeline, frame: u32, counters: &Counters) {
        counters.frame_acks.increment();

        if let Some(output) = self.references.output_of(frame) {
            pipeline.acknowledge(output);
        }
    }

    fn recover(
        &mut self,
        pipeline: &mut dyn VideoPipeline,
        request: RecoveryRequest,
        counters: &Counters,
    ) {
        counters.recovery_requests.increment();

        if self.refresh_follows(request.frame) {
            counters.recovery_requests_ignored.increment();
            return;
        }

        if self.force_keyframe || self.recovering.is_some() {
            return;
        }

        let reference = self
            .references
            .output_of(request.last_good)
            .filter(|_| !self.keyframe_follows(request.last_good))
            .and_then(|last_good| match pipeline.recover(last_good) {
                PipelineRecovery::Reference(output) => self.references.number_of(output),
                PipelineRecovery::Keyframe => None,
            })
            .filter(|&number| request.last_good.wrapping_sub(number).cast_signed() >= 0);

        match reference {
            Some(number) => self.recovering = Some(number),
            None => self.force_keyframe = true,
        }
    }

    fn keyframe_follows(&self, frame: u32) -> bool {
        follows(self.last_keyframe, frame)
    }

    fn refresh_follows(&self, frame: u32) -> bool {
        follows(self.last_refresh, frame)
    }

    fn repeat_timestamp(&self) -> Timestamp {
        self.last_input.map_or(Timestamp::ZERO, |(timestamp, at)| {
            let elapsed = u64::try_from(at.elapsed().as_micros()).unwrap_or(u64::MAX);
            Timestamp::from_micros(timestamp.as_micros().saturating_add(elapsed))
        })
    }

    fn forward(&mut self, frame: EncodedFrame, origin: Origin, links: &EncodeLinks) -> Forwarded {
        let Origin {
            captured_micros,
            suspensions,
            stacked,
            output,
        } = origin;
        let number = self.next_number;
        let keyframe = frame.keyframe;
        let recovers_from = self.recovering.filter(|_| !keyframe);

        match links.output.try_send(Outgoing {
            number,
            captured_micros,
            recovers_from,
            stacked,
            suspensions,
            frame,
        }) {
            Ok(()) => {
                self.next_number = number.wrapping_add(1);
                self.force_keyframe = false;
                self.recovering = None;
                self.resend_dropped_at = None;

                if keyframe {
                    self.last_keyframe = Some(number);
                }

                if keyframe || recovers_from.is_some() {
                    self.last_refresh = Some(number);
                }

                if recovers_from.is_some() {
                    links.shared.counters.reference_recoveries.increment();
                }

                if let Some(output) = output {
                    self.references.record(number, output);
                }

                links.shared.counters.frames_encoded.increment();
                Forwarded::Sent(number)
            }

            Err(TrySendError::Full(_)) => {
                links.shared.counters.frames_dropped.increment();
                self.force_keyframe = true;
                self.recovering = None;
                self.resend_dropped_at = Some(Instant::now() + links.quiet_before_resend());
                Forwarded::Dropped
            }

            Err(TrySendError::Disconnected(_)) => Forwarded::Closed,
        }
    }
}

fn plan_sample(
    pipeline: &mut dyn VideoPipeline,
    sampler: &mut QualitySampler,
    links: &EncodeLinks,
) -> bool {
    let planned = sampler.plan(links.shared.quality_requested(), Instant::now());

    if let Some(kind) = planned {
        pipeline.sample_next(kind);
    }

    planned.is_some()
}

fn encode_picture(
    pipeline: &mut dyn VideoPipeline,
    picture: &Picture,
    keyframe: bool,
) -> Result<Option<EncodedFrame>, HostError> {
    match picture {
        Picture::Single(frame) => pipeline.encode(frame, keyframe),
        Picture::Composite(composite) => pipeline.encode_composite(composite, keyframe),
    }
}

fn follows(refresh: Option<u32>, frame: u32) -> bool {
    refresh.is_some_and(|refresh| refresh.wrapping_sub(frame).cast_signed() > 0)
}

#[cfg(test)]
mod tests {
    use rusplay_capture::{DrmFourcc, Frame, FrameBuffer};
    use rusplay_core::ColorSpace;
    use rusplay_encode::OutputIndex;

    use super::*;

    fn output(index: u64) -> OutputRef {
        OutputRef {
            epoch: 1,
            index: OutputIndex(index),
        }
    }

    const OFFERED: Resolution = Resolution::new(1280, 720);
    const STALE: Resolution = Resolution::new(1920, 1080);
    const TIMEOUT: Duration = Duration::from_millis(500);
    const MS: Duration = Duration::from_millis(1);

    fn captured(resolution: Resolution) -> Captured {
        Captured {
            picture: Picture::single(Frame {
                resolution,
                format: DrmFourcc::from_code(*b"XR24"),
                color: ColorSpace::default(),
                timestamp: Timestamp::ZERO,
                buffer: FrameBuffer::Shm {
                    data: vec![0; 4].into(),
                    stride: 4,
                },
            }),
            captured_micros: 0,
        }
    }

    #[test]
    fn nothing_is_held_without_an_offered_size_or_with_a_zero_timeout() {
        let now = Instant::now();

        assert_eq!(FirstFrameHold::default().judge(STALE, now), Held::Encode);
        assert_eq!(
            FirstFrameHold::new(None, TIMEOUT).judge(STALE, now),
            Held::Encode
        );
        assert_eq!(
            FirstFrameHold::new(Some(OFFERED), Duration::ZERO).judge(STALE, now),
            Held::Encode
        );
    }

    #[test]
    fn a_frame_of_the_offered_size_releases_the_hold_at_once_and_for_good() {
        let now = Instant::now();
        let mut hold = FirstFrameHold::new(Some(OFFERED), TIMEOUT);

        let stale = hold.judge(STALE, now);
        let offered = hold.judge(OFFERED, now + 80 * MS);
        let later_stale = hold.judge(STALE, now + 90 * MS);

        assert_eq!(stale, Held::Wait);
        assert_eq!(offered, Held::Encode);
        assert_eq!(later_stale, Held::Encode);
        assert_eq!(hold.deadline(), None);
    }

    #[test]
    fn the_timeout_counts_from_the_first_stale_frame_and_then_releases_whatever_arrived() {
        let now = Instant::now();
        let mut hold = FirstFrameHold::new(Some(OFFERED), TIMEOUT);

        let first = hold.judge(STALE, now);
        let deadline = hold.deadline();
        let before = hold.judge(STALE, now + 499 * MS);
        let after = hold.judge(STALE, now + 500 * MS);

        assert_eq!(first, Held::Wait);
        assert_eq!(deadline, Some(now + TIMEOUT));
        assert_eq!(before, Held::Wait);
        assert_eq!(after, Held::Encode);
        assert_eq!(hold.deadline(), None);
    }

    #[test]
    fn the_stage_waits_no_longer_than_the_deadline_and_idles_normally_otherwise() {
        let now = Instant::now();
        let mut stage = EncodeStage::holding_first_frame(FirstFrameHold::new(
            Some(OFFERED),
            Duration::from_millis(5),
        ));

        let idle = stage.wait_timeout(now);

        stage.hold.judge(STALE, now);
        stage.held = Some(captured(STALE));

        let near = stage.wait_timeout(now);
        let overdue = stage.wait_timeout(now + 50 * MS);

        assert_eq!(idle, IDLE_WAKE);
        assert_eq!(near, Duration::from_millis(5));
        assert_eq!(overdue, Duration::ZERO);
    }

    #[test]
    fn the_stage_waits_no_longer_than_the_resend_of_a_dropped_frame() {
        let now = Instant::now();
        let stage = EncodeStage {
            resend_dropped_at: Some(now + 5 * MS),
            ..EncodeStage::default()
        };

        assert_eq!(stage.wait_timeout(now), 5 * MS);
        assert_eq!(stage.wait_timeout(now + 6 * MS), Duration::ZERO);
    }

    #[test]
    fn a_dropped_frame_forces_one_keyframe_once_its_quiet_time_is_over() {
        let now = Instant::now();
        let mailbox = Mailbox::new();
        let mut stage = EncodeStage {
            resend_dropped_at: Some(now + 5 * MS),
            ..EncodeStage::default()
        };

        let mut forced_at = |at: Duration| {
            stage.resend_dropped_when_due(&mailbox, now + at);
            matches!(
                mailbox.wait(Duration::ZERO),
                Waited::Delivered(Delivery {
                    frame: None,
                    keyframe_forced: true,
                    ..
                })
            )
        };

        mailbox.start();

        let early = forced_at(4 * MS);
        let due = forced_at(5 * MS);
        let again = forced_at(6 * MS);

        assert!(!early);
        assert!(due);
        assert!(!again);
    }

    #[test]
    fn a_failing_import_is_retried_ever_more_slowly_up_to_a_limit() {
        let now = Instant::now();
        let mut retry = None;

        let delays: Vec<Duration> = (0..6)
            .map(|_| {
                let next = RetainedRetry::after(retry, 33 * MS, now);

                retry = Some(next);
                next.due.unwrap() - now
            })
            .collect();
        let slow = RetainedRetry::after(None, 2_000 * MS, now);
        let slow_again = RetainedRetry::after(Some(slow), 2_000 * MS, now);

        assert_eq!(delays, [33, 66, 132, 250, 250, 250].map(|ms| ms * MS));
        assert_eq!(slow.delay, 2_000 * MS);
        assert_eq!(slow_again.delay, 2_000 * MS);
    }

    #[test]
    fn a_failed_import_asks_for_the_retained_picture_once_when_its_retry_is_due() {
        let now = Instant::now();
        let mailbox = Mailbox::new();
        let mut stage = EncodeStage {
            force_keyframe: true,
            retained_retry: Some(RetainedRetry::after(None, 5 * MS, now)),
            ..EncodeStage::default()
        };

        let waits = [Duration::ZERO, 6 * MS].map(|at| stage.wait_timeout(now + at));
        let mut asked_at = |at: Duration| {
            stage.retry_retained_when_due(&mailbox, now + at);
            matches!(
                mailbox.wait(Duration::ZERO),
                Waited::Delivered(Delivery {
                    frame: None,
                    encode_retained: true,
                    ..
                })
            )
        };

        mailbox.start();

        let early = asked_at(4 * MS);
        let due = asked_at(5 * MS);
        let again = asked_at(6 * MS);

        assert_eq!(waits, [5 * MS, Duration::ZERO]);
        assert!(!early);
        assert!(due);
        assert!(!again);
        assert_eq!(stage.wait_timeout(now + 6 * MS), IDLE_WAKE);
        assert!(!stage.repeat_wanted());
    }

    #[test]
    fn a_request_for_a_frame_before_the_last_keyframe_is_already_answered() {
        let stage = EncodeStage {
            last_keyframe: Some(10),
            ..EncodeStage::default()
        };

        assert!(stage.keyframe_follows(9));
        assert!(!stage.keyframe_follows(10));
        assert!(!stage.keyframe_follows(11));
        assert!(!EncodeStage::default().keyframe_follows(0));
    }

    #[test]
    fn a_recovery_request_before_the_last_refresh_is_already_answered() {
        let stage = EncodeStage {
            last_refresh: Some(20),
            ..EncodeStage::default()
        };

        assert!(stage.refresh_follows(19));
        assert!(!stage.refresh_follows(20));
    }

    #[test]
    fn references_map_frame_numbers_to_outputs_both_ways() {
        let mut references = References::default();

        references.record(u32::MAX, output(7));
        references.record(0, output(8));

        assert_eq!(references.output_of(0), Some(output(8)));
        assert_eq!(references.number_of(output(7)), Some(u32::MAX));
        assert_eq!(references.output_of(1), None);
    }

    #[test]
    fn the_reference_history_forgets_the_oldest_frame() {
        let mut references = References::default();

        for number in 0..=u32::try_from(REFERENCE_HISTORY).unwrap() {
            references.record(number, output(u64::from(number)));
        }

        assert_eq!(references.output_of(0), None);
        assert_eq!(references.output_of(1), Some(output(1)));
    }
}
