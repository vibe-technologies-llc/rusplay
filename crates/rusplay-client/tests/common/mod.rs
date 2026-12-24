#![allow(dead_code)]

#[path = "../../src/hardware.rs"]
mod hardware;

use std::{
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_audio::{AudioEncoder, CODEC_THREAD_STACK_BYTES, OpusAudioEncoder};
use rusplay_client::{
    AudioInput, AudioOutput, AudioOutputStats, ClientError, ClientSession, ClientStream,
    Credentials, FrameSink, Gpu, Pin,
};
use rusplay_config::{Config, NetworkConfig, SoftwareDecoderConfig, VideoDecoderConfig};
use rusplay_core::{
    BitDepth, ChromaPacking, ChromaSiting, ChromaSubsampling, Codec, CodecFormat, ColorPrimaries,
    ColorRange, ColorSpace, FormatSet, PackedChroma, PixelFormat, Resolution, TransferFunction,
};
use rusplay_input::{InputEvent, InputRecord, StateRecord};
use rusplay_net::{
    ControlChannel, ControlConfig, ControlEvent, FecScheme, Packetizer, PairingResponder,
    PairingTiming, ReassembledFrame, Reassembler, ReassemblyEvent, ReassemblyLimits, Transport,
    TransportOptions, pair_as_host,
};
use rusplay_protocol::{
    ControlMessage, CursorMessage, InputAdmission, InputPacket, InputSequence, PacketHeader,
    ProtocolVersion, StreamDescription, StreamKind, VideoFrameHeader,
};

pub const PIN: &str = "482916";
pub const FIXTURE_WIDTH: u32 = 256;
pub const FIXTURE_HEIGHT: u32 = 144;

pub const DEFAULT_FRAMES: u32 = 24;
const IVF_HEADER_LEN: usize = 32;
const IVF_FRAME_HEADER_LEN: usize = 12;
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const TEST_DECODE_QUEUE_FRAMES: u8 = u8::MAX;
const AUDIO_INTERVAL: Duration = Duration::from_millis(5);
const AUDIO_PACKET_BUFFER: usize = 4000;
const POLL_INTERVAL: Duration = Duration::from_millis(1);
const FEC_DATA_SHARDS: u8 = 32;
const HOST_PAIRING_TIMEOUT_MS: u32 = 3_000;
const GOODBYE_LINGER: Duration = Duration::from_millis(200);
pub const HOST_CLOCK_SKEW: Duration = Duration::from_secs(3_600);

pub fn gpu() -> Option<Gpu> {
    static GPU: OnceLock<Option<Gpu>> = OnceLock::new();

    hardware::require(
        GPU.get_or_init(|| pollster::block_on(request_gpu()))
            .clone(),
        "a wgpu adapter and device",
    )
}

async fn request_gpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..wgpu::RequestAdapterOptions::default()
        })
        .await
        .ok()
        .filter(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu)?;
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await
        .ok()?;

    Some(Gpu::new(device, queue))
}

pub fn stream_description() -> StreamDescription {
    StreamDescription {
        generation: 1,
        codec: Codec::Av1,
        resolution: Resolution::new(FIXTURE_WIDTH, FIXTURE_HEIGHT),
        format: PixelFormat {
            chroma: ChromaSubsampling::Yuv420,
            depth: BitDepth::Eight,
        },
        color: ColorSpace {
            primaries: ColorPrimaries::DisplayP3,
            transfer: TransferFunction::Srgb,
            range: ColorRange::Full,
            ..ColorSpace::default()
        },
        configured: CodecFormat::new(
            Codec::Hevc,
            PixelFormat {
                chroma: ChromaSubsampling::Yuv422,
                depth: BitDepth::Eight,
            },
        ),
        siting: ChromaSiting::Left,
        packing: ChromaPacking::None,
    }
}

pub fn client_config() -> Config {
    let mut config = Config::default();

    config.video.codec = rusplay_config::CodecChoice::pinned(Codec::H264);
    config.video.decoder = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());
    config.video.decode_queue_frames = TEST_DECODE_QUEUE_FRAMES;
    config.network.bind_address = IpAddr::V4(Ipv4Addr::LOCALHOST);
    config.input.gamepads = false;

    config
}

pub fn pin() -> Pin {
    Pin::parse(PIN).unwrap()
}

pub fn fixture_frames() -> Vec<Vec<u8>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../rusplay-decode/tests/data/av1-420-8bit.ivf");
    let file =
        fs::read(&path).unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));

    assert_eq!(&file[..4], b"DKIF");

    let mut frames = Vec::new();
    let mut cursor = IVF_HEADER_LEN;

    while cursor + IVF_FRAME_HEADER_LEN <= file.len() {
        let size = u32::from_le_bytes(file[cursor..cursor + 4].try_into().unwrap());
        let start = cursor + IVF_FRAME_HEADER_LEN;

        let end = start + usize::try_from(size).unwrap();

        frames.push(file[start..end].to_vec());
        cursor = end;
    }

    frames
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub frame: u32,
    pub index: usize,
    pub parity: bool,
    pub frames_to_keyframe: usize,
}

pub type DropRule = Box<dyn Fn(Outgoing) -> bool + Send>;

pub struct HostOptions {
    pub frames: u32,
    pub frame_limit: Option<Arc<AtomicU32>>,
    pub drop: DropRule,
    pub goodbye: bool,
    pub audio: Vec<Vec<u8>>,
    pub audio_drop: Box<dyn Fn(u32) -> bool + Send>,
    pub cursor: Vec<CursorMessage>,
    pub gate: Option<Arc<AtomicBool>>,
    pub encodable: FormatSet,
    pub bitrate_ceiling_kbps: u32,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self {
            frames: DEFAULT_FRAMES,
            frame_limit: None,
            drop: Box::new(|_| false),
            goodbye: true,
            audio: Vec::new(),
            audio_drop: Box::new(|_| false),
            cursor: Vec::new(),
            gate: None,
            encodable: FormatSet::ALL,
            bitrate_ceiling_kbps: Config::default().video.bitrate_kbps,
        }
    }
}

pub struct TestHost {
    pub address: SocketAddr,
    pub received: Arc<Mutex<Vec<ControlMessage>>>,
    pub input: Arc<Mutex<Vec<InputRecord>>>,
    pub microphone: Arc<Mutex<Vec<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl TestHost {
    pub fn start(options: HostOptions) -> Self {
        let network = NetworkConfig {
            pairing_timeout_ms: HOST_PAIRING_TIMEOUT_MS,
            ..NetworkConfig::default()
        };
        let transport = Transport::bind(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            TransportOptions::from(&network),
        )
        .unwrap();
        let address = transport.local_addr().unwrap();
        let received = Arc::new(Mutex::new(Vec::new()));
        let input = Arc::new(Mutex::new(Vec::new()));
        let microphone = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let thread = {
            let received = Arc::clone(&received);
            let input = Arc::clone(&input);
            let microphone = Arc::clone(&microphone);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                let sinks = Sinks {
                    received: &received,
                    input: &input,
                    microphone: &microphone,
                };

                serve(&transport, &network, &options, &sinks, &stop);
            })
        };

        Self {
            address,
            received,
            input,
            microphone,
            stop,
            thread: Some(thread),
        }
    }

    pub fn messages(&self) -> Vec<ControlMessage> {
        self.received.lock().clone()
    }

    pub fn input_events(&self) -> Vec<InputEvent> {
        self.input
            .lock()
            .iter()
            .filter_map(|record| match record {
                InputRecord::Event(event) => Some(*event),
                InputRecord::State(_) => None,
            })
            .collect()
    }

    pub fn microphone_frames(&self) -> Vec<ReassembledFrame> {
        let mut reassembler = Reassembler::new(StreamKind::Microphone, ReassemblyLimits::default());
        let mut events = Vec::new();

        for datagram in self.microphone.lock().iter() {
            reassembler
                .push(datagram, Instant::now(), &mut events)
                .unwrap();
        }

        events
            .into_iter()
            .filter_map(|event| match event {
                ReassemblyEvent::Frame(frame) => Some(frame),
                _ => None,
            })
            .collect()
    }

    pub fn wait_for_microphone(&self, timeout: Duration, count: usize) -> bool {
        let deadline = Instant::now() + timeout;

        while Instant::now() < deadline {
            if self.microphone.lock().len() >= count {
                return true;
            }

            thread::sleep(POLL_INTERVAL);
        }
        false
    }

    pub fn state_records(&self) -> Vec<StateRecord> {
        self.input
            .lock()
            .iter()
            .filter_map(|record| match record {
                InputRecord::State(state) => Some(*state),
                InputRecord::Event(_) => None,
            })
            .collect()
    }

    pub fn wait_for_state(&self, timeout: Duration, wanted: impl Fn(&StateRecord) -> bool) -> bool {
        let deadline = Instant::now() + timeout;

        while Instant::now() < deadline {
            if self.state_records().iter().any(&wanted) {
                return true;
            }

            thread::sleep(POLL_INTERVAL);
        }
        false
    }

    pub fn wait_for_input(&self, timeout: Duration, count: usize) -> bool {
        let deadline = Instant::now() + timeout;

        while Instant::now() < deadline {
            if self.input_events().len() >= count {
                return true;
            }

            thread::sleep(POLL_INTERVAL);
        }
        false
    }

    pub fn bitrate_hints(&self) -> Vec<u32> {
        self.received
            .lock()
            .iter()
            .filter_map(|message| match message {
                ControlMessage::BitrateHint { kbps } => Some(*kbps),
                _ => None,
            })
            .collect()
    }

    pub fn wait_for(&self, timeout: Duration, matches: impl Fn(&ControlMessage) -> bool) -> bool {
        let deadline = Instant::now() + timeout;

        while Instant::now() < deadline {
            if self.received.lock().iter().any(&matches) {
                return true;
            }

            thread::sleep(POLL_INTERVAL);
        }
        false
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);

        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

struct Sinks<'a> {
    received: &'a Mutex<Vec<ControlMessage>>,
    input: &'a Mutex<Vec<InputRecord>>,
    microphone: &'a Mutex<Vec<Vec<u8>>>,
}

struct Extras {
    audio: Packetizer,
    cursor: Packetizer,
    audio_index: usize,
    audio_next_send: Instant,
    cursor_index: usize,
    cursor_next_send: Instant,
}

impl Extras {
    fn new(transport: &Transport, client: &SocketAddr) -> Self {
        let packetizer = |stream| {
            Packetizer::new(stream, transport.max_datagram_len(client), FecScheme::None).unwrap()
        };

        Self {
            audio: packetizer(StreamKind::Audio),
            cursor: packetizer(StreamKind::Cursor),
            audio_index: 0,
            audio_next_send: Instant::now(),
            cursor_index: 0,
            cursor_next_send: Instant::now(),
        }
    }

    fn done(&self, options: &HostOptions) -> bool {
        self.audio_index == options.audio.len() && self.cursor_index == options.cursor.len()
    }

    fn send_due(&mut self, transport: &Transport, client: SocketAddr, options: &HostOptions) {
        let now = Instant::now();

        if self.audio_index < options.audio.len() && now >= self.audio_next_send {
            let number = u32::try_from(self.audio_index).unwrap();

            if !(options.audio_drop)(number) {
                let datagrams = self
                    .audio
                    .packetize(number, false, &options.audio[self.audio_index])
                    .unwrap();

                for datagram in datagrams {
                    transport.send_to(&datagram, client).unwrap();
                }
            }

            self.audio_index += 1;
            self.audio_next_send += AUDIO_INTERVAL;
        }

        if self.cursor_index < options.cursor.len() && now >= self.cursor_next_send {
            let mut encoded = Vec::new();

            options.cursor[self.cursor_index]
                .encode(&mut encoded)
                .unwrap();

            let number = u32::try_from(self.cursor_index).unwrap();

            for datagram in self.cursor.packetize(number, false, &encoded).unwrap() {
                transport.send_to(&datagram, client).unwrap();
            }

            self.cursor_index += 1;
            self.cursor_next_send += FRAME_INTERVAL;
        }
    }
}

fn record_input(datagram: &[u8], sequence: &mut InputSequence, input: &Mutex<Vec<InputRecord>>) {
    let packet = InputPacket::read(datagram).unwrap();
    let decode = |records: rusplay_protocol::InputRecords<'_>| {
        records
            .map(|record| InputRecord::decode(record.unwrap()).unwrap())
            .collect::<Vec<_>>()
    };

    let mut input = input.lock();
    match sequence.admit(packet.sequence) {
        InputAdmission::Stale => {}
        InputAdmission::Current => input.extend(decode(packet.current_records())),

        InputAdmission::PreviousAndCurrent => {
            input.extend(decode(packet.previous_records()));
            input.extend(decode(packet.current_records()));
        }
    }
}

fn answer_hello(
    control: &mut ControlChannel,
    transport: &Transport,
    client: SocketAddr,
    options: &HostOptions,
    describe: bool,
) {
    let hello = ControlMessage::Hello {
        version: ProtocolVersion::CURRENT,
        formats: options.encodable,
        packed: PackedChroma::NONE,
    };

    let ceiling = ControlMessage::BitrateCeiling {
        kbps: options.bitrate_ceiling_kbps,
    };

    control.send(hello, Instant::now()).ok();
    control.send(ceiling, Instant::now()).ok();

    if describe {
        control
            .send(
                ControlMessage::StreamFormat(stream_description()),
                Instant::now(),
            )
            .ok();
    }

    control.flush(transport, client).ok();
}

fn frame_count(options: &HostOptions) -> u32 {
    options
        .frame_limit
        .as_ref()
        .map_or(options.frames, |limit| limit.load(Ordering::Acquire))
}

fn gate_open(options: &HostOptions) -> bool {
    options
        .gate
        .as_ref()
        .is_none_or(|gate| gate.load(Ordering::Acquire))
}

fn answer_ping(control: &mut ControlChannel, sent_micros: u64, host_micros: u64) {
    let pong = ControlMessage::ClockPong {
        sent_micros,
        host_micros,
    };

    control.send(pong, Instant::now()).ok();
}

fn send_datagrams(
    transport: &Transport,
    client: SocketAddr,
    datagrams: &[Vec<u8>],
    (frame, frames_to_keyframe): (u32, usize),
    drop: &DropRule,
) {
    let mut data_index = 0;
    let mut parity_index = 0;

    for datagram in datagrams {
        let parity = PacketHeader::read(datagram).unwrap().stream == StreamKind::Fec;
        let index = if parity {
            &mut parity_index
        } else {
            &mut data_index
        };

        let outgoing = Outgoing {
            frame,
            index: *index,
            parity,
            frames_to_keyframe,
        };

        *index += 1;

        if !drop(outgoing) {
            transport.send_to(datagram, client).unwrap();
        }
    }
}

fn route(
    datagram: &[u8],
    control: &mut ControlChannel,
    events: &mut Vec<ControlEvent>,
    input_sequence: &mut InputSequence,
    sinks: &Sinks<'_>,
) {
    match PacketHeader::read(datagram).map(|header| header.stream) {
        Ok(StreamKind::Control) => {
            control
                .handle_datagram(datagram, Instant::now(), events)
                .ok();
        }

        Ok(StreamKind::Input) => record_input(datagram, input_sequence, sinks.input),
        Ok(StreamKind::Microphone) => sinks.microphone.lock().push(datagram.to_vec()),
        _ => {}
    }
}

fn serve(
    transport: &Transport,
    network: &NetworkConfig,
    options: &HostOptions,
    sinks: &Sinks<'_>,
    stop: &AtomicBool,
) {
    let mut responder = PairingResponder::new(pin(), network.pairing_max_attempts);

    let Ok((client, outcome)) =
        pair_as_host(transport, &mut responder, PairingTiming::from(network))
    else {
        return;
    };

    transport.install_session(&outcome.keys);

    let fixture = fixture_frames();
    let mut control = ControlChannel::new(ControlConfig::from(network));
    let mut packetizer = Packetizer::new(
        StreamKind::Video,
        transport.max_datagram_len(&client),
        FecScheme::for_overhead(FEC_DATA_SHARDS, network.fec_overhead_percent),
    )
    .unwrap();
    let mut extras = Extras::new(transport, &client);
    let mut input_sequence = InputSequence::new();
    let mut events = Vec::new();
    let mut buf = vec![0; usize::from(network.mtu)];
    let mut streaming = false;
    let mut next_frame = 0_u32;
    let mut fixture_index = 0_usize;
    let mut next_send = Instant::now();
    let mut finished_at: Option<Instant> = None;
    let mut live = false;
    let started = Instant::now();
    let host_micros = || u64::try_from((started.elapsed() + HOST_CLOCK_SKEW).as_micros()).unwrap();
    let mut payload = Vec::new();

    while !stop.load(Ordering::Relaxed) {
        if let Ok(Some((len, from))) = transport.recv_from_timeout(&mut buf, POLL_INTERVAL)
            && from == client
        {
            route(
                &buf[..len],
                &mut control,
                &mut events,
                &mut input_sequence,
                sinks,
            );
        }

        control.poll(Instant::now(), &mut events);

        for event in events.drain(..) {
            let ControlEvent::Received(message) = event else {
                continue;
            };

            sinks.received.lock().push(message);
            match message {
                ControlMessage::Hello { .. } => {
                    answer_hello(&mut control, transport, client, options, !streaming);
                    streaming = true;
                }

                ControlMessage::RequestKeyframe { .. } | ControlMessage::RequestRecovery { .. } => {
                    fixture_index = 0;
                }

                ControlMessage::ClockPing { sent_micros } => {
                    answer_ping(&mut control, sent_micros, host_micros());
                }

                _ => {}
            }
        }

        if streaming && !live && gate_open(options) {
            live = true;
            next_send = Instant::now();
        }

        if live && next_frame < frame_count(options) && Instant::now() >= next_send {
            let keyframe = fixture_index == 0;

            payload.clear();
            VideoFrameHeader {
                captured_micros: host_micros(),
                recovers_from: None,
                stacked: None,
            }
            .write(&mut payload);
            payload.extend_from_slice(&fixture[fixture_index]);

            let datagrams = packetizer
                .packetize(next_frame, keyframe, &payload)
                .unwrap();
            let at = (next_frame, fixture.len() - fixture_index);

            send_datagrams(transport, client, &datagrams, at, &options.drop);

            next_frame += 1;
            fixture_index = (fixture_index + 1) % fixture.len();
            next_send += FRAME_INTERVAL;
        }

        if live {
            extras.send_due(transport, client, options);
        }

        let media_done = next_frame == frame_count(options) && extras.done(options);

        if media_done && options.goodbye && finished_at.is_none() {
            control.send(ControlMessage::Goodbye, Instant::now()).ok();
            finished_at = Some(Instant::now());
        }

        if finished_at.is_some_and(|at| at.elapsed() >= GOODBYE_LINGER) {
            control.flush(transport, client).ok();
            return;
        }

        control.flush(transport, client).ok();
    }
}

pub fn download(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<[u16; 4]> {
    let (width, height) = (texture.width(), texture.height());
    let texel_bytes = 8;

    let row_bytes = (width * texel_bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rusplay-client-test-readback"),
        size: u64::from(row_bytes * height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let mut encoder = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);

    staging.map_async(wgpu::MapMode::Read, .., |result| {
        result.expect("readback buffer maps");
    });
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("device finishes the readback");

    let bytes = staging
        .get_mapped_range(..)
        .expect("mapped range is readable")
        .to_vec();

    bytes
        .chunks_exact(row_bytes as usize)
        .flat_map(|row| {
            row[..(width * texel_bytes) as usize]
                .as_chunks::<8>()
                .0
                .to_vec()
        })
        .map(|texel| {
            std::array::from_fn(|channel| {
                u16::from_le_bytes([texel[2 * channel], texel[2 * channel + 1]])
            })
        })
        .collect()
}

pub fn opus_packets(count: u32) -> Vec<Vec<u8>> {
    thread::Builder::new()
        .stack_size(CODEC_THREAD_STACK_BYTES)
        .spawn(move || {
            let config = rusplay_config::AudioConfig::default();
            let mut encoder = OpusAudioEncoder::new(&config).unwrap();

            let samples = encoder.frame_samples() * usize::from(config.channels.channel_count());

            (0..count)
                .map(|number| {
                    let tone: Vec<f32> = (0..samples)
                        .map(|index| {
                            let phase = f32::from(u16::try_from(index).unwrap())
                                + f32::from(u16::try_from(number).unwrap()) * 7.0;
                            (phase * 0.05).sin() * 0.5
                        })
                        .collect();
                    let mut packet = vec![0; AUDIO_PACKET_BUFFER];

                    let written = encoder.encode(&tone, &mut packet).unwrap();

                    packet.truncate(written);
                    packet
                })
                .collect()
        })
        .unwrap()
        .join()
        .unwrap()
}

#[derive(Clone, Default)]
pub struct CapturedAudio {
    pub samples: Arc<Mutex<Vec<f32>>>,
}

impl AudioOutput for CapturedAudio {
    fn submit(&mut self, pcm: &[f32]) -> Result<usize, rusplay_audio::AudioError> {
        self.samples.lock().extend_from_slice(pcm);
        Ok(0)
    }

    fn stats(&self) -> AudioOutputStats {
        AudioOutputStats::default()
    }
}

pub fn connect_with_microphone(
    session: &ClientSession,
    host: SocketAddr,
    credentials: &Credentials,
    gpu: Gpu,
    sink: impl FrameSink,
    microphone: Box<dyn AudioInput>,
) -> Result<ClientStream, ClientError> {
    session.connect_with_devices(host, credentials, gpu, sink, None, Some(microphone))
}

pub fn connect_silent(
    session: &ClientSession,
    host: SocketAddr,
    credentials: &Credentials,
    gpu: Gpu,
    sink: impl FrameSink,
) -> Result<ClientStream, ClientError> {
    session.connect_with_audio(host, credentials, gpu, sink, None)
}
