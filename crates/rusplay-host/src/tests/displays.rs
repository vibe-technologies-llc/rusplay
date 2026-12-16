use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use rusplay_capture::{
    CaptureError, DrmFourcc, Frame, FrameBuffer, Received, Signal, Subscriber, latest,
};
use rusplay_config::InitialDisplay;
use rusplay_core::{ColorSpace, Resolution, Timestamp};
use rusplay_protocol::{ControlMessage, DisplaySelection, HostDisplays};

use super::{
    AtomicU32, FRAME_SIZE, Fixture, REQUESTED, SOURCE_INTERVAL, TestClient, fake_factory,
    host_config, latest_size, pin, stream_started,
};
use crate::{
    CaptureFeed, FrameSource, displays::DisplayEntry, picture::Composite, tuning::TuningRefusals,
};

const LEFT_FILL: u8 = 10;
const RIGHT_FILL: u8 = 200;

pub(super) fn composite_fill(composite: &Composite) -> u8 {
    composite
        .frames
        .iter()
        .filter_map(|placed| match &placed.frame.buffer {
            FrameBuffer::Shm { data, .. } => data.first().copied(),
            _ => None,
        })
        .fold(0, u8::wrapping_add)
}

struct PublishedSource {
    frames: Subscriber<Frame>,
    stop: Arc<AtomicBool>,
}

impl PublishedSource {
    fn spawn(fill: u8) -> Self {
        let (publisher, frames) = latest();
        let stop = Arc::new(AtomicBool::new(false));
        let started = stream_started();
        let stopping = Arc::clone(&stop);

        thread::spawn(move || {
            let mut produced = 0u64;

            while !stopping.load(Ordering::Acquire) {
                thread::sleep(SOURCE_INTERVAL);

                if !started.load(Ordering::Acquire) {
                    continue;
                }

                produced += 1;
                publisher.replace(Frame {
                    resolution: FRAME_SIZE,
                    format: DrmFourcc::from_code(*b"XR24"),
                    color: ColorSpace::default(),
                    timestamp: Timestamp::from_micros(produced * 10_000),
                    buffer: FrameBuffer::Shm {
                        data: vec![fill; (FRAME_SIZE.width * 4 * FRAME_SIZE.height) as usize]
                            .into(),
                        stride: FRAME_SIZE.width * 4,
                    },
                });
            }
        });

        Self { frames, stop }
    }
}

impl Drop for PublishedSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl FrameSource for PublishedSource {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        match self.frames.recv_timeout(timeout) {
            Received::Value(frame) => Ok(Some(frame)),
            Received::Empty => Ok(None),
            Received::Closed => Err(CaptureError::StreamEnded),
        }
    }

    fn signal_frames(&self, signal: &Signal) -> bool {
        self.frames.notify(signal.clone());
        true
    }
}

fn two_displays() -> Arc<CaptureFeed> {
    let entry = |x| DisplayEntry {
        size: Some(FRAME_SIZE),
        position: Some((x, 0)),
        mapping_id: None,
    };

    CaptureFeed::with_displays(
        vec![
            (
                entry(0),
                Box::new(PublishedSource::spawn(LEFT_FILL)) as Box<dyn FrameSource>,
            ),
            (
                entry(i32::try_from(FRAME_SIZE.width).unwrap()),
                Box::new(PublishedSource::spawn(RIGHT_FILL)),
            ),
        ],
        InitialDisplay::First,
        TuningRefusals::default(),
    )
}

fn lists(client: &TestClient) -> Vec<HostDisplays> {
    client
        .messages
        .iter()
        .filter_map(|message| match message {
            ControlMessage::DisplayList(list) => Some(*list),
            _ => None,
        })
        .collect()
}

fn listed(client: &TestClient, active: DisplaySelection) -> bool {
    lists(client)
        .last()
        .is_some_and(|list| list.active() == active)
}

fn first_frame_after(client: &TestClient, from: usize, fill: u8) -> Option<bool> {
    client.frames[from..]
        .iter()
        .find(|frame| frame.fill == fill)
        .map(|frame| frame.keyframe)
}

#[test]
fn a_client_switches_between_host_displays_and_all_of_them_live() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), two_displays(), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let first = client.pump_until(|client| {
        listed(client, DisplaySelection::One(0))
            && first_frame_after(client, 0, LEFT_FILL).is_some()
    });
    let list = lists(&client)[0];

    client.send(ControlMessage::SelectDisplay(DisplaySelection::One(1)));

    let switched_at = client.frames.len();
    let second = client.pump_until(|client| {
        listed(client, DisplaySelection::One(1))
            && first_frame_after(client, switched_at, RIGHT_FILL).is_some()
    });
    let right_keyframe = first_frame_after(&client, switched_at, RIGHT_FILL);

    client.send(ControlMessage::SelectDisplay(DisplaySelection::All));

    let all_at = client.frames.len();
    let both = LEFT_FILL.wrapping_add(RIGHT_FILL);

    let all = client.pump_until(|client| {
        listed(client, DisplaySelection::All) && first_frame_after(client, all_at, both).is_some()
    });
    let lists_before_refusal = lists(&client).len();

    client.send(ControlMessage::SelectDisplay(DisplaySelection::One(5)));

    let refused = client.pump_until(|client| lists(client).len() > lists_before_refusal);
    let stats = stream.stats();

    stream.stop().unwrap();

    assert!(first && second && all && refused);
    assert_eq!(list.displays().len(), 2);
    assert_eq!(list.displays()[0].resolution, FRAME_SIZE);
    assert_eq!(
        list.displays()[1].position,
        Some((i32::try_from(FRAME_SIZE.width).unwrap(), 0))
    );
    assert_eq!(right_keyframe, Some(true));
    assert_eq!(first_frame_after(&client, all_at, both), Some(true));
    assert_eq!(
        lists(&client).last().map(HostDisplays::active),
        Some(DisplaySelection::All)
    );
    assert_eq!(stats.display_switches, 2);
    assert_eq!(stats.display_selections_refused, 1);
}

#[test]
fn a_requested_resolution_scales_the_composite_and_native_follows_the_canvas() {
    let canvas = Resolution::new(FRAME_SIZE.width * 2, FRAME_SIZE.height);
    let both = LEFT_FILL.wrapping_add(RIGHT_FILL);
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), two_displays(), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let first = client.pump_until(|client| first_frame_after(client, 0, LEFT_FILL).is_some());

    client.send(ControlMessage::RequestResolution(Some(REQUESTED)));

    let requested = client.pump_until(|client| latest_size(client) == Some(REQUESTED));

    client.send(ControlMessage::SelectDisplay(DisplaySelection::All));

    let all_at = client.frames.len();
    let all = client.pump_until(|client| {
        listed(client, DisplaySelection::All) && first_frame_after(client, all_at, both).is_some()
    });
    let size_in_all = latest_size(&client);

    client.send(ControlMessage::RequestResolution(None));

    let native = client.pump_until(|client| latest_size(client) == Some(canvas));

    client.send(ControlMessage::SelectDisplay(DisplaySelection::One(1)));

    let single = client.pump_until(|client| latest_size(client) == Some(FRAME_SIZE));

    stream.stop().unwrap();

    assert!(first && requested && all && native && single);
    assert_eq!(size_in_all, Some(REQUESTED));
    assert_eq!(first_frame_after(&client, all_at, both), Some(true));
}

#[test]
fn a_single_display_host_sends_no_display_list() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), super::feed(20), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let streamed = client.pump_until(|client| client.frames.len() >= 3);

    client.send(ControlMessage::SelectDisplay(DisplaySelection::All));

    let quiet = client.pump(Duration::from_millis(200), |_| false);
    let stats = stream.stats();

    stream.stop().unwrap();

    assert!(streamed);
    assert!(!quiet);
    assert_eq!(lists(&client).len(), 0);
    assert_eq!(stats.display_selections_refused, 1);
}

#[test]
fn a_composite_canvas_follows_the_layout() {
    let canvas = Resolution::new(FRAME_SIZE.width * 2, FRAME_SIZE.height);

    let displays = two_displays();
    let placements = displays.displays().placements(&[FRAME_SIZE, FRAME_SIZE]);
    let layout = crate::displays::lay_out(&placements);

    assert_eq!(layout.canvas, canvas);
    assert_eq!(layout.origins, [(0, 0), (FRAME_SIZE.width, 0)]);
}
