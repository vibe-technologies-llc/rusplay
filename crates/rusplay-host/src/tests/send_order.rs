use std::{
    net::SocketAddr,
    sync::{
        Arc,
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rusplay_core::{Codec, EncodedFrame, Timestamp};
use rusplay_net::{FecScheme, Packetizer, Transport, TransportOptions};
use rusplay_protocol::{PacketHeader, StreamKind, VideoFrameHeader};

use super::{LOCALHOST, POLL, WAIT, network};
use crate::{
    HostError, HostStats,
    encode::Outgoing,
    send::{self, Pacing, SendLinks, SendOptions},
    session::SEND_QUEUE_FRAMES,
    shared::Shared,
};

const FEC: FecScheme = FecScheme::ReedSolomon {
    data_shards: 32,
    parity_shards: 4,
};
const FRAME_BYTES: [usize; 4] = [40, 6_000, 60_000, 160_000];
const SLOW_WINDOW: Pacing = Pacing {
    frame_interval: Duration::from_secs(2),
    window_percent: 100,
    bitrate_multiple: None,
    max_kbps: None,
};

struct SendingHost {
    shared: Arc<Shared>,
    client: Transport,
    queue: SyncSender<Outgoing>,
    stage: JoinHandle<Result<(), HostError>>,
}

impl SendingHost {
    fn start(pacing: Option<Pacing>) -> Self {
        let options = TransportOptions::from(&network());
        let address = SocketAddr::new(LOCALHOST, 0);

        let client = Transport::bind(address, options).unwrap();
        let transport = Arc::new(Transport::bind(address, options).unwrap());
        let shared = Arc::new(Shared::new(client.local_addr().unwrap()));
        let (queue, frames) = mpsc::sync_channel(SEND_QUEUE_FRAMES);

        let links = SendLinks {
            shared: Arc::clone(&shared),
            queue: frames,
            transport,
        };

        Self {
            shared,
            client,
            queue,
            stage: thread::spawn(move || send::run(SendOptions { fec: FEC, pacing }, &links)),
        }
    }

    fn receive(&self, count: usize) -> Vec<Vec<u8>> {
        let mut buffer = [0; 2_048];

        (0..count)
            .map(|_| {
                let (len, _) = self
                    .client
                    .recv_from_timeout(&mut buffer, WAIT)
                    .unwrap()
                    .unwrap();

                buffer[..len].to_vec()
            })
            .collect()
    }

    fn wait_for(&self, done: impl Fn(&HostStats) -> bool) -> HostStats {
        let deadline = Instant::now() + WAIT;

        loop {
            let stats = self.shared.counters.snapshot();

            if done(&stats) {
                return stats;
            }

            assert!(Instant::now() < deadline);

            thread::sleep(POLL);
        }
    }

    fn stop(self) {
        self.shared.stop();
        self.stage.join().unwrap().unwrap();
    }
}

fn outgoing(number: u32, bytes: usize) -> Outgoing {
    let data: Vec<u8> = (0..=u8::MAX).cycle().take(bytes).collect();

    Outgoing {
        number,
        captured_micros: u64::from(number) * 1_000,
        recovers_from: None,
        stacked: None,
        suspensions: 0,
        frame: EncodedFrame {
            codec: Codec::Av1,
            timestamp: Timestamp::ZERO,
            keyframe: number == 0,
            data: data.into(),
        },
    }
}

fn packetized(packetizer: &mut Packetizer, outgoing: &Outgoing) -> Vec<Vec<u8>> {
    let mut header = Vec::new();

    VideoFrameHeader {
        captured_micros: outgoing.captured_micros,
        recovers_from: outgoing.recovers_from,
        stacked: outgoing.stacked,
    }
    .write(&mut header);

    packetizer
        .packetize_prefixed(
            outgoing.number,
            outgoing.frame.keyframe,
            &header,
            &outgoing.frame.data,
        )
        .unwrap()
}

fn is_parity(datagram: &[u8]) -> bool {
    PacketHeader::read(datagram).unwrap().stream == StreamKind::Fec
}

#[test]
fn every_frame_leaves_as_its_data_and_then_its_parity_paced_or_not() {
    let paced = Pacing {
        frame_interval: Duration::from_millis(16),
        window_percent: 50,
        bitrate_multiple: None,
        max_kbps: None,
    };

    for pacing in [None, Some(paced)] {
        let host = SendingHost::start(pacing);
        let peer = host.client.local_addr().unwrap();

        let mut reference =
            Packetizer::new(StreamKind::Video, host.client.max_datagram_len(&peer), FEC).unwrap();
        let mut sent = 0;

        for (number, bytes) in (0..).zip(FRAME_BYTES) {
            let expected = packetized(&mut reference, &outgoing(number, bytes));

            host.queue.send(outgoing(number, bytes)).unwrap();

            let received = host.receive(expected.len());

            sent += expected.len() as u64;

            assert!(received.is_sorted_by_key(|datagram| is_parity(datagram)));
            assert!(is_parity(received.last().unwrap()));
            assert_eq!(received, expected);
        }

        let frames = FRAME_BYTES.len() as u64;
        let stats = host.wait_for(|stats| stats.frames_sent == frames);

        assert_eq!(stats.datagrams_sent, sent);
        assert_eq!(stats.keyframes_sent, 1);
        assert_eq!(stats.frames_dropped, 0);

        host.stop();
    }
}

#[test]
fn a_frame_abandoned_before_its_parity_counts_as_dropped() {
    let host = SendingHost::start(Some(SLOW_WINDOW));

    host.queue.send(outgoing(0, 400_000)).unwrap();

    let first = host.receive(1);

    host.shared.mailbox.suspend();

    let stats = host.wait_for(|stats| stats.frames_dropped == 1);
    let rest = host.receive(usize::try_from(stats.datagrams_sent).unwrap() - 1);

    assert!(!is_parity(&first[0]));
    assert!(!rest.iter().any(|datagram| is_parity(datagram)));
    assert_eq!(stats.frames_sent, 0);
    assert_eq!(stats.keyframes_sent, 0);

    host.stop();
}
