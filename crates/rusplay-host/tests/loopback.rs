#![recursion_limit = "256"]

#[path = "../src/hardware.rs"]
mod hardware;

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_audio::AudioError;
use rusplay_capture::{CaptureError, CursorBitmap, CursorUpdate, Publisher, Subscriber, latest};
use rusplay_client::{
    AudioOutput, AudioOutputStats, ClientError, ClientSession, ClientStream, Credentials,
    LatestFrame, PresentedFrame, QualityState,
};
use rusplay_clipboard::{ClipboardBackend, MemoryClipboard};
use rusplay_config::{
    ChromaChoice, ClipboardDirection, Config, SoftwareDecoderConfig, SvtAv1Config, VaapiConfig,
    VaapiDecoderConfig, VideoDecoderConfig, VideoEncoderConfig, X265Config,
};
use rusplay_core::{
    BitDepth, ChromaPacking, ChromaSubsampling, Codec, CodecFormat, ColorSpace, PixelFormat,
    Resolution, Timestamp, TransferFunction,
};
use rusplay_host::{
    AudioSource, CaptureFeed, ClipboardOpener, DrmFourcc, Frame, FrameBuffer, FrameSource, Gpu,
    HostError, HostSession, HostStats, InputFeed, InputTarget, PeerStore, Pin,
};
use rusplay_input::{InputError, InputEvent, PadFeedback};
use rusplay_protocol::StreamDescription;
use tempfile::TempDir;

const PIN: &str = "771205";
const SOURCE: Resolution = Resolution::new(320, 192);
const SOURCE_INTERVAL: Duration = Duration::from_millis(16);
const WAIT: Duration = Duration::from_secs(20);
const GREY: u8 = 128;
const GREY_LINEAR: f32 = 0.2158;
const LINEAR_TOLERANCE: f32 = 0.03;
const BOX_SIZE: u32 = 32;
const FRAMES_TO_SEE: usize = 12;
const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const SVT_AV1_MIN_CHROMA: ChromaSubsampling = ChromaSubsampling::Yuv420;
const TONE_AMPLITUDE: f32 = 0.5;
const TONE_STEP: f32 = 0.05;
const AUDIO_SAMPLES_TO_HEAR: usize = 48_000;
const CURSOR_TARGET_X: i32 = 77;
const CURSOR_SIZE: u32 = 4;
const CURSOR_FILL: u8 = 211;
const HELD_KEY: u32 = 30;
const SNAPSHOT_INTERVAL_MS: u16 = 40;
const SNAPSHOTS_TO_SEE: u64 = 2;

#[derive(Clone, Default)]
struct RecordedInput(Arc<Mutex<Vec<InputEvent>>>);

impl InputTarget for RecordedInput {
    fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
        self.0.lock().push(event);
        Ok(())
    }

    fn service(&mut self, _feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
        Ok(())
    }
}

struct MovingBox {
    index: u32,
    cursor: Subscriber<CursorUpdate>,
}

struct Tone {
    next: Instant,
    interval: Duration,
    phase: f32,
}

impl AudioSource for Tone {
    fn read_frame(&mut self, frame: &mut [f32], timeout: Duration) -> Result<bool, AudioError> {
        let wait = self.next.saturating_duration_since(Instant::now());

        if wait > timeout {
            thread::sleep(timeout);
            return Ok(false);
        }

        thread::sleep(wait);

        for pair in frame.as_chunks_mut::<2>().0 {
            pair.fill((self.phase * TONE_STEP).sin() * TONE_AMPLITUDE);
            self.phase += 1.0;
        }

        self.next += self.interval;

        Ok(true)
    }
}

#[derive(Clone, Default)]
struct HeardAudio {
    samples: Arc<Mutex<Vec<f32>>>,
}

impl AudioOutput for HeardAudio {
    fn submit(&mut self, pcm: &[f32]) -> Result<usize, AudioError> {
        self.samples.lock().extend_from_slice(pcm);
        Ok(0)
    }

    fn stats(&self) -> AudioOutputStats {
        AudioOutputStats::default()
    }
}

fn cursor_update(x: i32, bitmap: Option<CursorBitmap>) -> CursorUpdate {
    CursorUpdate {
        x,
        y: x / 2,
        visible: true,
        bitmap,
    }
}

fn cursor_bitmap() -> CursorBitmap {
    CursorBitmap {
        width: CURSOR_SIZE,
        height: CURSOR_SIZE,
        hotspot_x: 1,
        hotspot_y: 2,
        rgba: vec![CURSOR_FILL; (CURSOR_SIZE * CURSOR_SIZE * 4) as usize],
    }
}

fn publish(publisher: &Publisher<CursorUpdate>, update: CursorUpdate) {
    publisher.merge(update, CursorUpdate::absorb);
}

impl FrameSource for MovingBox {
    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        Some(self.cursor.clone())
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        thread::sleep(SOURCE_INTERVAL.min(timeout));
        self.index += 1;

        let stride = SOURCE.width * 4;
        let mut data = vec![GREY; (stride * SOURCE.height) as usize];
        let left = (self.index * 4) % (SOURCE.width - BOX_SIZE);

        for y in 0..BOX_SIZE {
            for x in left..left + BOX_SIZE {
                let at = (y * stride + x * 4) as usize;

                data[at..at + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }

        Ok(Some(Frame {
            resolution: SOURCE,
            format: DrmFourcc::from_code(*b"XR24"),
            color: ColorSpace {
                transfer: TransferFunction::Srgb,
                ..ColorSpace::default()
            },
            timestamp: Timestamp::from_micros(u64::from(self.index) * 16_000),
            buffer: FrameBuffer::Shm {
                data: data.into(),
                stride,
            },
        }))
    }
}

fn host_config(encoder: VideoEncoderConfig) -> Config {
    let mut config = Config::default();

    config.network.bind_address = LOCALHOST;
    config.network.port = 0;
    config.video.codec = rusplay_config::CodecChoice::pinned(Codec::Av1);
    config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(PixelFormat {
        chroma: SVT_AV1_MIN_CHROMA,
        depth: BitDepth::Eight,
    });
    config.video.encoder = encoder;
    config
}

fn client_decodes(codec: Codec) -> bool {
    rusplay_decode::capabilities(&client_config().video.decoder).is_ok_and(|capabilities| {
        capabilities
            .formats()
            .iter()
            .any(|format| format.codec == codec)
    })
}

fn client_config() -> Config {
    let mut config = Config::default();

    config.network.bind_address = LOCALHOST;
    config.video.codec = rusplay_config::CodecChoice::pinned(Codec::H264);
    config.video.decoder = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());
    config.video.decode_queue_frames = u8::MAX;
    config.input.snapshot_interval_ms = SNAPSHOT_INTERVAL_MS;
    config.input.gamepads = false;
    config
}

fn supported(config: &Config) -> bool {
    hardware::encoder_supports_configured_format(config)
}

fn open_gpu() -> Option<Gpu> {
    hardware::require(Gpu::open().ok(), "a wgpu device")
}

fn bind_host(config: Config, dir: &TempDir, input: &RecordedInput) -> Arc<HostSession> {
    let store = PeerStore::open(dir.path().join("paired-clients")).unwrap();
    let input = input.clone();
    let injector = InputFeed::spawn(&config.network, move || Ok(input)).unwrap();

    let session = HostSession::bind(config, store)
        .unwrap()
        .with_input(injector)
        .with_audio_source(Arc::new(|config| {
            let samples = config.opus.frame_duration.samples_at(config.sample_rate);
            let nanos = samples as u64 * 1_000_000_000 / u64::from(config.sample_rate.hz());

            Ok(Box::new(Tone {
                next: Instant::now(),
                interval: Duration::from_nanos(nanos),
                phase: 0.0,
            }) as Box<dyn AudioSource>)
        }));

    Arc::new(session)
}

fn serve_in_background(
    host: &Arc<HostSession>,
    gpu: Gpu,
    feed: Arc<CaptureFeed>,
) -> thread::JoinHandle<Result<HostStats, HostError>> {
    let host = Arc::clone(host);

    thread::spawn(move || {
        let client = host.accept(Some(Pin::parse(PIN).unwrap()))?;
        let stream = host.serve(&client, gpu, &feed)?;
        let deadline = Instant::now() + WAIT;

        while !stream.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }

        let stats = stream.stats();
        stream.wait().map(|()| stats)
    })
}

fn loudest(samples: &Mutex<Vec<f32>>) -> f32 {
    samples
        .lock()
        .iter()
        .fold(0.0, |peak: f32, sample| peak.max(sample.abs()))
}

fn press_held_key(stream: &ClientStream, injected: &RecordedInput, deadline: Instant) {
    stream.input().send(InputEvent::Key {
        keycode: HELD_KEY,
        pressed: true,
    });

    while Instant::now() < deadline
        && (injected.0.lock().is_empty() || stream.stats().input_snapshots_sent < SNAPSHOTS_TO_SEE)
    {
        thread::sleep(Duration::from_millis(5));
    }
}

fn assert_held_key_pressed_then_released(injected: &[InputEvent]) {
    let key = |pressed| InputEvent::Key {
        keycode: HELD_KEY,
        pressed,
    };

    assert_eq!(injected, [key(true), key(false)]);
}

fn stream_through_the_real_client(encoder: VideoEncoderConfig) {
    let config = host_config(encoder);

    if !supported(&config) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let injected = RecordedInput::default();

    let host = bind_host(config, &dir, &injected);
    let address = host.local_addr().unwrap();
    let (publisher, subscriber) = latest();

    publish(&publisher, cursor_update(1, Some(cursor_bitmap())));

    let feed = CaptureFeed::new(MovingBox {
        index: 0,
        cursor: subscriber,
    });
    let serving = serve_in_background(&host, gpu.clone(), feed);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let latest = LatestFrame::new();
    let sink = {
        let seen = Arc::clone(&seen);
        let latest = latest.clone();
        move |frame: PresentedFrame| {
            seen.lock()
                .push((frame.frame, frame.keyframe, frame.resolution()));
            rusplay_client::FrameSink::present(&mut latest.clone(), frame);
        }
    };
    let client_gpu = client_gpu(&gpu);
    let heard = HeardAudio::default();
    let session = ClientSession::new(client_config());

    let stream = session
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu,
            sink,
            Some(Box::new(heard.clone())),
        )
        .unwrap();
    let cursor = stream.cursor();

    let deadline = Instant::now() + WAIT;
    let mut step = 0;

    while Instant::now() < deadline
        && (seen.lock().len() < FRAMES_TO_SEE
            || heard.samples.lock().len() < AUDIO_SAMPLES_TO_HEAR
            || cursor
                .latest()
                .is_none_or(|state| state.x != CURSOR_TARGET_X))
    {
        step = (step + 1).min(CURSOR_TARGET_X);
        publish(&publisher, cursor_update(step, None));
        thread::sleep(Duration::from_millis(5));
    }

    press_held_key(&stream, &injected, deadline);

    let frame = latest.take().unwrap();
    let texels = download(&gpu, &frame.texture);

    drop(frame);

    let client_stats = stream.stats();
    let cursor_state = cursor.latest().unwrap();

    stream.stop().unwrap();

    let host_stats = serving.join().unwrap().unwrap();
    let loudest = loudest(&heard.samples);
    let injected = injected.0.lock().clone();

    let seen = seen.lock().clone();
    let corner = texels[(SOURCE.height as usize - 1) * SOURCE.width as usize];

    assert!(seen.len() >= FRAMES_TO_SEE);
    assert!(
        seen[0].1
            || client_stats.frames_superseded + client_stats.frames_unpresented
                >= u64::from(seen[0].0)
    );
    assert!(host_stats.keyframes_sent >= 1);
    assert!(seen.iter().all(|(_, _, resolution)| *resolution == SOURCE));
    assert!(seen.windows(2).all(|pair| pair[0].0 < pair[1].0));
    assert!(host_stats.frames_sent >= FRAMES_TO_SEE as u64);
    assert!(host_stats.audio_packets_sent >= client_stats.audio_packets_received);
    assert!(client_stats.audio_packets_received > 0);
    assert_eq!(client_stats.audio_decode_errors, 0);
    assert!(loudest > TONE_AMPLITUDE / 2.0);

    assert_held_key_pressed_then_released(&injected);

    assert!(client_stats.input_snapshots_sent >= SNAPSHOTS_TO_SEE);
    assert!(host_stats.input_state_records >= 3);
    assert_eq!(cursor_state.space, SOURCE);
    assert_eq!(cursor_state.x, CURSOR_TARGET_X);
    assert_eq!(cursor_state.y, CURSOR_TARGET_X / 2);

    let image = cursor_state.image.unwrap();

    assert_eq!((image.width, image.height), (4, 4));
    assert!(image.rgba.iter().all(|byte| *byte == CURSOR_FILL));

    for channel in &corner[..3] {
        assert!(
            (channel - GREY_LINEAR).abs() < LINEAR_TOLERANCE,
            "grey arrived as {corner:?}"
        );
    }
}

#[test]
fn svt_av1_frames_reach_the_client_session() {
    stream_through_the_real_client(VideoEncoderConfig::SvtAv1(SvtAv1Config::default()));
}

#[test]
fn vaapi_frames_reach_the_client_session() {
    stream_through_the_real_client(VideoEncoderConfig::Vaapi(VaapiConfig::default()));
}

fn download(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<[f32; 4]> {
    let (width, height) = (texture.width(), texture.height());
    let texel_bytes = 8;

    let row_bytes = (width * texel_bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rusplay-host-test-readback"),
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
                f16_to_f32(u16::from_le_bytes([
                    texel[2 * channel],
                    texel[2 * channel + 1],
                ]))
            })
        })
        .collect()
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let mantissa = f32::from(bits & 0x3ff);

    sign * match exponent {
        0 => mantissa * 2f32.powi(-24),
        _ => (1.0 + mantissa / 1024.0) * 2f32.powi(exponent - 15),
    }
}

fn moving_box_feed() -> Arc<CaptureFeed> {
    let (_publisher, subscriber) = latest();

    CaptureFeed::new(MovingBox {
        index: 0,
        cursor: subscriber,
    })
}

fn client_gpu(gpu: &Gpu) -> rusplay_client::Gpu {
    rusplay_client::Gpu::with_faults(gpu.device.clone(), gpu.queue.clone(), gpu.faults.clone())
}

fn encodes_anything(config: &Config) -> bool {
    let encodes = rusplay_encode::capabilities(&config.video.encoder)
        .is_ok_and(|capabilities| !capabilities.format_set().is_empty());

    if !encodes {
        hardware::unsupported("an encoder with any format");
    }

    encodes
}

#[test]
fn a_format_the_encoder_lacks_falls_back_and_the_client_sees_it() {
    let mut config = host_config(VideoEncoderConfig::SvtAv1(SvtAv1Config::default()));
    let configured = CodecFormat::new(
        Codec::Av1,
        PixelFormat {
            chroma: ChromaSubsampling::Yuv444,
            depth: BitDepth::Eight,
        },
    );

    config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(configured.format);

    let fallback = CodecFormat::new(
        Codec::Av1,
        PixelFormat {
            chroma: SVT_AV1_MIN_CHROMA,
            depth: BitDepth::Eight,
        },
    );
    let encodes_fallback = rusplay_encode::capabilities(&config.video.encoder).is_ok_and(|caps| {
        caps.supports(fallback.codec, fallback.format)
            && !caps.supports(configured.codec, configured.format)
    });

    if !encodes_fallback {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let host = bind_host(config, &dir, &RecordedInput::default());
    let address = host.local_addr().unwrap();

    let serving = serve_in_background(&host, gpu.clone(), moving_box_feed());
    let session = ClientSession::new(client_config());

    let stream = session
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu(&gpu),
            LatestFrame::new(),
            None,
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;

    while stream.stream_format().is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    let described = stream.stream_format();

    stream.stop().unwrap();
    serving.join().unwrap().unwrap();

    let described = described.expect("the host never described the stream");

    assert!(described.is_fallback());
    assert_eq!(described.carried(), fallback);
    assert_eq!(described.configured, configured);
}

#[test]
fn a_client_asking_for_quality_gets_reports_of_the_encoded_stream() {
    let config = host_config(VideoEncoderConfig::Vaapi(VaapiConfig::default()));

    if !supported(&config) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let host = bind_host(config, &dir, &RecordedInput::default());
    let address = host.local_addr().unwrap();

    let serving = serve_in_background(&host, gpu.clone(), moving_box_feed());
    let mut client = client_config();

    client.video.quality_metrics = true;

    let stream = ClientSession::new(client)
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu(&gpu),
            LatestFrame::new(),
            None,
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;

    while stream.stats().quality_report.is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    let stats = stream.stats();

    stream.set_quality_metrics(false);

    let turned_off = stream.stats();

    stream.stop().unwrap();
    serving.join().unwrap().unwrap();

    let report = stats
        .quality_report
        .expect("the host sent no quality report");

    assert_eq!(stats.quality, QualityState::Reported);
    assert!(report.psnr.luma.decibels().value() > 30.0, "{report:?}");
    assert!(report.xpsnr.luma.decibels().value() > 30.0, "{report:?}");
    assert_eq!(turned_off.quality, QualityState::Off);
    assert!(turned_off.quality_report.is_none());
}

struct SteeredSession {
    client: rusplay_client::ClientStats,
    host: HostStats,
}

fn stream_until_the_client_steers(host_kbps: u32, client_kbps: u32) -> Option<SteeredSession> {
    let mut config = host_config(VideoEncoderConfig::Vaapi(VaapiConfig::default()));

    config.video.bitrate_kbps = host_kbps;

    if !supported(&config) {
        return None;
    }

    let gpu = open_gpu()?;
    let dir = TempDir::new().unwrap();
    let host = bind_host(config, &dir, &RecordedInput::default());
    let address = host.local_addr().unwrap();

    let serving = serve_in_background(&host, gpu.clone(), moving_box_feed());
    let mut client = client_config();

    client.video.bitrate_kbps = client_kbps;

    let stream = ClientSession::new(client)
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu(&gpu),
            LatestFrame::new(),
            None,
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let steering = |stats: &rusplay_client::ClientStats| {
        stats.bitrate_target_kbps.is_some() && stats.bitrate_hints_sent >= 1
    };

    while !steering(&stream.stats()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    let client = stream.stats();

    stream.stop().unwrap();

    let host = serving.join().unwrap().unwrap();

    Some(SteeredSession { client, host })
}

#[test]
fn a_host_configured_above_the_client_streams_at_what_the_client_prefers() {
    let Some(session) = stream_until_the_client_steers(150_000, 80_000) else {
        return;
    };

    assert!(session.client.bitrate_hints_sent >= 1);
    assert!(
        session
            .client
            .bitrate_target_kbps
            .is_some_and(|kbps| kbps <= 80_000),
        "{:?}",
        session.client.bitrate_target_kbps
    );
    assert!(
        session
            .host
            .bitrate_target_kbps
            .is_some_and(|kbps| kbps <= 80_000),
        "{:?}",
        session.host.bitrate_target_kbps
    );
    assert_eq!(session.host.bitrate_hints_clamped, 0);
}

#[test]
fn a_host_configured_below_the_client_is_never_raised_above_its_own_bitrate() {
    let Some(session) = stream_until_the_client_steers(40_000, 80_000) else {
        return;
    };

    assert!(
        session
            .client
            .bitrate_target_kbps
            .is_some_and(|kbps| kbps <= 40_000),
        "{:?}",
        session.client.bitrate_target_kbps
    );
    assert!(
        session
            .host
            .bitrate_target_kbps
            .is_some_and(|kbps| kbps <= 40_000),
        "{:?}",
        session.host.bitrate_target_kbps
    );
    assert_eq!(session.host.bitrate_hints_clamped, 1);
    assert_eq!(session.client.host_limit_kbps, Some(40_000));
}

#[test]
fn a_host_and_client_without_a_shared_format_both_refuse() {
    if client_decodes(Codec::Hevc) {
        return;
    }

    let config = host_config(VideoEncoderConfig::X265(X265Config::default()));

    if !encodes_anything(&config) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let host = bind_host(config, &dir, &RecordedInput::default());
    let address = host.local_addr().unwrap();

    let serving = serve_in_background(&host, gpu.clone(), moving_box_feed());
    let session = ClientSession::new(client_config());

    let connected = session.connect_with_audio(
        address,
        &Credentials::Pin(Pin::parse(PIN).unwrap()),
        client_gpu(&gpu),
        LatestFrame::new(),
        None,
    );
    let served = serving.join().unwrap();

    assert!(matches!(
        connected,
        Err(ClientError::NoCommonFormat { decodable, encodable })
            if decodable.iter().all(|format| format.codec == Codec::Av1)
                && encodable.iter().all(|format| format.codec == Codec::Hevc)
    ));
    assert!(matches!(served, Err(HostError::NoCommonFormat { .. })));
}

const STRIPES: Resolution = Resolution::new(401, 225);
const SMALLER: Resolution = Resolution::new(320, 180);
const PURE: f32 = 0.6;
const STREAMED_STRIPES: u64 = 30;

struct RedAndBlueColumns {
    index: u32,
}

impl FrameSource for RedAndBlueColumns {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        thread::sleep(SOURCE_INTERVAL.min(timeout));
        self.index += 1;

        let (red, blue) = ([0, 0, 255, 255], [255, 0, 0, 255]);

        let row = (0..STRIPES.width).flat_map(|x| if x.is_multiple_of(2) { red } else { blue });

        Ok(Some(Frame {
            resolution: STRIPES,
            format: DrmFourcc::from_code(*b"XR24"),
            color: ColorSpace {
                transfer: TransferFunction::Srgb,
                ..ColorSpace::default()
            },
            timestamp: Timestamp::from_micros(u64::from(self.index) * 16_000),
            buffer: FrameBuffer::Shm {
                data: (0..STRIPES.height).flat_map(|_| row.clone()).collect(),
                stride: STRIPES.width * 4,
            },
        }))
    }
}

struct StripedSession {
    description: StreamDescription,
    shown: Resolution,
    red_column: [f32; 4],
    blue_column: [f32; 4],
    resized: Option<StreamDescription>,
    quality_reported: bool,
}

fn wait_for<T>(mut found: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + WAIT;

    while Instant::now() < deadline {
        if let Some(found) = found() {
            return Some(found);
        }

        thread::sleep(Duration::from_millis(5));
    }

    None
}

fn stream_stripes(
    codec: Codec,
    packed_chroma: bool,
    smaller: Option<Resolution>,
) -> Option<StripedSession> {
    let mut config = host_config(VideoEncoderConfig::Vaapi(VaapiConfig::default()));

    config.video.codec = rusplay_config::CodecChoice::pinned(codec);

    if !supported(&config) {
        return None;
    }

    config.video.pixel_format.chroma = ChromaChoice::Auto;
    config.video.pixel_format.packed_chroma = packed_chroma;

    let gpu = open_gpu()?;
    let dir = TempDir::new().unwrap();
    let host = bind_host(config, &dir, &RecordedInput::default());
    let address = host.local_addr().unwrap();
    let feed = CaptureFeed::new(RedAndBlueColumns { index: 0 });

    let serving = serve_in_background(&host, gpu.clone(), feed);
    let mut client = client_config();

    client.video.decoder = VideoDecoderConfig::Vaapi(VaapiDecoderConfig::default());
    client.video.quality_metrics = true;

    let latest = LatestFrame::new();
    let stream = ClientSession::new(client)
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu(&gpu),
            latest.clone(),
            None,
        )
        .unwrap();

    let settled = wait_for(|| (latest.presented() >= STREAMED_STRIPES).then(|| latest.take())?);
    let quality = wait_for(|| stream.stats().quality_report);
    let description = stream.stream_format();
    let frame = settled.expect("the stripes never arrived");
    let texels = download(&gpu, &frame.texture);
    let shown = frame.source;
    let middle = (shown.height / 2 * shown.width + STRIPES.width / 2) as usize;

    let resized = smaller.and_then(|smaller| {
        stream.request_resolution(Some(smaller));
        wait_for(|| {
            latest.take().filter(|frame| frame.source == smaller)?;
            stream.stream_format()
        })
    });

    stream.stop().unwrap();
    serving.join().unwrap().unwrap();

    Some(StripedSession {
        description: description.unwrap(),
        shown,
        red_column: texels[middle],
        blue_column: texels[middle + 1],
        resized,
        quality_reported: quality.is_some(),
    })
}

#[test]
fn packed_chroma_is_negotiated_and_keeps_single_pixel_colours_apart() {
    for codec in [Codec::Hevc, Codec::Av1] {
        let Some(session) = stream_stripes(codec, true, Some(SMALLER)) else {
            continue;
        };
        let description = session.description;
        let ([red, _, red_blue, _], [blue_red, _, blue, _]) =
            (session.red_column, session.blue_column);
        let resized = session.resized.expect("the smaller picture never arrived");

        println!("{codec}: red {red} {red_blue} blue {blue_red} {blue}");

        assert_eq!(description.codec, codec);
        assert_eq!(description.packing, ChromaPacking::Stacked);
        assert_eq!(description.resolution, STRIPES);
        assert_eq!(session.shown, STRIPES);
        assert_eq!(description.format.chroma, ChromaSubsampling::Yuv444);
        assert!(!description.is_fallback());
        assert!(red > PURE && red_blue < 1.0 - PURE, "{red} {red_blue}");
        assert!(blue > PURE && blue_red < 1.0 - PURE, "{blue} {blue_red}");
        assert_eq!(resized.packing, ChromaPacking::Stacked);
        assert_eq!(resized.resolution, SMALLER);
        assert!(session.quality_reported);
    }
}

#[test]
fn chroma_is_subsampled_as_before_while_the_option_is_off() {
    let Some(session) = stream_stripes(Codec::Hevc, false, None) else {
        return;
    };
    let [red, _, blue, _] = session.red_column;

    assert_eq!(session.description.packing, ChromaPacking::None);
    assert_eq!(session.description.format.chroma, ChromaSubsampling::Yuv420);
    assert!(!session.description.is_fallback());
    assert!(red < PURE || blue > 1.0 - PURE, "{red} {blue}");
}

fn clipboard_config(config: &mut Config, max_bytes: u32) {
    config.input.clipboard = ClipboardDirection::Both;
    config.input.clipboard_max_bytes = max_bytes;
}

fn clipboard_opener(clipboard: &MemoryClipboard) -> ClipboardOpener {
    let clipboard = clipboard.clone();

    Arc::new(move |_| Ok(Box::new(clipboard.clone()) as Box<dyn ClipboardBackend>))
}

fn wait_for_clipboard(clipboard: &MemoryClipboard, expected: &str, deadline: Instant) -> bool {
    while Instant::now() < deadline && clipboard.contents().as_deref() != Some(expected) {
        thread::sleep(Duration::from_millis(5));
    }

    clipboard.contents().as_deref() == Some(expected)
}

#[test]
fn clipboard_text_crosses_both_ways_without_echoing_through_the_real_host_and_client() {
    let mut config = host_config(VideoEncoderConfig::SvtAv1(SvtAv1Config::default()));

    clipboard_config(&mut config, 4096);

    if !supported(&config) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let host_clipboard = MemoryClipboard::default();
    let client_clipboard = MemoryClipboard::default();
    let store = PeerStore::open(dir.path().join("paired-clients")).unwrap();

    let host = Arc::new(
        HostSession::bind(config, store)
            .unwrap()
            .without_audio()
            .with_clipboard(clipboard_opener(&host_clipboard)),
    );
    let address = host.local_addr().unwrap();
    let serving = serve_in_background(&host, gpu.clone(), moving_box_feed());

    let mut client_config = client_config();

    clipboard_config(&mut client_config, 4096);

    let session =
        ClientSession::new(client_config).with_clipboard(clipboard_opener(&client_clipboard));
    let stream = session
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu(&gpu),
            LatestFrame::new(),
            None,
        )
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let long_text = "wörds ".repeat(500);

    client_clipboard.copy("from the client");

    let reached_host = wait_for_clipboard(&host_clipboard, "from the client", deadline);

    host_clipboard.copy(long_text.clone());

    let reached_client = wait_for_clipboard(&client_clipboard, &long_text, deadline);

    host_clipboard.copy("x".repeat(5000));
    thread::sleep(Duration::from_millis(500));

    let oversized_arrived = client_clipboard.contents().as_deref() != Some(long_text.as_str());
    let state = stream.clipboard().is_active();

    stream.stop().unwrap();
    serving.join().unwrap().unwrap();

    assert!(reached_host);
    assert!(reached_client);
    assert!(!oversized_arrived);
    assert!(state);
    assert_eq!(host_clipboard.writes(), 1);
    assert_eq!(client_clipboard.writes(), 1);
}

#[test]
fn clipboard_text_is_not_shared_when_the_config_leaves_it_off() {
    let config = host_config(VideoEncoderConfig::SvtAv1(SvtAv1Config::default()));

    if !supported(&config) {
        return;
    }

    let Some(gpu) = open_gpu() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let host_clipboard = MemoryClipboard::default();
    let client_clipboard = MemoryClipboard::default();
    let store = PeerStore::open(dir.path().join("paired-clients")).unwrap();

    let host = Arc::new(
        HostSession::bind(config, store)
            .unwrap()
            .without_audio()
            .with_clipboard(clipboard_opener(&host_clipboard)),
    );
    let address = host.local_addr().unwrap();
    let serving = serve_in_background(&host, gpu.clone(), moving_box_feed());

    let session =
        ClientSession::new(client_config()).with_clipboard(clipboard_opener(&client_clipboard));
    let stream = session
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu(&gpu),
            LatestFrame::new(),
            None,
        )
        .unwrap();

    client_clipboard.copy("stays here");
    host_clipboard.copy("stays there");
    thread::sleep(Duration::from_millis(500));

    let host_after = host_clipboard.contents();
    let client_after = client_clipboard.contents();

    stream.stop().unwrap();
    serving.join().unwrap().unwrap();

    assert_eq!(host_after.as_deref(), Some("stays there"));
    assert_eq!(client_after.as_deref(), Some("stays here"));
    assert_eq!(host_clipboard.polls(), 0);
}
