use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rusplay_capture::{DrmFourcc, Frame, FrameBuffer};
use rusplay_core::{
    Codec, CodecFormat, ColorSpace, FormatOffer, FormatSet, FrameRate, PixelFormat, Timestamp,
};
use rusplay_net::{ControlChannel, ControlConfig, Transport, TransportOptions};

use super::{Conversions, FRAME_SIZE, FakePipeline, LOCALHOST, POLL, WAIT, feed, network};
use crate::{
    HostError,
    capture::Captured,
    encode::{self, EncodeLinks, Outgoing, PipelineFactory, QualityTiming},
    negotiate::NegotiatedFormat,
    outbox::ControlOutbox,
    picture::Picture,
    pipeline::VideoPipeline,
    session::SEND_QUEUE_FRAMES,
    shared::Shared,
};

const FAST: FrameRate = FrameRate::integer(1_000);
const ONE_PER_SECOND: FrameRate = FrameRate::integer(1);
const QUIET_CHECK: Duration = Duration::from_millis(100);
const PAST_THE_SLOW_QUIET_TIME: Duration = Duration::from_millis(2_200);

struct ImportingFactory {
    imports_to_fail: Arc<AtomicU32>,
    conversions: Option<Conversions>,
}

impl PipelineFactory for ImportingFactory {
    fn encodable(&mut self) -> Result<FormatOffer, HostError> {
        Ok(FormatSet::ALL.into())
    }

    fn build(
        self: Box<Self>,
        format: NegotiatedFormat,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        Ok(Box::new(FakePipeline {
            imports_to_fail: self.imports_to_fail,
            conversions: self.conversions,
            ..FakePipeline::new(format.chosen, None, Arc::default())
        }))
    }
}

struct StalledSender {
    shared: Arc<Shared>,
    queue: Receiver<Outgoing>,
    imports_to_fail: Arc<AtomicU32>,
    stage: JoinHandle<Result<(), HostError>>,
}

impl StalledSender {
    fn start(frame_rate: FrameRate) -> Self {
        Self::start_with(frame_rate, None)
    }

    fn start_with(frame_rate: FrameRate, conversions: Option<Conversions>) -> Self {
        let network = network();
        let address = SocketAddr::new(LOCALHOST, 0);

        let transport =
            Arc::new(Transport::bind(address, TransportOptions::from(&network)).unwrap());
        let shared = Arc::new(Shared::new(transport.local_addr().unwrap()));
        let format = CodecFormat::new(Codec::Av1, PixelFormat::default());
        let (output, queue) = mpsc::sync_channel(SEND_QUEUE_FRAMES);

        let links = EncodeLinks {
            first_frame_timeout: Duration::ZERO,
            quality: QualityTiming {
                interval_ms: 0,
                frame_rate,
            },
            shared: Arc::clone(&shared),
            feed: feed(0),
            output,
            outbox: Arc::new(ControlOutbox::new(
                ControlChannel::new(ControlConfig::from(&network)),
                transport,
                Arc::clone(&shared.client),
            )),
        };

        shared.negotiation.agree(NegotiatedFormat {
            configured: format,
            chosen: format,
            packed: None,
        });
        shared.mailbox.start();

        let imports_to_fail = Arc::new(AtomicU32::new(0));
        let factory = Box::new(ImportingFactory {
            imports_to_fail: Arc::clone(&imports_to_fail),
            conversions,
        });

        Self {
            shared,
            queue,
            imports_to_fail,
            stage: thread::spawn(move || encode::run(factory, &links)),
        }
    }

    fn capture(&self, fill: u8) {
        let stride = FRAME_SIZE.width * 4;
        let frame = Frame {
            resolution: FRAME_SIZE,
            format: DrmFourcc::from_code(*b"XR24"),
            color: ColorSpace::default(),
            timestamp: Timestamp::ZERO,
            buffer: FrameBuffer::Shm {
                data: vec![fill; (stride * FRAME_SIZE.height) as usize].into(),
                stride,
            },
        };

        self.shared
            .mailbox
            .put(Captured {
                picture: Picture::single(frame),
                captured_micros: 0,
            })
            .unwrap();
    }

    fn wait_for(&self, done: impl Fn(&Shared) -> bool) {
        let deadline = Instant::now() + WAIT;

        while !done(&self.shared) {
            assert!(Instant::now() < deadline);

            thread::sleep(POLL);
        }
    }

    fn drop_a_frame_behind_a_queued_one(&self, queued: u8, dropped: u8) {
        self.capture(queued);
        self.wait_for(|shared| shared.counters.snapshot().frames_encoded == 1);
        self.capture(dropped);
        self.wait_for(|shared| shared.counters.snapshot().frames_dropped >= 1);
    }

    fn capture_failing_imports(&self, fill: u8, imports: u32) {
        let failed = self.shared.counters.snapshot().dmabuf_import_failures;

        self.imports_to_fail.store(imports, Ordering::Release);
        self.capture(fill);
        self.wait_for(|shared| shared.counters.snapshot().dmabuf_import_failures > failed);
    }

    fn take(&self) -> Sent {
        Sent::from(self.queue.recv_timeout(WAIT).unwrap())
    }

    fn stop(self) {
        self.shared.stop();
        self.stage.join().unwrap().unwrap();
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Sent {
    number: u32,
    keyframe: bool,
    fill: u8,
    suspensions: u32,
}

impl From<Outgoing> for Sent {
    fn from(outgoing: Outgoing) -> Self {
        Self {
            number: outgoing.number,
            keyframe: outgoing.frame.keyframe,
            fill: outgoing.frame.data[0],
            suspensions: outgoing.suspensions,
        }
    }
}

#[test]
fn the_last_frame_before_a_static_screen_is_sent_even_when_the_queue_was_full() {
    let host = StalledSender::start(FAST);

    host.drop_a_frame_behind_a_queued_one(1, 2);

    let queued = host.take();
    let resent = host.take();
    let more = host.queue.recv_timeout(QUIET_CHECK);

    assert_eq!(
        queued,
        Sent {
            number: 0,
            keyframe: true,
            fill: 1,
            suspensions: 0,
        }
    );
    assert_eq!(
        resent,
        Sent {
            number: 1,
            keyframe: true,
            fill: 2,
            suspensions: 0,
        }
    );
    assert!(matches!(more, Err(RecvTimeoutError::Timeout)));

    host.stop();
}

#[test]
fn a_newer_capture_replaces_the_dropped_frame_instead_of_following_it() {
    let host = StalledSender::start(ONE_PER_SECOND);

    host.drop_a_frame_behind_a_queued_one(1, 2);

    let queued = host.take();

    host.capture(3);

    let newer = host.take();

    assert_eq!(queued.fill, 1);
    assert_eq!(
        newer,
        Sent {
            number: 1,
            keyframe: true,
            fill: 3,
            suspensions: 0,
        }
    );
    assert_eq!(host.shared.counters.snapshot().frames_repeated, 0);

    host.stop();
}

#[test]
fn a_dropped_frame_is_not_sent_to_a_new_client_before_its_stream_starts() {
    let host = StalledSender::start(ONE_PER_SECOND);

    host.drop_a_frame_behind_a_queued_one(1, 2);
    host.shared.mailbox.suspend();

    let queued = host.take();
    let before = host.queue.recv_timeout(PAST_THE_SLOW_QUIET_TIME);

    host.shared.mailbox.start();

    let after = host.take();

    assert_eq!(queued.suspensions, 0);
    assert!(matches!(before, Err(RecvTimeoutError::Timeout)));
    assert_eq!(
        after,
        Sent {
            number: 1,
            keyframe: true,
            fill: 2,
            suspensions: 1,
        }
    );

    host.stop();
}

#[test]
fn the_last_frame_before_a_static_screen_is_sent_even_when_its_import_failed() {
    let host = StalledSender::start(FAST);

    host.capture(1);

    let first = host.take();

    host.capture_failing_imports(2, 3);

    let retried = host.take();
    let more = host.queue.recv_timeout(QUIET_CHECK);
    let stats = host.shared.counters.snapshot();

    assert_eq!(first.fill, 1);
    assert_eq!(
        retried,
        Sent {
            number: 1,
            keyframe: false,
            fill: 2,
            suspensions: 0,
        }
    );
    assert!(matches!(more, Err(RecvTimeoutError::Timeout)));
    assert_eq!(stats.dmabuf_import_failures, 3);
    assert_eq!(stats.frames_repeated, 0);

    host.stop();
}

#[test]
fn the_first_frame_of_a_stream_is_sent_even_when_its_import_failed() {
    let host = StalledSender::start(FAST);

    host.capture_failing_imports(1, 1);

    let first = host.take();

    assert_eq!(
        first,
        Sent {
            number: 0,
            keyframe: true,
            fill: 1,
            suspensions: 0,
        }
    );

    host.stop();
}

#[test]
fn a_newer_capture_replaces_the_frame_that_failed_to_import() {
    let host = StalledSender::start(ONE_PER_SECOND);

    host.capture_failing_imports(1, 1);
    host.capture(2);

    let newer = host.take();
    let more = host.queue.recv_timeout(PAST_THE_SLOW_QUIET_TIME);

    assert_eq!(newer.number, 0);
    assert_eq!(newer.fill, 2);
    assert!(matches!(more, Err(RecvTimeoutError::Timeout)));

    host.stop();
}

#[test]
fn a_keyframe_request_is_answered_with_the_failed_frame_and_not_an_older_one() {
    let host = StalledSender::start(ONE_PER_SECOND);

    host.capture(1);

    let first = host.take();

    host.capture_failing_imports(2, 1);
    host.shared.mailbox.request_keyframe(first.number);

    let answer = host.take();

    assert_eq!(
        answer,
        Sent {
            number: 1,
            keyframe: true,
            fill: 2,
            suspensions: 0,
        }
    );
    assert_eq!(host.shared.counters.snapshot().frames_repeated, 0);

    host.stop();
}

#[test]
fn a_dropped_frame_is_not_repeated_ahead_of_a_newer_one_that_failed_to_import() {
    let host = StalledSender::start(ONE_PER_SECOND);

    host.drop_a_frame_behind_a_queued_one(1, 2);
    host.capture_failing_imports(3, 1);

    let queued = host.take();
    let retried = host.take();

    assert_eq!(queued.fill, 1);
    assert_eq!(
        retried,
        Sent {
            number: 1,
            keyframe: true,
            fill: 3,
            suspensions: 0,
        }
    );
    assert_eq!(host.shared.counters.snapshot().frames_repeated, 0);

    host.stop();
}

#[test]
fn a_frame_that_failed_to_import_waits_for_a_new_client_to_start() {
    let host = StalledSender::start(ONE_PER_SECOND);

    host.capture(1);

    let first = host.take();

    host.capture_failing_imports(2, 1);
    host.shared.mailbox.suspend();

    let before = host.queue.recv_timeout(PAST_THE_SLOW_QUIET_TIME);

    host.shared.mailbox.start();

    let after = host.take();

    assert_eq!(first.suspensions, 0);
    assert!(matches!(before, Err(RecvTimeoutError::Timeout)));
    assert_eq!(
        after,
        Sent {
            number: 1,
            keyframe: true,
            fill: 2,
            suspensions: 1,
        }
    );

    host.stop();
}

#[test]
fn frames_keep_being_taken_while_an_earlier_one_is_still_converting() {
    let conversions = Conversions::default();
    let host = StalledSender::start_with(FAST, Some(conversions.clone()));

    host.capture(1);

    let first = host.take();

    for fill in [2, 3] {
        host.capture(fill);
        host.wait_for(|_| conversions.begun() == u32::from(fill) - 1);
    }

    let encoded_while_converting = host.shared.counters.snapshot().frames_encoded;

    host.shared.mailbox.force_keyframe();
    thread::sleep(QUIET_CHECK);
    conversions.complete(2);

    let later = [host.take(), host.take()];

    assert_eq!(first.fill, 1);
    assert_eq!(encoded_while_converting, 1);
    assert_eq!(later.each_ref().map(|sent| sent.fill), [2, 3]);
    assert_eq!(later.each_ref().map(|sent| sent.keyframe), [true, false]);

    host.stop();
}

#[test]
fn a_session_stops_while_a_frame_is_still_converting() {
    let conversions = Conversions::default();
    let host = StalledSender::start_with(FAST, Some(conversions.clone()));

    host.capture(1);
    host.take();
    host.capture(2);
    host.wait_for(|_| conversions.begun() == 1);

    host.stop();
}
