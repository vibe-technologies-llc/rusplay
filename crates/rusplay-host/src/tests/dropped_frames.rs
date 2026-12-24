use std::{
    net::SocketAddr,
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rusplay_capture::{DrmFourcc, Frame, FrameBuffer};
use rusplay_core::{Codec, CodecFormat, ColorSpace, FrameRate, PixelFormat, Timestamp};
use rusplay_net::{ControlChannel, ControlConfig, Transport, TransportOptions};

use super::{FRAME_SIZE, LOCALHOST, POLL, WAIT, fake_factory, feed, network};
use crate::{
    HostError,
    capture::Captured,
    encode::{self, EncodeLinks, Outgoing, QualityTiming},
    negotiate::NegotiatedFormat,
    outbox::ControlOutbox,
    picture::Picture,
    session::SEND_QUEUE_FRAMES,
    shared::Shared,
};

const FAST: FrameRate = FrameRate::integer(1_000);
const ONE_PER_SECOND: FrameRate = FrameRate::integer(1);
const QUIET_CHECK: Duration = Duration::from_millis(100);

struct StalledSender {
    shared: Arc<Shared>,
    queue: Receiver<Outgoing>,
    stage: JoinHandle<Result<(), HostError>>,
}

impl StalledSender {
    fn start(frame_rate: FrameRate) -> Self {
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
        });
        shared.mailbox.start();

        Self {
            shared,
            queue,
            stage: thread::spawn(move || encode::run(fake_factory(&Arc::default()), &links)),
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
    let before = host.queue.recv_timeout(Duration::from_millis(2_200));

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
