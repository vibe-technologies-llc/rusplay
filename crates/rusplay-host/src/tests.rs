mod clipboard;
mod displays;
mod dropped_frames;
mod input;
mod link_test;
mod media;
mod microphone;
mod packed_chroma;
#[cfg(target_os = "linux")]
mod priority;
mod send_order;
mod service;
mod virtual_output;

use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use rusplay_capture::{CaptureError, CursorUpdate, DrmFourcc, Frame, FrameBuffer, Subscriber};
use rusplay_config::{Config, NetworkConfig, RateControl, VaapiConfig, VideoEncoderConfig};
use rusplay_core::{
    BitDepth, ChromaSiting, ChromaSubsampling, Codec, CodecFormat, ColorSpace, EncodedFrame,
    FormatOffer, FormatSet, FrameRate, PackedChroma, PixelFormat, Resolution, SamplePicture,
    SamplePlane, Timestamp,
};
use rusplay_encode::{Backend, EncodeError, OutputIndex};
use rusplay_net::{
    ControlChannel, ControlConfig, ControlEvent, NetError, PairingTiming, PeerRecord, PeerStore,
    Pin, ReassembledFrame, Reassembler, ReassemblyEvent, ReassemblyLimits, ReconnectInitiator,
    ReconnectTiming, Transport, TransportOptions, pair_as_client, reconnect_as_client,
};
use rusplay_priority::{ThreadRole, ThreadTuning};
use rusplay_protocol::{
    ClientName, ControlMessage, CursorMessage, FecHeader, PacketFlags, PacketHeader,
    PairingRejection, ProtocolVersion, QualityUnavailableReason, ReconnectMessage,
    ReconnectRejection, StreamDescription, StreamKind, VideoFrameHeader,
};
use tempfile::TempDir;

use crate::{
    Admission, CaptureFeed, FrameSource, HostError, HostSession, HostStream, Stage,
    encode::PipelineFactory,
    negotiate::{NegotiatedFormat, packing_for},
    picture::Composite,
    pipeline::{
        Finished, OutputRef, PipelineNotices, PipelineRecovery, StreamFormat, StreamSize,
        VideoPipeline,
    },
    quality::{PictureSample, Sample, SampleKind},
};

const PIN: &str = "583014";
const CLIENT_NAME: &str = "test client";
const FRAME_SIZE: Resolution = Resolution::new(64, 32);
const RESIZED: Resolution = Resolution::new(96, 48);
const FRAME_BYTES: usize = 5_000;
const STATIC_AFTER: u32 = 3;
const SOURCE_INTERVAL: Duration = Duration::from_millis(10);
const CAPTURE_CAP_ABOVE_SOURCE_HZ: u32 = 1000;
const WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(2);
const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

thread_local! {
    static STREAM_STARTED: Arc<AtomicBool> = Arc::default();
}

fn stream_started() -> Arc<AtomicBool> {
    STREAM_STARTED.with(Arc::clone)
}

fn network() -> NetworkConfig {
    NetworkConfig {
        bind_address: LOCALHOST,
        port: 0,
        pairing_timeout_ms: 5_000,
        handshake_timeout_ms: 500,
        peer_timeout_ms: 800,
        keepalive_interval_ms: 100,
        ..NetworkConfig::default()
    }
}

#[cfg(target_os = "linux")]
pub(crate) const TEST_NICE: i8 = 7;
#[cfg(target_os = "linux")]
const NICE_FIELD_AFTER_COMM: usize = 16;

#[cfg(target_os = "linux")]
pub(crate) fn current_thread_nice() -> i32 {
    let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
    let after_comm = &stat[stat.rfind(')').unwrap() + 1..];

    after_comm
        .split_whitespace()
        .nth(NICE_FIELD_AFTER_COMM)
        .unwrap()
        .parse()
        .unwrap()
}

pub(crate) fn network_with_nice(nice: i8) -> NetworkConfig {
    NetworkConfig {
        frame_thread_nice: nice,
        ..network()
    }
}

pub(crate) fn refusals_of(network: &NetworkConfig, role: ThreadRole) -> u64 {
    let tuning = ThreadTuning::from_config(network);

    thread::spawn(move || tuning.apply(role).len() as u64)
        .join()
        .unwrap()
}

fn host_config() -> Config {
    let mut config = Config {
        network: network(),
        ..Config::default()
    };

    config.video.codec = rusplay_config::CodecChoice::pinned(Codec::Av1);
    config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(PixelFormat::default());
    config.video.frame_rate =
        rusplay_config::FrameRateChoice::Fixed(FrameRate::integer(CAPTURE_CAP_ABOVE_SOURCE_HZ));

    config
}

fn pin() -> Pin {
    Pin::parse(PIN).unwrap()
}

struct CountingSource {
    remaining: u32,
    produced: u32,
    resize_after: Option<u32>,
    cursor: Option<Subscriber<CursorUpdate>>,
    started: Arc<AtomicBool>,
}

impl FrameSource for CountingSource {
    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        self.cursor.clone()
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        if self.remaining == 0 || !self.started.load(Ordering::Acquire) {
            thread::sleep(timeout);
            return Ok(None);
        }

        thread::sleep(SOURCE_INTERVAL.min(timeout));
        self.remaining -= 1;
        self.produced += 1;

        let resolution = match self.resize_after {
            Some(after) if self.produced > after => RESIZED,
            _ => FRAME_SIZE,
        };
        let stride = resolution.width * 4;
        let fill = u8::try_from(self.produced % 256).unwrap();

        Ok(Some(Frame {
            resolution,
            format: DrmFourcc::from_code(*b"XR24"),
            color: ColorSpace::default(),
            timestamp: Timestamp::from_micros(u64::from(self.produced) * 10_000),
            buffer: FrameBuffer::Shm {
                data: vec![fill; (stride * resolution.height) as usize].into(),
                stride,
            },
        }))
    }
}

fn feed(frames: u32) -> Arc<CaptureFeed> {
    CaptureFeed::new(CountingSource {
        remaining: frames,
        produced: 0,
        resize_after: None,
        cursor: None,
        started: stream_started(),
    })
}

fn resizing_feed(frames: u32, after: u32) -> Arc<CaptureFeed> {
    CaptureFeed::new(CountingSource {
        remaining: frames,
        produced: 0,
        resize_after: Some(after),
        cursor: None,
        started: stream_started(),
    })
}

fn resizing_feed_with_cursor(
    frames: u32,
    after: u32,
    cursor: Subscriber<CursorUpdate>,
) -> Arc<CaptureFeed> {
    CaptureFeed::new(CountingSource {
        remaining: frames,
        produced: 0,
        resize_after: Some(after),
        cursor: Some(cursor),
        started: stream_started(),
    })
}

fn feed_with_cursor(frames: u32, cursor: Subscriber<CursorUpdate>) -> Arc<CaptureFeed> {
    CaptureFeed::new(CountingSource {
        remaining: frames,
        produced: 0,
        resize_after: None,
        cursor: Some(cursor),
        started: stream_started(),
    })
}

struct FakePipeline {
    format: CodecFormat,
    last: Option<u8>,
    encoded: u32,
    recovers: bool,
    resolution: Option<Resolution>,
    stream: Option<Resolution>,
    configured: Option<Resolution>,
    refuses: Option<Resolution>,
    bitrate: Arc<AtomicU32>,
    sampling: Option<SampleKind>,
    sample: Option<Sample>,
    imports_to_fail: Arc<AtomicU32>,
    notices: PipelineNotices,
    packed: Option<Resolution>,
    conversions: Option<Conversions>,
    converting: VecDeque<(u8, Timestamp)>,
}

#[derive(Clone, Debug, Default)]
struct Conversions {
    begun: Arc<AtomicU32>,
    completed: Arc<AtomicU32>,
}

impl Conversions {
    const QUEUE: usize = 3;

    fn begun(&self) -> u32 {
        self.begun.load(Ordering::Acquire)
    }

    fn complete(&self, conversions: u32) {
        self.completed.fetch_add(conversions, Ordering::AcqRel);
    }

    fn take_completed(&self) -> bool {
        self.completed
            .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }
}

impl FakePipeline {
    fn new(format: CodecFormat, stream: Option<Resolution>, bitrate: Arc<AtomicU32>) -> Self {
        Self {
            format,
            last: None,
            encoded: 0,
            recovers: false,
            resolution: None,
            stream,
            configured: stream,
            refuses: None,
            bitrate,
            sampling: None,
            sample: None,
            imports_to_fail: Arc::default(),
            notices: PipelineNotices::default(),
            packed: None,
            conversions: None,
            converting: VecDeque::new(),
        }
    }

    fn import_fails(&mut self) -> bool {
        let fails = self
            .imports_to_fail
            .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            })
            .is_ok();

        self.notices.dmabuf_import_failures += u64::from(fails);
        fails
    }

    fn emit(&mut self, fill: u8, keyframe: bool, timestamp: Timestamp) -> EncodedFrame {
        let keyframe = keyframe || self.encoded == 0;

        self.encoded += 1;

        EncodedFrame {
            codec: self.format.codec,
            timestamp,
            keyframe,
            data: vec![fill; FRAME_BYTES].into(),
        }
    }
}

impl VideoPipeline for FakePipeline {
    fn begin(&mut self, frame: &Frame) -> Result<bool, HostError> {
        let (Some(conversions), FrameBuffer::Shm { data, .. }) = (&self.conversions, &frame.buffer)
        else {
            return Ok(false);
        };

        if self.encoded == 0 || !self.accepts_more() {
            return Ok(false);
        }

        conversions.begun.fetch_add(1, Ordering::AcqRel);
        self.converting.push_back((data[0], frame.timestamp));
        Ok(true)
    }

    fn accepts_more(&self) -> bool {
        self.converting.len() < Conversions::QUEUE
    }

    fn finish(&mut self, keyframe: bool, patience: Duration) -> Result<Finished, HostError> {
        let completed = self
            .conversions
            .as_ref()
            .is_some_and(Conversions::take_completed);

        if !completed {
            thread::sleep(patience);
            return Ok(Finished::Pending);
        }

        let Some((fill, timestamp)) = self.converting.pop_front() else {
            return Ok(Finished::Pending);
        };

        self.last = Some(fill);

        Ok(Finished::Encoded(Some(
            self.emit(fill, keyframe, timestamp),
        )))
    }

    fn encode(&mut self, frame: &Frame, keyframe: bool) -> Result<Option<EncodedFrame>, HostError> {
        let FrameBuffer::Shm { data, .. } = &frame.buffer else {
            return Ok(None);
        };

        if self.import_fails() {
            return Ok(None);
        }

        if let Some(resolution) = self.stream.filter(|stream| Some(*stream) == self.refuses) {
            return Err(HostError::Encode(EncodeError::ResolutionUnsupported {
                backend: Backend::SvtAv1,
                resolution,
            }));
        }

        self.last = Some(data[0]);

        let resized = self.resolution.is_some_and(|size| size != frame.resolution);

        self.resolution = Some(frame.resolution);
        self.sample = self.sampling.take().map(|kind| fake_sample(kind, data[0]));

        Ok(Some(self.emit(
            data[0],
            keyframe || resized,
            frame.timestamp,
        )))
    }

    fn encode_composite(
        &mut self,
        composite: &Composite,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        let fill = displays::composite_fill(composite);
        let resized = self.resolution.is_some_and(|size| size != composite.canvas);

        self.last = Some(fill);
        self.resolution = Some(composite.canvas);

        Ok(Some(self.emit(fill, keyframe || resized, Timestamp::ZERO)))
    }

    fn repeat(
        &mut self,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        Ok(self.last.map(|fill| self.emit(fill, keyframe, timestamp)))
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), HostError> {
        self.bitrate.store(kbps, Ordering::Relaxed);
        Ok(())
    }

    fn resize(&mut self, size: StreamSize) -> bool {
        let wanted = match size {
            StreamSize::Configured => self.configured,
            StreamSize::Requested(resolution) => Some(resolution),
        };

        if self.stream == wanted {
            return false;
        }

        self.stream = wanted;
        true
    }

    fn stream_format(&self) -> Option<StreamFormat> {
        self.resolution.map(|captured| {
            let resolution = self.stream.unwrap_or(captured);
            let packing = packing_for(self.packed, resolution);

            StreamFormat {
                codec: self.format.codec,
                resolution,
                format: packing.carried_by(self.format.format),
                color: ColorSpace::default(),
                siting: ChromaSiting::Center,
                packing,
            }
        })
    }

    fn last_output(&self) -> Option<OutputRef> {
        self.encoded.checked_sub(1).map(|last| OutputRef {
            epoch: 0,
            index: OutputIndex(u64::from(last)),
        })
    }

    fn recover(&mut self, last_good: OutputRef) -> PipelineRecovery {
        if self.recovers {
            PipelineRecovery::Reference(last_good)
        } else {
            PipelineRecovery::Keyframe
        }
    }

    fn take_notices(&mut self) -> PipelineNotices {
        std::mem::take(&mut self.notices)
    }

    fn sample_next(&mut self, kind: SampleKind) {
        self.sampling = Some(kind);
    }

    fn take_sample(&mut self) -> Option<Sample> {
        self.sample.take()
    }
}

const SAMPLE_SIDE: usize = 8;

fn sample_plane(value: u16) -> SamplePlane {
    SamplePlane::new(
        SAMPLE_SIDE,
        SAMPLE_SIDE,
        vec![value; SAMPLE_SIDE * SAMPLE_SIDE],
    )
    .unwrap()
}

fn sample_picture(value: u16) -> SamplePicture {
    let format = PixelFormat {
        chroma: ChromaSubsampling::Yuv444,
        depth: BitDepth::Eight,
    };

    SamplePicture::new(
        format,
        [sample_plane(value), sample_plane(128), sample_plane(128)],
    )
    .unwrap()
}

fn fake_sample(kind: SampleKind, fill: u8) -> Sample {
    let value = u16::from(fill);

    match kind {
        SampleKind::Luma => Sample::Luma(sample_plane(value)),
        SampleKind::Picture => Sample::Picture(Box::new(PictureSample {
            source: sample_picture(value),
            reconstruction: Some(sample_picture(value)),
            stacked: None,
        })),
    }
}

struct FakeFactory {
    bitrate: Arc<AtomicU32>,
    stream: Option<Resolution>,
    encodable: FormatOffer,
    recovers: bool,
    refuses: Option<Resolution>,
}

impl PipelineFactory for FakeFactory {
    fn encodable(&mut self) -> Result<FormatOffer, HostError> {
        Ok(self.encodable)
    }

    fn build(
        self: Box<Self>,
        format: NegotiatedFormat,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        Ok(Box::new(FakePipeline {
            recovers: self.recovers,
            refuses: self.refuses,
            packed: format.packed,
            ..FakePipeline::new(format.chosen, self.stream, self.bitrate)
        }))
    }
}

fn encoding_factory(
    bitrate: &Arc<AtomicU32>,
    encodable: impl Into<FormatOffer>,
) -> Box<dyn PipelineFactory> {
    Box::new(FakeFactory {
        bitrate: Arc::clone(bitrate),
        stream: None,
        encodable: encodable.into(),
        recovers: false,
        refuses: None,
    })
}

fn recovering_factory(bitrate: &Arc<AtomicU32>) -> Box<dyn PipelineFactory> {
    Box::new(FakeFactory {
        bitrate: Arc::clone(bitrate),
        stream: None,
        encodable: FormatSet::ALL.into(),
        recovers: true,
        refuses: None,
    })
}

fn fake_factory(bitrate: &Arc<AtomicU32>) -> Box<dyn PipelineFactory> {
    encoding_factory(bitrate, FormatSet::ALL)
}

fn scaling_factory(bitrate: &Arc<AtomicU32>, stream: Resolution) -> Box<dyn PipelineFactory> {
    Box::new(FakeFactory {
        bitrate: Arc::clone(bitrate),
        stream: Some(stream),
        encodable: FormatSet::ALL.into(),
        recovers: false,
        refuses: None,
    })
}

struct LosesFirstKeyframe {
    inner: FakePipeline,
    lost: bool,
}

impl VideoPipeline for LosesFirstKeyframe {
    fn encode(&mut self, frame: &Frame, keyframe: bool) -> Result<Option<EncodedFrame>, HostError> {
        if keyframe && !self.lost {
            self.lost = true;
            self.inner.resolution = Some(frame.resolution);
            return Ok(None);
        }

        self.inner.encode(frame, keyframe)
    }

    fn repeat(
        &mut self,
        timestamp: Timestamp,
        keyframe: bool,
    ) -> Result<Option<EncodedFrame>, HostError> {
        if keyframe && !self.lost {
            self.lost = true;
            return Ok(None);
        }

        self.inner.repeat(timestamp, keyframe)
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), HostError> {
        self.inner.set_bitrate(kbps)
    }

    fn resize(&mut self, size: StreamSize) -> bool {
        self.inner.resize(size)
    }

    fn stream_format(&self) -> Option<StreamFormat> {
        self.inner.stream_format()
    }
}

struct LosesFirstKeyframeFactory;

impl PipelineFactory for LosesFirstKeyframeFactory {
    fn encodable(&mut self) -> Result<FormatOffer, HostError> {
        Ok(FormatSet::ALL.into())
    }

    fn build(
        self: Box<Self>,
        format: NegotiatedFormat,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        Ok(Box::new(LosesFirstKeyframe {
            inner: FakePipeline {
                encoded: 1,
                ..FakePipeline::new(format.chosen, None, Arc::default())
            },
            lost: false,
        }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReceivedFrame {
    number: u32,
    keyframe: bool,
    fill: u8,
}

struct TestClient {
    transport: Transport,
    host: SocketAddr,
    control: ControlChannel,
    video: Reassembler,
    audio: Reassembler,
    cursor: Reassembler,
    frames: Vec<ReceivedFrame>,
    captures: Vec<u64>,
    recoveries: Vec<Option<u32>>,
    stacked: Vec<Option<Resolution>>,
    audio_packets: Vec<ReassembledFrame>,
    cursor_messages: Vec<CursorMessage>,
    messages: Vec<ControlMessage>,
    formats: Vec<(usize, StreamDescription)>,
    stream_started: Arc<AtomicBool>,
}

impl TestClient {
    fn bind(host: SocketAddr) -> Self {
        let network = network();
        let transport = Transport::bind(
            SocketAddr::new(LOCALHOST, 0),
            TransportOptions::from(&network),
        )
        .unwrap();

        Self {
            transport,
            host,
            control: ControlChannel::new(ControlConfig::from(&network)),
            video: Reassembler::new(StreamKind::Video, ReassemblyLimits::from(&network)),
            audio: Reassembler::new(StreamKind::Audio, ReassemblyLimits::from(&network)),
            cursor: Reassembler::new(StreamKind::Cursor, ReassemblyLimits::from(&network)),
            frames: Vec::new(),
            captures: Vec::new(),
            recoveries: Vec::new(),
            stacked: Vec::new(),
            audio_packets: Vec::new(),
            cursor_messages: Vec::new(),
            messages: Vec::new(),
            formats: Vec::new(),
            stream_started: stream_started(),
        }
    }

    fn pair(host: SocketAddr) -> (Self, PeerRecord) {
        Self::pair_with(host, &pin())
    }

    fn pair_with(host: SocketAddr, pin: &Pin) -> (Self, PeerRecord) {
        let client = Self::bind(host);
        let outcome = pair_as_client(
            &client.transport,
            host,
            pin,
            ClientName::new(CLIENT_NAME).unwrap(),
            PairingTiming::from(&network()),
        )
        .unwrap();

        client.transport.install_session(&outcome.keys);

        (
            client,
            PeerRecord::new("test host", outcome.secret).unwrap(),
        )
    }

    fn reconnect(host: SocketAddr, record: &PeerRecord) -> Self {
        let client = Self::bind(host);
        let keys = reconnect_as_client(
            &client.transport,
            host,
            record,
            ReconnectTiming::from(&network()),
        )
        .unwrap();

        client.transport.install_session(&keys);

        client
    }

    fn send(&mut self, message: ControlMessage) {
        self.control.send(message, Instant::now()).unwrap();
        self.control.flush(&self.transport, self.host).unwrap();
    }

    fn send_datagram(&self, datagram: &[u8]) {
        self.transport.send_to(datagram, self.host).unwrap();
    }

    fn hello(&mut self) {
        self.hello_decoding(FormatSet::ALL);
    }

    fn hello_decoding(&mut self, decodable: impl Into<FormatOffer>) {
        let FormatOffer { formats, packed } = decodable.into();

        self.send(ControlMessage::Hello {
            version: ProtocolVersion::CURRENT,
            formats,
            packed,
        });
    }

    fn pump_until(&mut self, done: impl Fn(&Self) -> bool) -> bool {
        self.pump(WAIT, done)
    }

    fn pump_until_static(&mut self) -> ReceivedFrame {
        self.pump_until_frame(|frame| u32::from(frame.fill) == STATIC_AFTER)
    }

    fn pump_until_after(&mut self, previous: &ReceivedFrame) -> ReceivedFrame {
        self.pump_until_frame(|frame| frame.number > previous.number)
    }

    fn pump_until_frame(&mut self, wanted: impl Fn(&ReceivedFrame) -> bool) -> ReceivedFrame {
        assert!(self.pump_until(|client| client.frames.last().is_some_and(&wanted)));

        self.frames.last().cloned().unwrap()
    }

    fn pump(&mut self, timeout: Duration, done: impl Fn(&Self) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let mut buf = vec![0; usize::from(network().mtu)];
        let mut events = Vec::new();
        let mut control_events = Vec::new();

        while !done(self) {
            if Instant::now() >= deadline {
                return false;
            }

            if let Some((len, from)) = self.transport.recv_from_timeout(&mut buf, POLL).unwrap()
                && from == self.host
            {
                self.route(&buf[..len], &mut events, &mut control_events);
            }

            self.control.poll(Instant::now(), &mut control_events);

            for event in events.drain(..) {
                if let ReassemblyEvent::Frame(frame) = event {
                    let (header, body) = VideoFrameHeader::parse(&frame.data).unwrap();

                    self.captures.push(header.captured_micros);
                    self.recoveries.push(header.recovers_from);
                    self.stacked.push(header.stacked);
                    self.frames.push(ReceivedFrame {
                        number: frame.frame,
                        keyframe: frame.keyframe,
                        fill: body[0],
                    });
                }
            }

            for event in control_events.drain(..) {
                if let ControlEvent::Received(message) = event {
                    if matches!(message, ControlMessage::Hello { .. }) {
                        self.stream_started.store(true, Ordering::Release);
                    }

                    if let ControlMessage::StreamFormat(description) = message {
                        self.formats.push((self.frames.len(), description));
                    }

                    self.messages.push(message);
                }
            }

            self.control.flush(&self.transport, self.host).unwrap();
        }

        true
    }

    fn route(
        &mut self,
        datagram: &[u8],
        events: &mut Vec<ReassemblyEvent>,
        control_events: &mut Vec<ControlEvent>,
    ) {
        let Ok((header, payload)) = PacketHeader::parse(datagram) else {
            return;
        };

        match header.stream {
            StreamKind::Control => {
                self.control
                    .handle_datagram(datagram, Instant::now(), control_events)
                    .ok();
            }

            StreamKind::Video => {
                self.video.push(datagram, Instant::now(), events).ok();
            }

            StreamKind::Audio => {
                let packets = complete(&mut self.audio, datagram);

                self.audio_packets.extend(packets);
            }

            StreamKind::Cursor => {
                let messages = complete(&mut self.cursor, datagram);

                self.cursor_messages.extend(
                    messages
                        .iter()
                        .map(|frame| CursorMessage::decode(&frame.data).unwrap()),
                );
            }

            StreamKind::Fec
                if FecHeader::parse(payload)
                    .is_ok_and(|(fec, _)| fec.protects == StreamKind::Video) =>
            {
                self.video.push(datagram, Instant::now(), events).ok();
            }

            _ => {}
        }
    }

    fn has_hello(&self) -> bool {
        self.messages
            .iter()
            .any(|message| matches!(message, ControlMessage::Hello { .. }))
    }

    fn has(&self, wanted: ControlMessage) -> bool {
        self.messages.contains(&wanted)
    }

    fn position(&self, wanted: impl Fn(&ControlMessage) -> bool) -> Option<usize> {
        self.messages.iter().position(wanted)
    }
}

fn complete(reassembler: &mut Reassembler, datagram: &[u8]) -> Vec<ReassembledFrame> {
    let mut events = Vec::new();

    reassembler.push(datagram, Instant::now(), &mut events).ok();

    events
        .into_iter()
        .filter_map(|event| match event {
            ReassemblyEvent::Frame(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

struct Fixture {
    dir: TempDir,
    host: Arc<HostSession>,
    address: SocketAddr,
}

impl Fixture {
    fn new(config: Config) -> Self {
        Self::with_session(config, HostSession::without_audio)
    }

    fn with_session(config: Config, configure: impl FnOnce(HostSession) -> HostSession) -> Self {
        let dir = TempDir::new().unwrap();
        let store = PeerStore::open(dir.path().join("paired-clients")).unwrap();
        let host = Arc::new(configure(HostSession::bind(config, store).unwrap()));
        let address = host.local_addr().unwrap();

        Self { dir, host, address }
    }

    fn serve(
        &self,
        pin: Option<Pin>,
        feed: Arc<CaptureFeed>,
        factory: Box<dyn PipelineFactory>,
    ) -> thread::JoinHandle<Result<(Admission, HostStream), HostError>> {
        let host = Arc::clone(&self.host);
        thread::spawn(move || {
            let client = host.accept(pin)?;
            let stream = host.serve_with(&client, &feed, factory)?;
            Ok((client.admission(), stream))
        })
    }
}

fn wait_for_end(stream: HostStream) -> Result<(), HostError> {
    let deadline = Instant::now() + WAIT;

    while !stream.is_finished() && Instant::now() < deadline {
        thread::sleep(POLL);
    }
    stream.wait()
}

#[test]
fn a_paired_client_receives_numbered_frames_that_start_with_a_keyframe() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(40), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (admission, stream) = serving.join().unwrap().unwrap();
    let complete = client.pump_until(|client| {
        client.frames.len() >= 4 && client.has_hello() && stream.stats().frames_sent >= 4
    });
    let stats = stream.stats();
    let later_keyframes = client.frames[1..]
        .iter()
        .filter(|frame| frame.keyframe)
        .count() as u64;

    assert!(complete);
    assert_eq!(admission, Admission::Paired);
    assert_eq!(fixture.host.peers().read().len(), 1);
    assert_eq!(
        fixture.host.peers().read().iter().next().unwrap().name(),
        CLIENT_NAME
    );
    assert!(client.frames[0].keyframe);
    assert!(later_keyframes <= stats.frames_dropped);
    assert!(
        client
            .frames
            .iter()
            .zip(0..)
            .all(|(frame, number)| frame.number == number)
    );
    assert!(stats.frames_sent >= 4);
    assert!(stats.keyframes_sent <= 1 + stats.frames_dropped);

    stream.stop().unwrap();
}

#[test]
fn every_frame_carries_the_stream_time_it_was_captured_at() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(40), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let received = client.pump_until(|client| client.captures.len() >= 5);

    assert!(received);
    assert!(client.captures.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(client.captures.last() > client.captures.first());

    stream.stop().unwrap();
}

#[test]
fn a_clock_ping_is_answered_with_the_host_stream_time() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(40), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.send(ControlMessage::ClockPing { sent_micros: 42 });

    let answered = client.pump_until(|client| {
        client.messages.iter().any(|message| {
            matches!(
                message,
                ControlMessage::ClockPong {
                    sent_micros: 42,
                    host_micros
                } if *host_micros > 0
            )
        })
    });

    assert!(answered);

    stream.stop().unwrap();
}

#[test]
fn the_stream_format_is_announced_before_the_first_frame_and_again_on_a_resize() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), resizing_feed(6, 3), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let complete =
        client.pump_until(|client| client.frames.len() >= 6 && client.formats.len() >= 2);

    assert!(complete);

    let [(before_first, first), (_, second)] = client.formats[..] else {
        panic!("expected two announcements, got {:?}", client.formats);
    };

    assert_eq!(before_first, 0);
    assert_eq!(first.codec, Codec::Av1);
    assert_eq!(first.resolution, FRAME_SIZE);
    assert_eq!(first.siting, ChromaSiting::Center);
    assert_eq!(second.resolution, RESIZED);
    assert!(second.is_newer_than(&first));
    assert!(client.frames[3].keyframe);

    stream.stop().unwrap();
}

fn formats_of(codec: Codec) -> FormatSet {
    CodecFormat::all()
        .filter(|format| format.codec == codec)
        .collect()
}

#[test]
fn the_host_falls_back_to_what_the_client_decodes_and_says_so() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));
    let encodable: FormatSet = formats_of(Codec::Av1)
        .iter()
        .chain(formats_of(Codec::Hevc).iter())
        .collect();

    let serving = fixture.serve(Some(pin()), feed(3), encoding_factory(&bitrate, encodable));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello_decoding(formats_of(Codec::Hevc));

    let (_, stream) = serving.join().unwrap().unwrap();
    let complete =
        client.pump_until(|client| !client.frames.is_empty() && !client.formats.is_empty());
    let negotiated = stream.format();

    stream.stop().unwrap();

    let configured = CodecFormat::new(Codec::Av1, PixelFormat::default());
    let chosen = CodecFormat::new(Codec::Hevc, PixelFormat::default());
    let (_, announced) = client.formats[0];

    assert!(complete);
    assert!(client.has(ControlMessage::Hello {
        version: ProtocolVersion::CURRENT,
        formats: encodable,
        packed: PackedChroma::NONE,
    }));
    assert_eq!(announced.carried(), chosen);
    assert_eq!(announced.configured, configured);
    assert!(announced.is_fallback());
    assert_eq!(
        negotiated.map(|format| (format.configured, format.chosen)),
        Some((configured, chosen))
    );
    assert!(negotiated.is_some_and(|format| format.is_fallback()));
}

#[test]
fn an_automatic_frame_rate_waits_for_the_client_display_before_answering() {
    let mut config = host_config();

    config.video.frame_rate = rusplay_config::FrameRateChoice::Auto;

    let fixture = Fixture::new(config);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(3), fake_factory(&bitrate));
    let host_hello = |client: &TestClient| {
        client
            .messages
            .iter()
            .any(|message| matches!(message, ControlMessage::Hello { .. }))
    };

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let answered_early = client.pump(Duration::from_millis(300), host_hello);

    client.send(ControlMessage::Display(
        rusplay_protocol::ClientDisplay::new(
            rusplay_core::Resolution::new(1280, 720),
            144_000,
            rusplay_protocol::DisplayVolume::srgb(),
        )
        .unwrap(),
    ));

    let answered = client.pump_until(host_hello);

    stream.stop().unwrap();

    assert!(!answered_early);
    assert!(answered);
}

#[test]
fn the_configured_format_is_kept_when_the_client_decodes_it() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(3), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let complete = client.pump_until(|client| !client.formats.is_empty());

    stream.stop().unwrap();

    let (_, announced) = client.formats[0];

    assert!(complete);
    assert!(!announced.is_fallback());
    assert_eq!(
        announced.carried(),
        CodecFormat::new(Codec::Av1, PixelFormat::default())
    );
}

#[test]
fn no_common_format_ends_the_session_after_telling_the_client_what_the_host_encodes() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));
    let encodable = formats_of(Codec::Hevc);

    let serving = fixture.serve(Some(pin()), feed(3), encoding_factory(&bitrate, encodable));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello_decoding(formats_of(Codec::Av1));

    let (_, stream) = serving.join().unwrap().unwrap();
    let told = client.pump_until(|client| client.has(ControlMessage::Goodbye));

    assert!(told);
    assert!(client.has(ControlMessage::Hello {
        version: ProtocolVersion::CURRENT,
        formats: encodable,
        packed: PackedChroma::NONE,
    }));
    assert_eq!(client.frames, []);
    assert!(stream.format().is_none());
    assert!(matches!(
        wait_for_end(stream),
        Err(HostError::NoCommonFormat { encodable: e, decodable: d })
            if e == encodable && d == formats_of(Codec::Av1)
    ));
}

#[test]
fn nothing_streams_before_the_client_says_hello() {
    let fixture = Fixture::new(host_config());

    stream_started().store(true, Ordering::Release);

    let bitrate = Arc::new(AtomicU32::new(0));
    let serving = fixture.serve(Some(pin()), feed(3), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);
    let (_, stream) = serving.join().unwrap().unwrap();
    let early = client.pump(Duration::from_millis(300), |client| {
        !client.frames.is_empty()
    });

    client.hello();

    let streamed = client.pump_until(|client| !client.frames.is_empty());

    assert!(!early);
    assert!(streamed);
    assert!(client.frames[0].keyframe);
    assert_eq!(client.frames[0].fill, 3);

    stream.stop().unwrap();
}

#[test]
fn a_keyframe_request_on_a_static_screen_repeats_the_last_frame_as_a_keyframe() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(STATIC_AFTER), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    let last = client.pump_until_static();
    let before = stream.stats();

    client.send(ControlMessage::RequestKeyframe {
        frame: last.number + 1,
    });

    let answer = client.pump_until_after(&last);
    let stats = stream.stats();

    assert_eq!(
        answer,
        ReceivedFrame {
            number: last.number + 1,
            keyframe: true,
            fill: last.fill,
        }
    );
    assert_eq!(stats.frames_repeated, before.frames_repeated + 1);
    assert_eq!(stats.keyframe_requests, 1);

    stream.stop().unwrap();
}

#[test]
fn a_recovery_request_the_pipeline_cannot_serve_is_answered_with_a_keyframe() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(STATIC_AFTER), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    let last = client.pump_until_static();

    client.send(ControlMessage::RequestRecovery {
        frame: last.number + 1,
        last_good: last.number,
    });

    let answer = client.pump_until_after(&last);
    let stats = stream.stats();

    assert!(answer.keyframe);
    assert_eq!(client.recoveries.last(), Some(&None));
    assert_eq!(stats.recovery_requests, 1);
    assert_eq!(stats.reference_recoveries, 0);

    stream.stop().unwrap();
}

#[test]
fn a_recovery_request_is_answered_against_the_named_reference() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(
        Some(pin()),
        feed(STATIC_AFTER),
        recovering_factory(&bitrate),
    );

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    let last = client.pump_until_static();

    client.send(ControlMessage::AcknowledgeFrame { frame: last.number });
    client.send(ControlMessage::RequestRecovery {
        frame: last.number + 1,
        last_good: last.number,
    });

    let answer = client.pump_until_after(&last);
    let answered = client.frames.len();

    client.send(ControlMessage::RequestRecovery {
        frame: last.number,
        last_good: last.number,
    });

    let settled = client.pump_until(|_| stream.stats().recovery_requests >= 2);

    client.pump(Duration::from_millis(100), |_| false);

    let stats = stream.stats();

    assert!(settled);
    assert_eq!(
        answer,
        ReceivedFrame {
            number: last.number + 1,
            keyframe: false,
            fill: last.fill,
        }
    );
    assert_eq!(client.recoveries.last(), Some(&Some(last.number)));
    assert_eq!(client.frames.len(), answered);
    assert_eq!(stats.reference_recoveries, 1);
    assert_eq!(stats.recovery_requests_ignored, 1);

    stream.stop().unwrap();
}

#[test]
fn a_recovery_against_a_frame_before_the_last_keyframe_is_a_keyframe() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(
        Some(pin()),
        feed(STATIC_AFTER),
        recovering_factory(&bitrate),
    );

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    let last = client.pump_until_static();

    client.send(ControlMessage::RequestKeyframe {
        frame: last.number + 1,
    });

    let keyframe = client.pump_until_after(&last);

    client.send(ControlMessage::RequestRecovery {
        frame: keyframe.number + 1,
        last_good: last.number,
    });

    let answer = client.pump_until_after(&keyframe);

    assert!(keyframe.keyframe);
    assert!(answer.keyframe);
    assert_eq!(client.recoveries.last(), Some(&None));

    stream.stop().unwrap();
}

#[test]
fn a_keyframe_the_pipeline_failed_to_produce_is_forced_again_on_the_next_frame() {
    let fixture = Fixture::new(host_config());
    let serving = fixture.serve(Some(pin()), feed(80), Box::new(LosesFirstKeyframeFactory));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.pump_until(|client| !client.frames.is_empty());
    client.send(ControlMessage::RequestKeyframe { frame: 1_000 });

    let recovered = client.pump_until(|client| client.frames.iter().any(|frame| frame.keyframe));

    assert!(recovered);

    stream.stop().unwrap();
}

#[test]
fn a_request_older_than_the_last_keyframe_is_ignored() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.pump_until(|client| !client.frames.is_empty());
    client.send(ControlMessage::RequestKeyframe { frame: 0 });
    client.pump_until(|client| client.frames.len() >= 2);
    client.send(ControlMessage::RequestKeyframe { frame: 0 });

    let settled = client.pump_until(|_| stream.stats().keyframe_requests >= 2);

    client.pump(Duration::from_millis(100), |_| false);

    let stats = stream.stats();

    assert!(settled);
    assert!(client.frames[1].keyframe);
    assert_eq!(stats.frames_repeated, 1);
    assert_eq!(stats.keyframe_requests_ignored, 1);
    assert_eq!(client.frames.len(), 2);

    stream.stop().unwrap();
}

#[test]
fn a_bitrate_hint_reaches_the_encoder() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.send(ControlMessage::BitrateHint { kbps: 12_345 });

    let applied = client.pump_until(|_| bitrate.load(Ordering::Relaxed) == 12_345);
    let stats = stream.stats();

    assert!(applied);
    assert_eq!(stats.bitrate_changes, 1);
    assert_eq!(stats.bitrate_hints_clamped, 0);
    assert_eq!(stats.bitrate_target_kbps, Some(12_345));

    stream.stop().unwrap();
}

#[test]
fn the_configured_bitrate_is_announced_after_the_hello_and_caps_every_hint() {
    let mut config = host_config();

    config.video.bitrate_kbps = 150_000;

    let fixture = Fixture::new(config);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let announced =
        client.pump_until(|client| client.has(ControlMessage::BitrateCeiling { kbps: 150_000 }));
    let started_at = stream.stats().bitrate_target_kbps;

    client.send(ControlMessage::BitrateHint { kbps: 80_000 });

    let lowered = client.pump_until(|_| bitrate.load(Ordering::Relaxed) == 80_000);
    let lowered_to = stream.stats().bitrate_target_kbps;

    client.send(ControlMessage::BitrateHint { kbps: 180_000 });

    let capped = client.pump_until(|_| bitrate.load(Ordering::Relaxed) == 150_000);
    let stats = stream.stats();

    let hello = client.position(|message| matches!(message, ControlMessage::Hello { .. }));
    let ceiling =
        client.position(|message| matches!(message, ControlMessage::BitrateCeiling { .. }));

    assert!(announced);
    assert_eq!(ceiling, hello.map(|hello| hello + 1));
    assert_eq!(started_at, Some(150_000));
    assert!(lowered);
    assert_eq!(lowered_to, Some(80_000));
    assert!(capped);
    assert_eq!(stats.bitrate_hints_clamped, 1);
    assert_eq!(stats.bitrate_target_kbps, Some(150_000));

    stream.stop().unwrap();
}

#[test]
fn a_hint_above_the_configured_bitrate_never_raises_it() {
    let mut config = host_config();

    config.video.bitrate_kbps = 40_000;

    let fixture = Fixture::new(config);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let announced =
        client.pump_until(|client| client.has(ControlMessage::BitrateCeiling { kbps: 40_000 }));

    client.send(ControlMessage::BitrateHint { kbps: 60_000 });

    let held = client.pump_until(|_| stream.stats().bitrate_hints_clamped == 1);
    let held_at = stream.stats().bitrate_target_kbps;

    client.send(ControlMessage::BitrateHint { kbps: 30_000 });

    let cut = client.pump_until(|_| bitrate.load(Ordering::Relaxed) == 30_000);
    let stats = stream.stats();

    assert!(announced);
    assert!(held);
    assert_eq!(held_at, Some(40_000));
    assert!(cut);
    assert_eq!(stats.bitrate_hints_clamped, 1);
    assert_eq!(stats.bitrate_target_kbps, Some(30_000));

    stream.stop().unwrap();
}

#[test]
fn bitrate_hints_are_clamped_between_the_hint_minimum_and_the_configured_bitrate() {
    let mut config = host_config();

    config.network.bitrate_hint_min_kbps = 5_000;
    config.video.bitrate_kbps = 40_000;

    let fixture = Fixture::new(config);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    assert_eq!(stream.stats().bitrate_target_kbps, Some(40_000));

    client.send(ControlMessage::BitrateHint { kbps: 1 });

    let floored = client.pump_until(|_| bitrate.load(Ordering::Relaxed) == 5_000);

    client.send(ControlMessage::BitrateHint { kbps: u32::MAX });

    let capped = client.pump_until(|_| bitrate.load(Ordering::Relaxed) == 40_000);
    let stats = stream.stats();

    assert!(floored);
    assert!(capped);
    assert_eq!(stats.bitrate_hints_clamped, 2);
    assert_eq!(stats.bitrate_target_kbps, Some(40_000));

    stream.stop().unwrap();
}

#[test]
fn bitrate_hints_are_ignored_under_constant_quality() {
    let mut config = host_config();

    config.video.encoder = VideoEncoderConfig::Vaapi(VaapiConfig {
        rate_control: RateControl::DEFAULT_CONSTANT_QUALITY,
        ..VaapiConfig::default()
    });

    let fixture = Fixture::new(config);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let unsteered =
        client.pump_until(|client| client.has(ControlMessage::BitrateCeiling { kbps: 0 }));

    client.send(ControlMessage::BitrateHint { kbps: 12_345 });

    let counted = client.pump_until(|_| stream.stats().bitrate_hints_ignored == 1);

    client.pump(Duration::from_millis(50), |_| false);

    let stats = stream.stats();

    assert!(unsteered);
    assert!(counted);
    assert_eq!(bitrate.load(Ordering::Relaxed), 0);
    assert_eq!(stats.bitrate_changes, 0);
    assert_eq!(stats.bitrate_target_kbps, None);

    stream.stop().unwrap();
}

#[test]
fn a_bitrate_hint_sent_with_the_hello_opens_the_encoder_at_it() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client
        .control
        .send(ControlMessage::BitrateHint { kbps: 20_000 }, Instant::now())
        .unwrap();
    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let streamed = client.pump_until(|client| !client.frames.is_empty());
    let at_first_frame = bitrate.load(Ordering::Relaxed);
    let stats = stream.stats();

    assert!(streamed);
    assert_eq!(at_first_frame, 20_000);
    assert_eq!(stats.bitrate_changes, 1);
    assert_eq!(stats.bitrate_target_kbps, Some(20_000));

    stream.stop().unwrap();
}

const REQUESTED: Resolution = Resolution::new(48, 24);

fn latest_size(client: &TestClient) -> Option<Resolution> {
    client
        .formats
        .last()
        .map(|(_, description)| description.resolution)
}

#[test]
fn a_requested_resolution_reopens_a_static_stream_at_the_even_size_with_a_keyframe() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let first = client.pump_until(|client| !client.frames.is_empty());

    client.send(ControlMessage::RequestResolution(Some(Resolution::new(
        49, 25,
    ))));

    let resized = client
        .pump_until(|client| latest_size(client) == Some(REQUESTED) && client.frames.len() >= 2);
    let (resized_at, resized_to) = *client.formats.last().unwrap();

    client.send(ControlMessage::RequestResolution(None));

    let restored = client
        .pump_until(|client| latest_size(client) == Some(FRAME_SIZE) && client.frames.len() >= 3);
    let stats = stream.stats();

    assert!(first);
    assert!(resized);
    assert!(restored);
    assert_eq!(resized_at, 1);
    assert!(resized_to.is_newer_than(&client.formats[0].1));
    assert!(client.frames[1].keyframe);
    assert!(client.frames[2].keyframe);
    assert_eq!(stats.resolution_requests, 2);
    assert_eq!(stats.resolution_rejections, 0);

    stream.stop().unwrap();
}

#[test]
fn a_size_the_encoder_refuses_is_rejected_and_the_stream_keeps_its_size() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));
    let factory = Box::new(FakeFactory {
        bitrate: Arc::clone(&bitrate),
        stream: None,
        encodable: FormatSet::ALL.into(),
        recovers: false,
        refuses: Some(REQUESTED),
    });

    let serving = fixture.serve(Some(pin()), feed(1), factory);

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let first = client.pump_until(|client| !client.frames.is_empty());

    client.send(ControlMessage::RequestResolution(Some(REQUESTED)));

    let rejected = client.pump_until(|client| {
        client.has(ControlMessage::ResolutionRejected {
            requested: REQUESTED,
        }) && client.frames.len() >= 2
    });
    let tiny = Resolution::new(1, 1);

    client.send(ControlMessage::RequestResolution(Some(tiny)));

    let refused_at_once = client
        .pump_until(|client| client.has(ControlMessage::ResolutionRejected { requested: tiny }));
    let stats = stream.stats();

    assert!(first);
    assert!(rejected);
    assert!(refused_at_once);
    assert!(client.frames[1].keyframe);
    assert!(
        client
            .formats
            .iter()
            .all(|(_, description)| description.resolution == FRAME_SIZE)
    );
    assert_eq!(stats.resolution_requests, 2);
    assert_eq!(stats.resolution_rejections, 2);

    stream.stop().unwrap();
}

#[test]
fn a_takeover_restores_the_configured_size_for_the_new_client() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(2_000), fake_factory(&bitrate));
    let (mut first, record) = TestClient::pair(fixture.address);

    first.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    first.send(ControlMessage::RequestResolution(Some(REQUESTED)));

    let resized = first.pump_until(|client| latest_size(client) == Some(REQUESTED));

    let mut restarted = TestClient::reconnect(fixture.address, &record);

    restarted.hello();

    let restored = restarted
        .pump_until(|client| latest_size(client) == Some(FRAME_SIZE) && !client.frames.is_empty());

    assert!(resized);
    assert!(restored);

    stream.stop().unwrap();
}

#[test]
fn a_quality_request_is_answered_with_a_report_of_a_sampled_frame() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(200), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.send(ControlMessage::QualityRequest { enabled: true });

    let reported = client.pump_until(|client| {
        client
            .messages
            .iter()
            .any(|message| matches!(message, ControlMessage::QualityReport(_)))
    });
    let report = client.messages.iter().find_map(|message| match message {
        ControlMessage::QualityReport(report) => Some(*report),
        _ => None,
    });

    assert!(reported);

    let report = report.unwrap();

    assert!(report.psnr.luma.is_lossless());
    assert!(report.psnr_overall.is_lossless());
    assert!(report.xpsnr.luma.is_lossless());

    stream.stop().unwrap();
}

#[test]
fn a_host_with_sampling_off_answers_a_quality_request_unavailable() {
    let mut config = host_config();

    config.video.quality_interval_ms = 0;

    let fixture = Fixture::new(config);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(200), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.send(ControlMessage::QualityRequest { enabled: true });

    let refused = client.pump_until(|client| {
        client.has(ControlMessage::QualityUnavailable {
            reason: QualityUnavailableReason::HostDisabled,
        })
    });

    assert!(refused);
    assert!(
        !client
            .messages
            .iter()
            .any(|message| matches!(message, ControlMessage::QualityReport(_)))
    );

    stream.stop().unwrap();
}

#[test]
fn a_client_goodbye_ends_the_session_cleanly() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(2), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.pump_until(|client| !client.frames.is_empty());
    client.send(ControlMessage::Goodbye);

    assert!(wait_for_end(stream).is_ok());
}

#[test]
fn stopping_the_host_says_goodbye_and_keeps_the_last_frame_for_the_next_client() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));
    let feed = feed(2);

    let serving = fixture.serve(Some(pin()), Arc::clone(&feed), fake_factory(&bitrate));

    let (mut client, record) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.pump_until(|client| client.frames.len() >= 2);
    stream.stop().unwrap();

    let farewell = client.pump_until(|client| client.has(ControlMessage::Goodbye));

    let serving = fixture.serve(None, feed, fake_factory(&bitrate));
    let mut returning = TestClient::reconnect(fixture.address, &record);

    returning.hello();

    let (admission, stream) = serving.join().unwrap().unwrap();
    let resumed = returning.pump_until(|client| !client.frames.is_empty());

    assert!(farewell);
    assert_eq!(admission, Admission::Reconnected);
    assert!(resumed);
    assert_eq!(
        returning.frames[0],
        ReceivedFrame {
            number: 0,
            keyframe: true,
            fill: 2,
        }
    );

    stream.stop().unwrap();
}

#[test]
fn the_busy_flag_is_raised_for_the_life_of_a_stream() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));
    let busy = fixture.host.busy_flag();

    let serving = fixture.serve(Some(pin()), feed(2), fake_factory(&bitrate));

    let before = busy.load(Ordering::Relaxed);
    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let during = busy.load(Ordering::Relaxed);

    stream.stop().unwrap();

    let after = busy.load(Ordering::Relaxed);

    assert!(!before);
    assert!(during);
    assert!(!after);
}

#[test]
fn a_silent_client_times_out() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.pump_until(|client| !client.frames.is_empty());
    drop(client);

    assert!(matches!(
        wait_for_end(stream),
        Err(HostError::ClientSilent(_))
    ));
}

#[test]
fn unsealed_datagrams_from_the_client_address_do_not_hold_the_session_open() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    client.pump_until(|client| !client.frames.is_empty());

    let mut unsealed = [0; PacketHeader::SIZE];

    PacketHeader {
        version: ProtocolVersion::CURRENT,
        stream: StreamKind::Discovery,
        flags: PacketFlags::empty(),
        sequence: 0,
        frame: 0,
        fragment_index: 0,
        fragment_count: 1,
    }
    .write(&mut unsealed)
    .unwrap();

    let deadline = Instant::now() + WAIT;

    while !stream.is_finished() && Instant::now() < deadline {
        client.transport.send_to(&unsealed, client.host).unwrap();
        thread::sleep(POLL);
    }

    let ended_while_sending = stream.is_finished();

    assert!(ended_while_sending);
    assert!(matches!(stream.wait(), Err(HostError::ClientSilent(_))));
}

struct PanickingFactory;

impl PipelineFactory for PanickingFactory {
    fn encodable(&mut self) -> Result<FormatOffer, HostError> {
        Ok(FormatSet::ALL.into())
    }

    fn build(
        self: Box<Self>,
        _format: NegotiatedFormat,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        panic!("the encoder fell over");
    }
}

#[test]
fn a_stage_that_panics_ends_a_session_whose_client_still_answers() {
    let fixture = Fixture::new(host_config());
    let serving = fixture.serve(Some(pin()), feed(1), Box::new(PanickingFactory));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let ended = client.pump_until(|_| stream.is_finished());

    assert!(ended);
    assert!(matches!(
        stream.wait(),
        Err(HostError::StagePanicked {
            stage: Stage::Encode
        })
    ));
}

#[test]
fn keepalives_hold_a_static_session_open() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let alive = client.pump_until(|client| {
        client
            .messages
            .iter()
            .filter(|message| **message == ControlMessage::Keepalive)
            .count()
            >= 12
    });

    assert!(alive);
    assert!(!stream.is_finished());

    stream.stop().unwrap();
}

#[test]
fn a_client_that_never_says_hello_times_out() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(1), fake_factory(&bitrate));

    let (_client, _) = TestClient::pair(fixture.address);
    let (_, stream) = serving.join().unwrap().unwrap();

    assert!(matches!(
        wait_for_end(stream),
        Err(HostError::HandshakeTimeout(_))
    ));
}

#[test]
fn an_unknown_client_cannot_reconnect() {
    let mut config = host_config();

    config.network.pairing_timeout_ms = 1_000;

    let fixture = Fixture::new(config);
    let host = Arc::clone(&fixture.host);
    let accepting = thread::spawn(move || host.accept(None).map(|client| client.admission()));
    let stranger =
        PeerRecord::new("stranger", rusplay_net::PeerSecret::from_bytes([7; 32])).unwrap();

    let client = TestClient::bind(fixture.address);
    let result = reconnect_as_client(
        &client.transport,
        fixture.address,
        &stranger,
        ReconnectTiming::from(&network()),
    );

    assert!(result.is_err());
    assert!(matches!(
        accepting.join().unwrap(),
        Err(HostError::AcceptTimeout(_))
    ));
}

#[test]
fn raising_the_cancel_flag_ends_the_pairing_window_early() {
    let mut config = host_config();

    config.network.pairing_timeout_ms = 30_000;

    let fixture = Fixture::new(config);
    let host = Arc::clone(&fixture.host);
    let cancel = Arc::new(AtomicBool::new(false));
    let accepting = {
        let cancel = Arc::clone(&cancel);
        thread::spawn(move || host.accept_cancellable(None, &cancel).map(|_| ()))
    };

    thread::sleep(Duration::from_millis(200));

    let started = Instant::now();

    cancel.store(true, Ordering::Release);

    let result = accepting.join().unwrap();

    assert!(matches!(result, Err(HostError::AcceptCancelled)));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_second_client_is_told_the_host_is_busy_while_a_session_runs() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(400), fake_factory(&bitrate));

    let (mut client, _) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();
    let started = client.pump_until(TestClient::has_hello);
    let other = known_peer(&fixture, 9);

    let second = TestClient::bind(fixture.address);
    let pairing = pair_as_client(
        &second.transport,
        fixture.address,
        &pin(),
        ClientName::EMPTY,
        PairingTiming::from(&network()),
    );
    let reconnecting = reconnect_as_client(
        &second.transport,
        fixture.address,
        &other,
        ReconnectTiming::from(&network()),
    );
    let stranger = reconnect_as_client(
        &TestClient::bind(fixture.address).transport,
        fixture.address,
        &PeerRecord::new("stranger", rusplay_net::PeerSecret::from_bytes([7; 32])).unwrap(),
        ReconnectTiming::from(&network()),
    );

    assert!(started);
    assert!(matches!(
        pairing,
        Err(NetError::PairingRejected {
            reason: PairingRejection::Busy
        })
    ));
    assert!(matches!(
        reconnecting,
        Err(NetError::ReconnectRejected {
            reason: ReconnectRejection::Busy
        })
    ));
    assert!(matches!(
        stranger,
        Err(NetError::ReconnectRejected {
            reason: ReconnectRejection::Busy
        })
    ));
    assert!(client.pump_until(|client| client.frames.len() >= 2));
    assert_eq!(stream.stats().sessions_taken_over, 0);

    stream.stop().unwrap();
}

fn known_peer(fixture: &Fixture, byte: u8) -> PeerRecord {
    let record = PeerRecord::new(
        "other client",
        rusplay_net::PeerSecret::from_bytes([byte; 32]),
    )
    .unwrap();

    fixture
        .host
        .peers()
        .write()
        .remember(record.clone())
        .unwrap();

    record
}

fn forged_takeover(fixture: &Fixture, record: &PeerRecord) -> ReconnectRejection {
    let attacker = TestClient::bind(fixture.address);
    let mut initiator = ReconnectInitiator::new(record).unwrap();

    attacker.send_datagram(initiator.outgoing().unwrap());

    let mut buf = vec![0; usize::from(network().mtu)];

    let (len, _) = attacker
        .transport
        .recv_from_timeout(&mut buf, WAIT)
        .unwrap()
        .unwrap();

    assert!(matches!(
        ReconnectMessage::from_datagram(&buf[..len]),
        Ok(ReconnectMessage::Challenge { .. })
    ));

    initiator.handle(&buf[..len]).unwrap();

    let mut forged = initiator.outgoing().unwrap().to_vec();

    let last = forged.len() - 1;

    forged[last] ^= 0xFF;
    attacker.send_datagram(&forged);

    let (len, _) = attacker
        .transport
        .recv_from_timeout(&mut buf, WAIT)
        .unwrap()
        .unwrap();
    let Ok(ReconnectMessage::Rejected { reason, .. }) =
        ReconnectMessage::from_datagram(&buf[..len])
    else {
        panic!("expected a rejection");
    };

    reason
}

#[test]
fn the_session_peer_reconnecting_from_a_new_address_takes_the_session_over() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(2_000), fake_factory(&bitrate));
    let (mut first, record) = TestClient::pair(fixture.address);

    first.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    assert!(first.pump_until(|client| client.has_hello() && client.frames.len() >= 2));

    let ceiling = ControlMessage::BitrateCeiling {
        kbps: host_config().video.bitrate_kbps,
    };

    let mut restarted = TestClient::reconnect(fixture.address, &record);

    restarted.hello();

    let resumed = restarted.pump_until(|client| client.has_hello() && client.frames.len() >= 2);
    let told_the_ceiling = restarted.pump_until(|client| client.has(ceiling));

    first.pump(Duration::from_millis(200), |_| false);

    let frozen = first.frames.len();

    first.pump(Duration::from_millis(200), |_| false);

    assert!(first.has(ceiling));
    assert!(resumed);
    assert!(told_the_ceiling);
    assert_eq!(stream.client(), restarted.transport.local_addr().unwrap());
    assert_eq!(stream.stats().sessions_taken_over, 1);
    assert!(restarted.frames[0].keyframe);
    assert_eq!(
        restarted.formats.first().map(|(frames, _)| *frames),
        Some(0)
    );
    assert_eq!(first.frames.len(), frozen);

    stream.stop().unwrap();
}

#[test]
fn the_new_client_of_a_taken_over_session_controls_it() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(2_000), fake_factory(&bitrate));
    let (mut first, record) = TestClient::pair(fixture.address);

    first.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    assert!(first.pump_until(TestClient::has_hello));

    let mut restarted = TestClient::reconnect(fixture.address, &record);

    restarted.hello();

    assert!(restarted.pump_until(TestClient::has_hello));

    restarted.send(ControlMessage::Goodbye);

    assert!(wait_for_end(stream).is_ok());
}

#[test]
fn a_takeover_with_a_wrong_proof_is_rejected_and_the_session_is_untouched() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(2_000), fake_factory(&bitrate));
    let (mut client, record) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    assert!(client.pump_until(|client| client.has_hello() && client.frames.len() >= 2));

    let address = stream.client();

    let reason = forged_takeover(&fixture, &record);
    let before = client.frames.len();

    assert_eq!(reason, ReconnectRejection::Authentication);
    assert!(client.pump_until(|client| client.frames.len() >= before + 2));
    assert_eq!(stream.client(), address);
    assert_eq!(stream.stats().sessions_taken_over, 0);

    stream.stop().unwrap();
}

#[test]
fn a_peer_forgotten_in_the_store_file_cannot_reconnect_to_a_running_host() {
    let mut config = host_config();

    config.network.pairing_timeout_ms = 1_000;

    let fixture = Fixture::new(config);
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(40), fake_factory(&bitrate));
    let (mut client, record) = TestClient::pair(fixture.address);

    client.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    stream.stop().unwrap();

    let mut external = PeerStore::open(fixture.dir.path().join("paired-clients")).unwrap();

    external.forget(&record.id()).unwrap();

    let host = Arc::clone(&fixture.host);
    let accepting = thread::spawn(move || host.accept(None).map(|client| client.admission()));

    let returning = TestClient::bind(fixture.address);
    let result = reconnect_as_client(
        &returning.transport,
        fixture.address,
        &record,
        ReconnectTiming::from(&network()),
    );

    assert!(matches!(
        result,
        Err(NetError::ReconnectRejected {
            reason: ReconnectRejection::UnknownPeer
        })
    ));
    assert!(fixture.host.peers().read().is_empty());
    assert!(matches!(
        accepting.join().unwrap(),
        Err(HostError::AcceptTimeout(_))
    ));
}

#[test]
fn a_takeover_is_refused_while_the_peer_store_cannot_be_read() {
    let fixture = Fixture::new(host_config());
    let bitrate = Arc::new(AtomicU32::new(0));

    let serving = fixture.serve(Some(pin()), feed(2_000), fake_factory(&bitrate));
    let (mut first, record) = TestClient::pair(fixture.address);

    first.hello();

    let (_, stream) = serving.join().unwrap().unwrap();

    assert!(first.pump_until(|client| client.has_hello() && client.frames.len() >= 2));

    std::fs::write(
        fixture.dir.path().join("paired-clients"),
        b"\xff not a store",
    )
    .unwrap();

    let returning = TestClient::bind(fixture.address);
    let result = reconnect_as_client(
        &returning.transport,
        fixture.address,
        &record,
        ReconnectTiming::from(&network()),
    );

    assert!(matches!(
        result,
        Err(NetError::ReconnectRejected {
            reason: ReconnectRejection::Busy
        })
    ));
    assert_eq!(stream.stats().sessions_taken_over, 0);
    assert_eq!(stream.client(), first.transport.local_addr().unwrap());

    stream.stop().unwrap();
}

#[test]
fn accept_gives_up_after_the_pairing_timeout() {
    let mut config = host_config();

    config.network.pairing_timeout_ms = 50;

    let fixture = Fixture::new(config);

    assert!(matches!(
        fixture.host.accept(Some(pin())),
        Err(HostError::AcceptTimeout(_))
    ));
}
