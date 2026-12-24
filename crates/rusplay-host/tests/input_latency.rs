#![cfg(target_os = "linux")]

#[path = "../src/hardware.rs"]
mod hardware;

use std::{
    fs, hint,
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_capture::CaptureError;
use rusplay_client::{ClientSession, ClientStream, Credentials, LatestFrame};
use rusplay_config::{
    CodecChoice, Config, NetworkConfig, PixelFormatChoice, SoftwareDecoderConfig, SvtAv1Config,
    VideoDecoderConfig, VideoEncoderConfig,
};
use rusplay_core::{
    BitDepth, ChromaSubsampling, Codec, ColorSpace, PixelFormat, Resolution, Timestamp,
};
use rusplay_host::{
    CaptureFeed, DrmFourcc, Frame, FrameBuffer, FrameSource, Gpu, HostSession, InputFeed,
    InputTarget, PeerStore, Pin,
};
use rusplay_input::{InputError, InputEvent, PadFeedback};
use rusplay_priority::{ThreadRole, ThreadTuning};
use tempfile::TempDir;

const PIN: &str = "771205";
const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const SOURCE: Resolution = Resolution::new(320, 192);
const GREY: u8 = 128;
const MOTION_INTERVAL: Duration = Duration::from_millis(1);
const WARM_UP_EVENTS: usize = 500;
const MEASURED_EVENTS: usize = 10_000;
const ONE_EVENT: f64 = 1.0;
const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(5);
const TENTHS_OF_PERCENT: usize = 1000;
const BLOCKING_WAITS_FIELD: &str = "voluntary_ctxt_switches:";
const REPORTED: [(&str, usize); 4] = [("p50", 500), ("p90", 900), ("p99", 990), ("p99.9", 999)];

#[derive(Clone, Default)]
struct Arrivals(Arc<Mutex<Vec<Instant>>>);

struct MotionClock {
    travelled: f64,
    accounted: f64,
    arrivals: Arrivals,
}

impl InputTarget for MotionClock {
    fn inject(&mut self, event: InputEvent) -> Result<(), InputError> {
        let now = Instant::now();
        let mut arrivals = self.arrivals.0.lock();

        if let InputEvent::PointerMotion { dx, .. } = event {
            self.travelled += dx;

            while self.accounted < self.travelled {
                self.accounted += ONE_EVENT;
                arrivals.push(now);
            }
        }

        Ok(())
    }

    fn service(&mut self, _feedback: &mut Vec<PadFeedback>) -> Result<(), InputError> {
        Ok(())
    }
}

struct OneFrame {
    frame: Option<Frame>,
}

impl OneFrame {
    fn new() -> Self {
        let stride = SOURCE.width * 4;

        Self {
            frame: Some(Frame {
                resolution: SOURCE,
                format: DrmFourcc::from_code(*b"XR24"),
                color: ColorSpace::default(),
                timestamp: Timestamp::from_micros(0),
                buffer: FrameBuffer::Shm {
                    data: vec![GREY; (stride * SOURCE.height) as usize].into(),
                    stride,
                },
            }),
        }
    }
}

impl FrameSource for OneFrame {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        thread::sleep(timeout);

        Ok(self.frame.take())
    }
}

fn host_config() -> Config {
    let mut config = Config::default();

    config.network.bind_address = LOCALHOST;
    config.network.port = 0;
    config.video.codec = CodecChoice::pinned(Codec::Av1);
    config.video.pixel_format = PixelFormatChoice::pinned(PixelFormat {
        chroma: ChromaSubsampling::Yuv420,
        depth: BitDepth::Eight,
    });
    config.video.encoder = VideoEncoderConfig::SvtAv1(SvtAv1Config::default());
    config
}

fn client_config() -> Config {
    let mut config = Config::default();

    config.network.bind_address = LOCALHOST;
    config.video.decoder = VideoDecoderConfig::Software(SoftwareDecoderConfig::default());
    config.input.gamepads = false;
    config
}

struct CpuLoad {
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl CpuLoad {
    fn on_every_core() -> Self {
        let cores = thread::available_parallelism().map_or(1, usize::from);
        let stop = Arc::new(AtomicBool::new(false));

        let threads = (0..cores)
            .map(|_| {
                let stop = Arc::clone(&stop);

                thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        hint::spin_loop();
                    }
                })
            })
            .collect();

        Self { stop, threads }
    }
}

impl Drop for CpuLoad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);

        for thread in self.threads.drain(..) {
            thread.join().ok();
        }
    }
}

fn move_pointer(stream: &ClientStream, events: usize) -> Vec<Instant> {
    let input = stream.input();
    let tuning = ThreadTuning::from_config(&NetworkConfig::default());

    thread::spawn(move || {
        tuning.apply(ThreadRole::TimerDriven);

        let mut due = Instant::now();

        (0..events)
            .map(|_| {
                due += MOTION_INTERVAL;
                thread::sleep(due.saturating_duration_since(Instant::now()));

                let captured = Instant::now();

                input.send(InputEvent::PointerMotion {
                    dx: ONE_EVENT,
                    dy: 0.0,
                });
                captured
            })
            .collect()
    })
    .join()
    .unwrap()
}

fn take_arrivals(arrivals: &Arrivals, count: usize) -> Vec<Instant> {
    let deadline = Instant::now() + WAIT;

    while arrivals.0.lock().len() < count && Instant::now() < deadline {
        thread::sleep(POLL);
    }

    std::mem::take(&mut *arrivals.0.lock())
}

fn blocking_waits_of_every_thread() -> u64 {
    fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|task| fs::read_to_string(task.ok()?.path().join("status")).ok())
        .filter_map(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(BLOCKING_WAITS_FIELD))?
                .trim()
                .parse::<u64>()
                .ok()
        })
        .sum()
}

fn report(load: &str, latencies: &mut [Duration], waits_per_thousand_events: u64) {
    latencies.sort_unstable();

    let micros = |latency: Duration| latency.as_secs_f64() * 1e6;
    let percentiles: Vec<String> = REPORTED
        .iter()
        .map(|(name, rank)| {
            let at = latencies.len() * rank / TENTHS_OF_PERCENT;

            format!("{name} {:.1}", micros(latencies[at]))
        })
        .collect();
    let slowest = latencies.last().copied().map_or(0.0, micros);

    eprintln!(
        "{load}: {} max {slowest:.1} us, {waits_per_thousand_events} thread waits per 1000 events",
        percentiles.join(" ")
    );
}

fn measure(load: &str, stream: &ClientStream, arrivals: &Arrivals) {
    let events = WARM_UP_EVENTS + MEASURED_EVENTS;

    let waits_before = blocking_waits_of_every_thread();
    let captured = move_pointer(stream, events);
    let waits = blocking_waits_of_every_thread() - waits_before;
    let injected = take_arrivals(arrivals, events);

    assert_eq!(injected.len(), events);

    let mut latencies: Vec<Duration> = captured
        .iter()
        .zip(&injected)
        .skip(WARM_UP_EVENTS)
        .map(|(captured, injected)| injected.saturating_duration_since(*captured))
        .collect();

    report(load, &mut latencies, waits * 1000 / events as u64);
}

#[test]
#[ignore = "measures the capture to injection latency of 1000 Hz pointer motion over loopback"]
fn pointer_motion_latency_from_capture_to_injection() {
    let Some(gpu) = hardware::require(Gpu::open().ok(), "a wgpu device") else {
        return;
    };
    let config = host_config();

    if !hardware::encoder_supports_configured_format(&config) {
        return;
    }

    let dir = TempDir::new().unwrap();
    let arrivals = Arrivals::default();
    let clock = arrivals.clone();

    let input = InputFeed::spawn(&config.network, move || {
        Ok(MotionClock {
            travelled: 0.0,
            accounted: 0.0,
            arrivals: clock,
        })
    })
    .unwrap();
    let store = PeerStore::open(dir.path().join("paired-clients")).unwrap();

    let host = HostSession::bind(config, store).unwrap().with_input(input);
    let address = host.local_addr().unwrap();

    let host_gpu = gpu.clone();
    let serving = thread::spawn(move || {
        let client = host.accept(Some(Pin::parse(PIN).unwrap())).unwrap();

        host.serve(&client, host_gpu, &CaptureFeed::new(OneFrame::new()))
            .unwrap()
            .wait()
    });

    let client_gpu =
        rusplay_client::Gpu::with_faults(gpu.device.clone(), gpu.queue.clone(), gpu.faults.clone());
    let stream = ClientSession::new(client_config())
        .connect_with_audio(
            address,
            &Credentials::Pin(Pin::parse(PIN).unwrap()),
            client_gpu,
            LatestFrame::new(),
            None,
        )
        .unwrap();

    measure("idle", &stream, &arrivals);

    let load = CpuLoad::on_every_core();

    measure("every core busy", &stream, &arrivals);
    drop(load);

    stream.stop().unwrap();
    serving.join().unwrap().unwrap();
}
