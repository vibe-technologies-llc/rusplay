use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use parking_lot::{Mutex, ReentrantMutex};
use rusplay_audio::{AudioInput, CODEC_THREAD_STACK_BYTES};
use rusplay_clipboard::{ClipboardPolicy, ClipboardState};
use rusplay_config::{AudioConfig, Config, InputConfig};
use rusplay_core::Resolution;
use rusplay_input::{InputEvent, PadFeedback, gamepad::PhysicalOptions};
use rusplay_net::{
    PairingTiming, PeerRecord, PeerSecret, Pin, ReconnectTiming, Transport, TransportOptions,
    pair_as_client, reconnect_as_client,
};
use rusplay_priority::{ThreadRole, ThreadTuning};
use rusplay_protocol::{ClientDisplay, DisplaySelection, HostDisplays, StreamDescription};
use rusplay_scale::{GpuFaults, check_extent};

use crate::{
    AudioOutput, ClientError, ClientStats, ClipboardOpener, DisplayImage, FrameSink, LatestCursor,
    Stage,
    announce::default_display,
    audio::{self, AudioLinks, EncodedAudio},
    bitrate::BitrateSettings,
    clipboard::{default_clipboard_opener, open_link},
    decode::{self, DecodeLinks},
    display::resolve_target,
    host_displays::DisplayLink,
    input::{self, GamepadLinks, InputHandle, InputLinks, InputStage, InputTiming},
    live::LiveLink,
    microphone::{self, MicrophoneLinks, default_microphone},
    name::announced_name,
    present::{self, MappingOptions, PresentLinks, PresentOptions, SharedTarget},
    receive::{DecodeInput, DisplayUpdates, Feedback, Links, ReceiveStage, SharedFormat},
    slot::Slot,
    stats::Counters,
};

const DECODE_STACK_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub faults: GpuFaults,
    access: Arc<ReentrantMutex<()>>,
}

impl Gpu {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let faults = GpuFaults::install(&device);

        Self::with_faults(device, queue, faults)
    }

    pub fn with_faults(device: wgpu::Device, queue: wgpu::Queue, faults: GpuFaults) -> Self {
        Self {
            device,
            queue,
            faults,
            access: Arc::new(ReentrantMutex::new(())),
        }
    }

    pub fn guard<T>(
        &self,
        work: impl FnOnce() -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let _access = self.access.lock();

        self.faults.guard(&self.device, work)
    }

    #[cfg(feature = "window")]
    pub(crate) fn configure_surface(
        &self,
        surface: &wgpu::Surface<'_>,
        config: &wgpu::SurfaceConfiguration,
    ) -> Result<(), ClientError> {
        self.faults.guard(&self.device, || {
            surface.configure(&self.device, config);
            Ok(())
        })
    }

    pub fn check_extent(&self, resolution: Resolution) -> Result<(), ClientError> {
        Ok(check_extent(&self.device, resolution)?)
    }
}

#[derive(Clone, Debug)]
pub enum Credentials {
    Pin(Pin),
    Peer(PeerRecord),
}

pub struct ClientSession {
    config: Config,
    display: Option<ClientDisplay>,
    clipboard: Option<ClipboardOpener>,
}

impl std::fmt::Debug for ClientSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClientSession")
            .field("config", &self.config)
            .field("display", &self.display)
            .field("clipboard", &self.clipboard.is_some())
            .finish()
    }
}

impl ClientSession {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            display: None,
            clipboard: default_clipboard_opener(),
        }
    }

    #[must_use]
    pub fn with_display(mut self, display: ClientDisplay) -> Self {
        self.display = Some(display);
        self
    }

    #[must_use]
    pub fn with_clipboard(mut self, opener: ClipboardOpener) -> Self {
        self.clipboard = Some(opener);
        self
    }

    #[must_use]
    pub fn without_clipboard(mut self) -> Self {
        self.clipboard = None;
        self
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn probe(&self) -> Result<(), ClientError> {
        let _decoder =
            rusplay_decode::open(self.config.video.stream_codec(), &self.config.video.decoder)?;
        let _audio = audio::open_decoder(&self.config.audio)?;

        Ok(())
    }

    pub fn connect(
        &self,
        host: SocketAddr,
        credentials: &Credentials,
        gpu: Gpu,
        sink: impl FrameSink,
    ) -> Result<ClientStream, ClientError> {
        self.connect_stream(
            host,
            credentials,
            gpu,
            Box::new(sink),
            audio::default_audio_output,
            default_microphone,
        )
    }

    pub fn connect_with_audio(
        &self,
        host: SocketAddr,
        credentials: &Credentials,
        gpu: Gpu,
        sink: impl FrameSink,
        output: Option<Box<dyn AudioOutput>>,
    ) -> Result<ClientStream, ClientError> {
        self.connect_with_devices(host, credentials, gpu, sink, output, None)
    }

    pub fn connect_with_devices(
        &self,
        host: SocketAddr,
        credentials: &Credentials,
        gpu: Gpu,
        sink: impl FrameSink,
        output: Option<Box<dyn AudioOutput>>,
        microphone: Option<Box<dyn AudioInput>>,
    ) -> Result<ClientStream, ClientError> {
        self.connect_stream(
            host,
            credentials,
            gpu,
            Box::new(sink),
            |_| Ok(output),
            |_| Ok(microphone),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn connect_stream(
        &self,
        host: SocketAddr,
        credentials: &Credentials,
        gpu: Gpu,
        sink: Box<dyn FrameSink>,
        open_audio: impl FnOnce(&AudioConfig) -> Result<Option<Box<dyn AudioOutput>>, ClientError>,
        open_microphone: impl FnOnce(&AudioConfig) -> Result<Option<Box<dyn AudioInput>>, ClientError>,
    ) -> Result<ClientStream, ClientError> {
        let network = &self.config.network;
        let display = match self.display {
            Some(display) => display,
            None => default_display(&self.config)?,
        };
        let mut config = self.config.clone();

        config.video.decoder = rusplay_decode::resolve(
            &config.video.decoder,
            &rusplay_decode::PresentingGpu::default(),
        );

        let decodable = rusplay_decode::capabilities(&config.video.decoder)?.formats();
        let transport = Transport::bind(
            SocketAddr::new(bind_address(network.bind_address, host), 0),
            TransportOptions::from(network),
        )?;

        report_dscp_refusals(&transport);

        let paired = authenticate(&transport, host, credentials, &self.config)?;
        let transport = Arc::new(transport);
        let (input_sender, input_events) = mpsc::channel();

        let mut stream =
            ClientStream::starting(&self.config, InputHandle::new(input_sender), paired);

        let decoded = Arc::clone(&stream.decoded);
        let output = open_audio(&self.config.audio)?;

        stream.spawn_present(&self.config, gpu, sink, &decoded)?;

        let (queue, feedback) = stream.spawn_decode(&config, &decoded)?;
        let audio_queue = match output {
            Some(output) => Some(stream.spawn_audio(&self.config.audio, output)?),
            None => None,
        };

        let (pad_feedback, pad_feedback_commands) = mpsc::channel();
        let (clipboard, clipboard_state) = open_link(
            self.clipboard.as_ref(),
            ClipboardPolicy::client(&self.config.input),
        );

        stream.clipboard = clipboard_state;

        let (handshake, handshake_done) = mpsc::channel();
        let links = Links {
            decode_queue: queue,
            audio_queue,
            pad_feedback: self.config.input.gamepads.then_some(pad_feedback),
            clipboard,
            cursor: stream.cursor.clone(),
            format: Arc::clone(&stream.format),
            feedback,
            handshake,
            display,
            display_updates: Arc::clone(&stream.display_updates),
            live: Arc::clone(&stream.live),
            displays: Arc::clone(&stream.displays),
            display_debounce: Duration::from_millis(u64::from(
                self.config.video.display_debounce_ms,
            )),
            stop: Arc::clone(&stream.stop),
            counters: Arc::clone(&stream.counters),
        };
        let bitrate = BitrateSettings::from_config(network, self.config.video.bitrate_kbps);

        let receive = ReceiveStage::new(
            Arc::clone(&transport),
            host,
            decodable,
            network,
            bitrate,
            links,
        );

        stream.spawn(Stage::Receive, None, move || receive.run())?;

        let timeout = Duration::from_millis(u64::from(network.handshake_timeout_ms));
        match handshake_done.recv_timeout(timeout) {
            Ok(()) => {
                if self.config.input.gamepads {
                    stream.spawn_gamepads(&self.config.input, pad_feedback_commands)?;
                }

                if self.config.audio.microphone.enabled
                    && let Some(source) = open_microphone(&self.config.audio)?
                {
                    stream.spawn_microphone(
                        &self.config.audio,
                        source,
                        Arc::clone(&transport),
                        host,
                    )?;
                }

                stream.spawn_input(&self.config.input, transport, host, input_events)?;
                Ok(stream)
            }

            Err(RecvTimeoutError::Timeout) => {
                stream.stop().ok();
                Err(ClientError::HandshakeTimeout(timeout))
            }

            Err(RecvTimeoutError::Disconnected) => {
                Err(stream.wait().err().unwrap_or(ClientError::HandshakeAborted))
            }
        }
    }
}

pub(crate) fn bind_address(configured: IpAddr, host: SocketAddr) -> IpAddr {
    match (configured, host) {
        (configured, host) if configured.is_ipv4() == host.is_ipv4() => configured,
        (_, SocketAddr::V4(_)) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        (_, SocketAddr::V6(_)) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    }
}

pub(crate) fn report_dscp_refusals(transport: &Transport) {
    for refusal in transport.dscp_refusals() {
        let cause = refusal
            .source()
            .map_or_default(|source| format!(": {source}"));

        eprintln!("rusplay-client: network: {refusal}{cause}");
    }
}

pub(crate) fn authenticate(
    transport: &Transport,
    host: SocketAddr,
    credentials: &Credentials,
    config: &Config,
) -> Result<Option<PeerSecret>, ClientError> {
    let network = &config.network;

    match credentials {
        Credentials::Pin(pin) => {
            let outcome = pair_as_client(
                transport,
                host,
                pin,
                announced_name(&config.peers),
                PairingTiming::from(network),
            )?;

            transport.install_session(&outcome.keys);
            Ok(Some(outcome.secret))
        }

        Credentials::Peer(record) => {
            let keys =
                reconnect_as_client(transport, host, record, ReconnectTiming::from(network))?;

            transport.install_session(&keys);
            Ok(None)
        }
    }
}

const fn thread_role(stage: Stage) -> Option<ThreadRole> {
    match stage {
        Stage::Receive | Stage::Audio | Stage::Microphone | Stage::Input | Stage::Gamepad => {
            Some(ThreadRole::TimerDriven)
        }

        Stage::Decode | Stage::Present => Some(ThreadRole::Frame),
        Stage::Window => None,
    }
}

#[derive(Debug)]
pub struct ClientStream {
    stages: Vec<(Stage, JoinHandle<Result<(), ClientError>>)>,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
    tuning: ThreadTuning,
    target: SharedTarget,
    decoded: Arc<Slot<decode::DecodedVideo>>,
    format: SharedFormat,
    display_updates: DisplayUpdates,
    live: Arc<LiveLink>,
    displays: Arc<DisplayLink>,
    cursor: LatestCursor,
    input: InputHandle,
    gamepads_done: Arc<AtomicBool>,
    clipboard: ClipboardState,
    paired: Option<PeerSecret>,
}

impl ClientStream {
    fn starting(config: &Config, input: InputHandle, paired: Option<PeerSecret>) -> Self {
        Self {
            stages: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            counters: Arc::new(Counters::wanting_quality(config.video.quality_metrics)),
            tuning: ThreadTuning::from_config(&config.network),
            target: Arc::new(Mutex::new(None)),
            decoded: Arc::new(Slot::new()),
            format: Arc::new(Mutex::new(None)),
            display_updates: Arc::new(Mutex::new(None)),
            displays: Arc::default(),
            live: Arc::new(LiveLink::new(
                config.video.bitrate_kbps,
                config.video.resolution,
            )),
            cursor: LatestCursor::new(),
            input,
            gamepads_done: Arc::new(AtomicBool::new(true)),
            clipboard: ClipboardState::Off,
            paired,
        }
    }

    pub fn clipboard(&self) -> &ClipboardState {
        &self.clipboard
    }

    pub fn stats(&self) -> ClientStats {
        self.counters.snapshot()
    }

    pub fn set_target(&self, target: Option<Resolution>) {
        let mut current = self.target.lock();

        if *current == target {
            return;
        }

        *current = target;
        drop(current);
        self.decoded.nudge();
    }

    pub fn announce_display(&self, display: ClientDisplay) {
        *self.display_updates.lock() = Some(display);
    }

    pub fn set_preferred_bitrate(&self, kbps: u32) {
        self.live.prefer_bitrate(kbps);
    }

    pub fn preferred_bitrate(&self) -> u32 {
        self.live.preferred_bitrate()
    }

    pub fn request_resolution(&self, resolution: Option<Resolution>) {
        self.live.request_resolution(resolution);
    }

    pub fn requested_resolution(&self) -> Option<Resolution> {
        self.live.requested_resolution()
    }

    pub fn take_resolution_rejection(&self) -> Option<Resolution> {
        self.live.take_rejection()
    }

    pub fn displays(&self) -> Option<HostDisplays> {
        self.displays.list()
    }

    pub fn select_display(&self, selection: DisplaySelection) {
        self.displays.request(selection);
    }

    pub fn set_quality_metrics(&self, enabled: bool) {
        self.counters.quality.want(enabled);
    }

    pub fn quality_metrics(&self) -> bool {
        self.counters.quality.wanted()
    }

    pub fn target(&self) -> Option<Resolution> {
        *self.target.lock()
    }

    pub fn stream_format(&self) -> Option<StreamDescription> {
        *self.format.lock()
    }

    pub fn cursor(&self) -> LatestCursor {
        self.cursor.clone()
    }

    pub fn input(&self) -> InputHandle {
        self.input.clone()
    }

    pub fn paired_secret(&self) -> Option<&PeerSecret> {
        self.paired.as_ref()
    }

    pub fn is_finished(&self) -> bool {
        self.stages.iter().any(|(_, handle)| handle.is_finished())
    }

    pub(crate) fn thread_start(&self, role: ThreadRole) -> impl FnOnce() + Send + 'static + use<> {
        let tuning = self.tuning;
        let counters = Arc::clone(&self.counters);

        move || {
            let refused = tuning.apply(role).len() as u64;

            counters.thread_priority_failures.add(refused);
        }
    }

    pub fn stop(mut self) -> Result<(), ClientError> {
        self.stop.store(true, Ordering::Relaxed);
        self.join()
    }

    pub fn wait(mut self) -> Result<(), ClientError> {
        self.join()
    }

    fn join(&mut self) -> Result<(), ClientError> {
        let mut first_error = None;

        for (stage, handle) in self.stages.drain(..) {
            let result = handle
                .join()
                .unwrap_or(Err(ClientError::StagePanicked { stage }));

            self.stop.store(true, Ordering::Relaxed);

            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }

        first_error.map_or(Ok(()), Err)
    }

    fn spawn(
        &mut self,
        stage: Stage,
        stack_bytes: Option<usize>,
        body: impl FnOnce() -> Result<(), ClientError> + Send + 'static,
    ) -> Result<(), ClientError> {
        let builder = thread::Builder::new().name(format!("rusplay-client-{stage}"));
        let builder = match stack_bytes {
            Some(bytes) => builder.stack_size(bytes),
            None => builder,
        };

        let tune = thread_role(stage).map(|role| self.thread_start(role));
        let handle = builder
            .spawn(move || {
                if let Some(tune) = tune {
                    tune();
                }
                body()
            })
            .map_err(|source| ClientError::SpawnStage { stage, source })?;

        self.stages.push((stage, handle));

        Ok(())
    }

    fn spawn_present(
        &mut self,
        config: &Config,
        gpu: Gpu,
        sink: Box<dyn FrameSink>,
        decoded: &Arc<Slot<decode::DecodedVideo>>,
    ) -> Result<(), ClientError> {
        let options = PresentOptions {
            scaling: config.scaling,
            mapping: MappingOptions::from(&config.color),
            display: resolve_target(&DisplayImage::default(), &config.color.target)?,
        };
        let links = PresentLinks {
            input: Arc::clone(decoded),
            target: Arc::clone(&self.target),
            sink,
            stop: Arc::clone(&self.stop),
            counters: Arc::clone(&self.counters),
        };

        self.counters
            .thread_priority_failures
            .add(links.sink.thread_priority_failures());

        self.spawn(Stage::Present, None, move || {
            present::run(gpu, options, links)
        })
    }

    fn spawn_decode(
        &mut self,
        config: &Config,
        decoded: &Arc<Slot<decode::DecodedVideo>>,
    ) -> Result<(mpsc::SyncSender<DecodeInput>, mpsc::Receiver<Feedback>), ClientError> {
        let (queue, queued) = mpsc::sync_channel(usize::from(config.video.decode_queue_frames));
        let (feedback, feedback_received) = mpsc::channel();
        let backend = config.video.decoder.clone();

        let links = DecodeLinks {
            queue: queued,
            output: Arc::clone(decoded),
            feedback,
            stop: Arc::clone(&self.stop),
            counters: Arc::clone(&self.counters),
        };

        self.spawn(Stage::Decode, Some(DECODE_STACK_BYTES), move || {
            decode::run(&backend, &links)
        })?;

        Ok((queue, feedback_received))
    }

    fn spawn_gamepads(
        &mut self,
        config: &InputConfig,
        commands: mpsc::Receiver<PadFeedback>,
    ) -> Result<(), ClientError> {
        let options = PhysicalOptions::from(config);
        let links = GamepadLinks {
            pad_feedback: commands,
            input: self.input.clone(),
            done: Arc::clone(&self.gamepads_done),
            stop: Arc::clone(&self.stop),
            counters: Arc::clone(&self.counters),
        };

        self.gamepads_done.store(false, Ordering::Relaxed);

        self.spawn(Stage::Gamepad, None, move || {
            input::run_gamepads(options, &links);
            Ok(())
        })
    }

    fn spawn_input(
        &mut self,
        config: &InputConfig,
        transport: Arc<Transport>,
        host: SocketAddr,
        events: mpsc::Receiver<InputEvent>,
    ) -> Result<(), ClientError> {
        let links = InputLinks {
            events,
            gamepads_done: Arc::clone(&self.gamepads_done),
            stop: Arc::clone(&self.stop),
            counters: Arc::clone(&self.counters),
        };
        let timing = InputTiming {
            resend_delay: Duration::from_millis(u64::from(config.resend_delay_ms)),
            snapshot_interval: Duration::from_millis(u64::from(config.snapshot_interval_ms)),
        };

        let stage = InputStage::new(transport, host, timing, links);

        self.spawn(Stage::Input, None, move || stage.run())
    }

    fn spawn_microphone(
        &mut self,
        config: &AudioConfig,
        source: Box<dyn AudioInput>,
        transport: Arc<Transport>,
        host: SocketAddr,
    ) -> Result<(), ClientError> {
        let (ready, ready_received) = mpsc::channel();
        let config = *config;
        let links = MicrophoneLinks {
            transport,
            host,
            ready,
            stop: Arc::clone(&self.stop),
            counters: Arc::clone(&self.counters),
        };

        self.spawn(
            Stage::Microphone,
            Some(CODEC_THREAD_STACK_BYTES),
            move || microphone::run(&config, source, &links),
        )?;

        match ready_received.recv() {
            Ok(Ok(())) => Ok(()),

            Ok(Err(error)) => {
                self.stop.store(true, Ordering::Relaxed);
                self.join().ok();
                Err(error)
            }

            Err(_) => {
                self.stop.store(true, Ordering::Relaxed);
                Err(self.join().err().unwrap_or(ClientError::StageNotReady {
                    stage: Stage::Microphone,
                }))
            }
        }
    }

    fn spawn_audio(
        &mut self,
        config: &AudioConfig,
        output: Box<dyn AudioOutput>,
    ) -> Result<mpsc::SyncSender<EncodedAudio>, ClientError> {
        let (queue, queued) = mpsc::sync_channel(usize::from(config.decode_queue_packets));
        let (ready, ready_received) = mpsc::channel();
        let config = *config;

        let links = AudioLinks {
            queue: queued,
            ready,
            stop: Arc::clone(&self.stop),
            counters: Arc::clone(&self.counters),
        };

        self.spawn(Stage::Audio, Some(CODEC_THREAD_STACK_BYTES), move || {
            audio::run(&config, output, &links)
        })?;

        match ready_received.recv() {
            Ok(Ok(())) => Ok(queue),

            Ok(Err(error)) => {
                self.stop.store(true, Ordering::Relaxed);
                self.join().ok();
                Err(error)
            }

            Err(_) => {
                self.stop.store(true, Ordering::Relaxed);
                Err(self.join().err().unwrap_or(ClientError::StageNotReady {
                    stage: Stage::Audio,
                }))
            }
        }
    }
}

impl Drop for ClientStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.join().ok();
    }
}

#[cfg(test)]
mod tests {
    use rusplay_scale::GpuFault;

    use super::*;
    use crate::testing;

    #[test]
    fn every_stage_on_the_frame_and_input_paths_is_tuned() {
        for timed in [
            Stage::Receive,
            Stage::Audio,
            Stage::Microphone,
            Stage::Input,
            Stage::Gamepad,
        ] {
            assert_eq!(thread_role(timed), Some(ThreadRole::TimerDriven));
        }

        assert_eq!(thread_role(Stage::Decode), Some(ThreadRole::Frame));
        assert_eq!(thread_role(Stage::Present), Some(ThreadRole::Frame));
    }

    #[test]
    fn the_window_thread_is_not_tuned_as_a_stream_stage() {
        assert_eq!(thread_role(Stage::Window), None);
    }

    #[test]
    fn a_resolution_past_the_device_limit_is_a_client_error() {
        let Some(gpu) = testing::gpu() else {
            return;
        };
        let limit = gpu.device.limits().max_texture_dimension_2d;

        let refused = gpu.check_extent(Resolution::new(limit + 1, 1));
        let allowed = gpu.check_extent(Resolution::new(limit, limit));

        assert!(matches!(
            refused,
            Err(ClientError::Gpu(GpuFault::TextureTooLarge { .. }))
        ));
        assert!(allowed.is_ok());
    }

    #[test]
    fn a_guarded_gpu_error_is_a_client_error_not_an_abort() {
        let Some(gpu) = testing::gpu() else {
            return;
        };
        let side = gpu.device.limits().max_texture_dimension_2d + 1;

        let result = gpu.guard(|| {
            drop(gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rusplay-test-oversized"),
                size: wgpu::Extent3d {
                    width: side,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            }));
            Ok(())
        });

        assert!(matches!(
            result,
            Err(ClientError::Gpu(GpuFault::Validation(_)))
        ));
    }
}
