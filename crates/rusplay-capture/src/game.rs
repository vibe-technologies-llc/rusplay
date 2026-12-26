use std::{
    collections::HashMap,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rusplay_config::PassThroughColor;
use rusplay_core::{
    BufferLease, Chromaticities, Chromaticity, ColorPrimaries, ColorRange, ColorSpace,
    ContentLightLevel, DrmFourcc, Frame, FrameBuffer, HdrLevels, Luminance, MasteringDisplay,
    Plane, Resolution, Timestamp, TransferFunction,
};
use rusplay_gamecap::{
    BufferInfo, Channel, FrameReady, HdrMetadata, HostMessage, LayerMessage, Listener,
    MAX_MESSAGE_LEN, MAX_SLOTS, OLDEST_PROTOCOL_VERSION, OutputPosition, PROTOCOL_VERSION,
    SocketAddress, SurfaceColor, SwapchainInfo, attach_write_fence, wait_any,
};

use crate::{
    CaptureError, FormatModifiers, Publisher, Received, SCRGB_FOURCC, Signal, Subscriber,
    UNORM16_FOURCC, latest,
};

pub const GAME_FORMATS: [DrmFourcc; 6] = [
    DrmFourcc::from_code(*b"XR30"),
    DrmFourcc::from_code(*b"XB30"),
    DrmFourcc::from_code(*b"XR24"),
    DrmFourcc::from_code(*b"XB24"),
    UNORM16_FOURCC,
    SCRGB_FOURCC,
];

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_BUFFER_SETS: usize = 8;
const THREAD_NAME: &str = "rusplay-game-capture";

#[derive(Clone, Debug)]
pub struct GameOptions {
    pub socket: SocketAddress,
    pub hdr: HdrLevels,
    pub fence_timeout: Duration,
    pub formats: Vec<FormatModifiers>,
    pub pass_through: PassThroughColor,
}

impl GameOptions {
    pub fn default_socket() -> SocketAddress {
        rusplay_gamecap::default_socket_address()
    }
}

#[derive(Debug, Default)]
pub struct GameStats {
    connections: AtomicU64,
    frames: AtomicU64,
    refused: AtomicU64,
    fence_timeouts: AtomicU64,
}

impl GameStats {
    pub fn connections(&self) -> u64 {
        self.connections.load(Ordering::Relaxed)
    }

    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    pub fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    pub fn fence_timeouts(&self) -> u64 {
        self.fence_timeouts.load(Ordering::Relaxed)
    }

    fn count(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub struct GameFrame {
    pub frame: Frame,
    pub output: Option<(i32, i32)>,
}

#[derive(Debug)]
pub struct GameCapture {
    frames: Subscriber<GameFrame>,
    stats: Arc<GameStats>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl GameCapture {
    pub fn listen(options: GameOptions) -> Result<Self, CaptureError> {
        let listener = Listener::bind(&options.socket).map_err(CaptureError::GameListen)?;
        let (publisher, frames) = latest();
        let stats = Arc::new(GameStats::default());
        let stop = Arc::new(AtomicBool::new(false));

        let mut worker = Worker {
            listener,
            publisher,
            options,
            stats: Arc::clone(&stats),
            stop: Arc::clone(&stop),
            epoch: Instant::now(),
            session: None,
            rate: RateReport::new(),
        };

        let handle = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || worker.run())
            .map_err(CaptureError::GameThreadSpawn)?;

        Ok(Self {
            frames,
            stats,
            stop,
            worker: Some(handle),
        })
    }

    pub fn next_frame_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<GameFrame>, CaptureError> {
        match self.frames.recv_timeout(timeout) {
            Received::Value(frame) => Ok(Some(frame)),
            Received::Empty => Ok(None),
            Received::Closed => Err(CaptureError::GameListenerEnded),
        }
    }

    pub fn signal_frames(&self, signal: Signal) {
        self.frames.notify(signal);
    }

    pub fn stats(&self) -> Arc<GameStats> {
        Arc::clone(&self.stats)
    }
}

impl Drop for GameCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct SlotBuffer {
    fd: OwnedFd,
    planes: Vec<Plane>,
}

struct BufferSet {
    info: SwapchainInfo,
    slots: Vec<Option<SlotBuffer>>,
    metadata: Option<HdrMetadata>,
    output: Option<OutputPosition>,
}

struct Session {
    channel: Arc<Channel>,
    greeted: bool,
    sets: HashMap<u32, BufferSet>,
}

impl Session {
    fn release(&self, generation: u32, slot: u8) {
        let _ = self
            .channel
            .send_host(&HostMessage::Release { generation, slot });
    }
}

enum Step {
    Continue,
    Close,
}

struct Worker {
    listener: Listener,
    publisher: Publisher<GameFrame>,
    options: GameOptions,
    stats: Arc<GameStats>,
    stop: Arc<AtomicBool>,
    epoch: Instant,
    session: Option<Session>,
    rate: RateReport,
}

struct RateReport {
    since: Instant,
    frames: u64,
    refused: u64,
}

impl RateReport {
    const INTERVAL: Duration = Duration::from_secs(5);

    fn new() -> Self {
        Self {
            since: Instant::now(),
            frames: 0,
            refused: 0,
        }
    }

    fn tick(&mut self, stats: &GameStats) {
        let elapsed = self.since.elapsed();

        if elapsed < Self::INTERVAL {
            return;
        }

        let (frames, refused) = (stats.frames(), stats.refused());
        let delivered = u32::try_from(frames - self.frames).unwrap_or(u32::MAX);

        if delivered > 0 || refused > self.refused {
            eprintln!(
                "game capture: {:.1} frames/s received, {} refused",
                f64::from(delivered) / elapsed.as_secs_f64(),
                refused - self.refused
            );
        }

        *self = Self {
            since: Instant::now(),
            frames,
            refused,
        };
    }
}

impl Worker {
    fn run(&mut self) {
        let mut buffer = [0; MAX_MESSAGE_LEN];

        while !self.stop.load(Ordering::Acquire) {
            let ready = {
                let mut fds = vec![self.listener.as_fd()];

                if let Some(session) = &self.session {
                    fds.push(session.channel.as_fd());
                }
                wait_any(&fds, POLL_INTERVAL)
            };
            let Ok(ready) = ready else {
                thread::sleep(POLL_INTERVAL);
                continue;
            };

            if ready.first().copied().unwrap_or(false) {
                self.accept();
            }

            if ready.get(1).copied().unwrap_or(false)
                && matches!(self.read(&mut buffer), Step::Close)
            {
                self.session = None;
            }

            self.rate.tick(&self.stats);
        }
    }

    fn accept(&mut self) {
        let Ok(channel) = self.listener.accept() else {
            return;
        };

        if channel.require_same_user().is_err() {
            return;
        }

        self.session = Some(Session {
            channel: Arc::new(channel),
            greeted: false,
            sets: HashMap::new(),
        });
    }

    fn read(&mut self, buffer: &mut [u8; MAX_MESSAGE_LEN]) -> Step {
        let Some(session) = &self.session else {
            return Step::Close;
        };
        let Ok(Some(received)) = session.channel.receive(buffer) else {
            return Step::Close;
        };
        let Some(bytes) = buffer.get(..received.len) else {
            return Step::Close;
        };
        let Ok(message) = LayerMessage::decode(bytes) else {
            return Step::Close;
        };

        self.handle(message, received.fd)
    }

    fn handle(&mut self, message: LayerMessage, fd: Option<OwnedFd>) -> Step {
        let Some(session) = &mut self.session else {
            return Step::Close;
        };

        match message {
            LayerMessage::Hello(hello) => {
                if !(OLDEST_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&hello.version)
                    || session.greeted
                {
                    return Step::Close;
                }

                session.greeted = true;
                GameStats::count(&self.stats.connections);
                eprintln!("game capture: {} (pid {}) connected", hello.name, hello.pid);
                return greet(&session.channel, &self.options.formats);
            }

            _ if !session.greeted => return Step::Close,

            LayerMessage::Swapchain(info) => {
                if info.slots == 0 || info.slots > MAX_SLOTS || info.width == 0 || info.height == 0
                {
                    return Step::Close;
                }

                if !session.sets.contains_key(&info.generation)
                    && session.sets.len() >= MAX_BUFFER_SETS
                {
                    return Step::Close;
                }

                report_swapchain(&info, &self.options);
                session.sets.insert(
                    info.generation,
                    BufferSet {
                        info,
                        slots: (0..info.slots).map(|_| None).collect(),
                        metadata: None,
                        output: None,
                    },
                );
            }

            LayerMessage::Buffer(info) => return store_buffer(session, &info, fd),

            LayerMessage::HdrMetadata {
                generation,
                metadata,
            } => {
                if let Some(set) = session.sets.get_mut(&generation) {
                    set.metadata = Some(metadata);
                }
            }

            LayerMessage::Output {
                generation,
                position,
            } => {
                if let Some(set) = session.sets.get_mut(&generation) {
                    report_output(position);
                    set.output = position;
                }
            }

            LayerMessage::Retire { generation } => {
                session.sets.remove(&generation);
            }

            LayerMessage::Frame(ready) => self.frame(ready, fd),
        }

        Step::Continue
    }

    fn frame(&self, ready: FrameReady, fence: Option<OwnedFd>) {
        let Some(session) = &self.session else {
            return;
        };
        let Some(frame) = self.build(session, ready) else {
            GameStats::count(&self.stats.refused);
            session.release(ready.generation, ready.slot);
            return;
        };

        if let Some(fence) = fence
            && !attached(&frame, fence.as_fd())
        {
            let signalled = wait_any(&[fence.as_fd()], self.options.fence_timeout)
                .is_ok_and(|ready| ready.first().copied().unwrap_or(false));

            if !signalled {
                GameStats::count(&self.stats.fence_timeouts);
            }
        }

        GameStats::count(&self.stats.frames);
        self.publisher.replace(GameFrame {
            frame,
            output: session
                .sets
                .get(&ready.generation)
                .and_then(|set| set.output)
                .map(|OutputPosition { x, y }| (x, y)),
        });
    }

    fn build(&self, session: &Session, ready: FrameReady) -> Option<Frame> {
        let set = session.sets.get(&ready.generation)?;
        let buffer = set.slots.get(usize::from(ready.slot))?.as_ref()?;
        let format = DrmFourcc(set.info.fourcc);

        let surface = interpret_pass_through(format, set.info.color, self.options.pass_through);
        let color = describe(format, surface, set.metadata, self.options.hdr)?;
        let fd = buffer.fd.try_clone().ok()?;
        let channel = Arc::clone(&session.channel);
        let (generation, slot) = (ready.generation, ready.slot);

        Some(Frame {
            resolution: Resolution::new(set.info.width, set.info.height),
            format,
            timestamp: Timestamp::from_micros(
                u64::try_from(self.epoch.elapsed().as_micros()).unwrap_or(u64::MAX),
            ),
            color,
            buffer: FrameBuffer::DmaBuf {
                fd,
                modifier: set.info.modifier,
                planes: buffer.planes.clone(),
                lease: BufferLease::new(move || {
                    let _ = channel.send_host(&HostMessage::Release { generation, slot });
                })
                .from_pool_of(set.info.slots),
            },
        })
    }
}

fn attached(frame: &Frame, fence: BorrowedFd<'_>) -> bool {
    match &frame.buffer {
        FrameBuffer::DmaBuf { fd, .. } => attach_write_fence(fd.as_fd(), fence).is_ok(),
        _ => false,
    }
}

fn report_swapchain(info: &SwapchainInfo, options: &GameOptions) {
    let format = DrmFourcc(info.fourcc);
    let color = interpret_pass_through(format, info.color, options.pass_through);

    let streamed = describe(format, color, None, options.hdr).map(ColorSpace::perceptually_coded);

    match streamed {
        Some(color) => eprintln!(
            "game capture: swapchain {}x{} {format:?} {:?} streams as {:?} {:?}",
            info.width, info.height, info.color, color.primaries, color.transfer
        ),
        None => eprintln!(
            "game capture: swapchain {}x{} {format:?} {:?} is refused, the desktop stays",
            info.width, info.height, info.color
        ),
    }
}

fn report_output(position: Option<OutputPosition>) {
    match position {
        Some(OutputPosition { x, y }) => {
            eprintln!("game capture: the game is on the output at {x},{y}");
        }

        None => eprintln!("game capture: the game's output is unknown"),
    }
}

fn greet(channel: &Channel, formats: &[FormatModifiers]) -> Step {
    for entry in formats {
        let message = HostMessage::Formats {
            fourcc: entry.format.0,
            modifiers: entry.modifiers.clone(),
        };

        if channel.send_host(&message).is_err() {
            return Step::Close;
        }
    }

    match channel.send_host(&HostMessage::Ready) {
        Ok(()) => Step::Continue,
        Err(_) => Step::Close,
    }
}

fn store_buffer(session: &mut Session, info: &BufferInfo, fd: Option<OwnedFd>) -> Step {
    let Some(fd) = fd else {
        return Step::Close;
    };
    let Some(set) = session.sets.get_mut(&info.generation) else {
        return Step::Continue;
    };
    let Some(slot) = set.slots.get_mut(usize::from(info.slot)) else {
        return Step::Close;
    };

    *slot = Some(SlotBuffer {
        fd,
        planes: info
            .planes
            .iter()
            .map(|plane| Plane {
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect(),
    });

    Step::Continue
}

pub fn interpret_pass_through(
    format: DrmFourcc,
    color: SurfaceColor,
    policy: PassThroughColor,
) -> SurfaceColor {
    if color != SurfaceColor::PassThrough || policy == PassThroughColor::Refuse {
        return color;
    }

    match &format.0.to_le_bytes() {
        b"XR30" | b"XB30" => SurfaceColor::Hdr10St2084,
        b"XR24" | b"XB24" => SurfaceColor::SrgbNonlinear,
        _ if format == SCRGB_FOURCC => SurfaceColor::ExtendedSrgbLinear,
        _ => color,
    }
}

pub fn describe(
    format: DrmFourcc,
    color: SurfaceColor,
    metadata: Option<HdrMetadata>,
    configured: HdrLevels,
) -> Option<ColorSpace> {
    let float = format == SCRGB_FOURCC;
    let (primaries, transfer) = match (color, float) {
        (SurfaceColor::SrgbNonlinear, false) => (ColorPrimaries::Bt709, TransferFunction::Srgb),
        (SurfaceColor::Bt709Nonlinear, false) => (ColorPrimaries::Bt709, TransferFunction::Bt709),

        (SurfaceColor::DisplayP3Nonlinear, false) => {
            (ColorPrimaries::DisplayP3, TransferFunction::Srgb)
        }

        (SurfaceColor::Hdr10St2084, false) | (SurfaceColor::ExtendedSrgbLinear, true) => {
            (ColorPrimaries::Bt2020, TransferFunction::Pq)
        }

        (SurfaceColor::Hdr10Hlg, false) => (ColorPrimaries::Bt2020, TransferFunction::Hlg),
        (SurfaceColor::Bt709Linear, _) => (ColorPrimaries::Bt709, TransferFunction::Linear),
        (SurfaceColor::Bt2020Linear, _) => (ColorPrimaries::Bt2020, TransferFunction::Linear),

        (SurfaceColor::DisplayP3Linear, _) => (ColorPrimaries::DisplayP3, TransferFunction::Linear),

        _ => return None,
    };

    let hdr = if transfer.is_hdr() {
        HdrLevels {
            mastering: metadata
                .and_then(mastering_display)
                .or(configured.mastering),
            content_light: metadata
                .and_then(content_light)
                .or(configured.content_light),
            ..configured
        }
    } else {
        configured
    };

    Some(ColorSpace {
        primaries,
        transfer,
        matrix: None,
        range: ColorRange::Full,
        hdr,
    })
}

fn mastering_display(metadata: HdrMetadata) -> Option<MasteringDisplay> {
    let point = |[x, y]: [u16; 2]| Chromaticity::from_units(x, y);
    let primaries = Chromaticities::new(
        point(metadata.red)?,
        point(metadata.green)?,
        point(metadata.blue)?,
        point(metadata.white)?,
    )
    .ok()?;
    let display = MasteringDisplay {
        primaries: ColorPrimaries::from_chromaticities(primaries),
        max_nits: Luminance::from_units(metadata.max_luminance)?,
        min_nits: Luminance::from_units(metadata.min_luminance)?,
    };

    display.is_ordered().then_some(display)
}

fn content_light(metadata: HdrMetadata) -> Option<ContentLightLevel> {
    (metadata.max_cll > 0 || metadata.max_fall > 0).then_some(ContentLightLevel {
        max_cll_nits: metadata.max_cll,
        max_fall_nits: metadata.max_fall,
    })
}

#[cfg(test)]
#[path = "game/tests.rs"]
mod tests;
