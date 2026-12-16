use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use pipewire::{
    context::ContextRc,
    keys,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{pod::Pod, utils::Direction},
    stream::{StreamBox, StreamFlags, StreamState},
};
use rusplay_config::AudioConfig;
use rusplay_core::ChannelLayout;

use crate::{
    AudioError, AudioInput, PcmResampler,
    pw_common::{PipewireThread, StartupSender, format_pod_bytes, negotiated_format, node_latency},
    ring::{MIN_RING_MILLISECONDS, RingWriter, sample_ring},
    source::{SampleSource, SharedWaiter, wake},
};

struct CaptureCallbacks {
    writer: RingWriter,
    overruns: Arc<AtomicU64>,
    waiter: SharedWaiter,
    startup: Option<StartupSender>,
    channels: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureTarget {
    #[default]
    SinkMonitor,
    Source,
}

struct CaptureSettings {
    layout: ChannelLayout,
    rate: u32,
    latency_frames: usize,
    target: CaptureTarget,
}

fn run_capture(
    settings: &CaptureSettings,
    callbacks: CaptureCallbacks,
    quit: pipewire::channel::Receiver<()>,
) -> Result<(), AudioError> {
    pipewire::init();

    let mainloop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let mut props = match settings.target {
        CaptureTarget::SinkMonitor => properties! {
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Capture",
            *keys::MEDIA_ROLE => "Music",
            *keys::NODE_NAME => "rusplay-capture",
            *keys::STREAM_CAPTURE_SINK => "true",
        },
        CaptureTarget::Source => properties! {
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Capture",
            *keys::MEDIA_ROLE => "Communication",
            *keys::NODE_NAME => "rusplay-microphone-capture",
        },
    };

    props.insert(
        *keys::NODE_LATENCY,
        node_latency(settings.latency_frames, settings.rate),
    );

    let stream = StreamBox::new(&core, "rusplay-capture", props)?;

    let _listener = stream
        .add_local_listener_with_user_data(callbacks)
        .param_changed(|_, state, id, param| {
            let Some(format) = negotiated_format(id, param) else {
                return;
            };
            let Some(startup) = state.startup.take() else {
                return;
            };

            let outcome = if format.channels == state.channels {
                Ok(format)
            } else {
                Err(AudioError::PipeWireChannelMismatch {
                    expected: state.channels,
                    found: format.channels,
                })
            };
            let _ = startup.send(outcome);
        })
        .state_changed(|_, state, _, new| {
            if let StreamState::Error(reason) = new
                && let Some(startup) = state.startup.take()
            {
                let _ = startup.send(Err(AudioError::PipeWireStream { reason }));
            }
        })
        .process(|stream, state| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };

            let offset = data.chunk().offset() as usize;
            let size = data.chunk().size() as usize;
            let Some(mapped) = data.data() else {
                return;
            };

            let end = (offset + size).min(mapped.len());
            let Some(payload) = mapped.get(offset.min(end)..end) else {
                return;
            };

            let dropped = state.writer.write_le_bytes(payload);

            if dropped > 0 {
                state
                    .overruns
                    .fetch_add((dropped / state.channels) as u64, Ordering::Relaxed);
            }

            wake(&state.waiter);
        })
        .register()?;

    let pod_bytes = format_pod_bytes(settings.layout, settings.rate)?;
    let pod = Pod::from_bytes(&pod_bytes).ok_or(AudioError::PipeWireFormatEncode)?;

    stream.connect(
        Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut [pod],
    )?;

    let loop_handle = mainloop.clone();
    let _quit = quit.attach(mainloop.loop_(), move |()| loop_handle.quit());

    mainloop.run();
    Ok(())
}

fn thread_name(target: CaptureTarget) -> &'static str {
    match target {
        CaptureTarget::SinkMonitor => "rusplay-audio-capture",
        CaptureTarget::Source => "rusplay-microphone-capture",
    }
}

pub struct AudioCapture {
    source: SampleSource,
    thread: PipewireThread,
    waiter: SharedWaiter,
    overruns: Arc<AtomicU64>,
    native_rate: u32,
}

impl AudioCapture {
    pub fn start(config: &AudioConfig) -> Result<Self, AudioError> {
        Self::start_from(config, CaptureTarget::SinkMonitor)
    }

    pub fn start_from(config: &AudioConfig, target: CaptureTarget) -> Result<Self, AudioError> {
        let settings = CaptureSettings {
            layout: config.channels,
            rate: config.sample_rate.hz(),
            latency_frames: config.frame_samples(),
            target,
        };
        let channels = usize::from(config.channels.channel_count());

        let (writer, consumer) = sample_ring(settings.rate, channels, MIN_RING_MILLISECONDS);
        let overruns = Arc::new(AtomicU64::new(0));
        let waiter: SharedWaiter = Arc::new(Mutex::new(None));

        let callbacks = CaptureCallbacks {
            writer,
            overruns: Arc::clone(&overruns),
            waiter: Arc::clone(&waiter),
            startup: None,
            channels,
        };

        let (thread, native) = PipewireThread::spawn(thread_name(target), move |quit, startup| {
            let mut callbacks = callbacks;

            callbacks.startup = Some(startup);
            run_capture(&settings, callbacks, quit)
        })?;

        let resampler = PcmResampler::new(
            native.rate,
            config.sample_rate.hz(),
            config.channels.channel_count(),
        )?;

        Ok(Self {
            source: SampleSource::new(consumer, resampler, channels),
            thread,
            waiter,
            overruns,
            native_rate: native.rate,
        })
    }

    pub fn native_rate(&self) -> u32 {
        self.native_rate
    }

    pub fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }

    pub fn try_read_frame(&mut self, frame: &mut [f32]) -> Result<bool, AudioError> {
        self.source.fill(frame)
    }

    pub fn read_frame(&mut self, frame: &mut [f32], timeout: Duration) -> Result<bool, AudioError> {
        *self.waiter.lock() = Some(thread::current());

        let deadline = Instant::now() + timeout;

        loop {
            if self.source.fill(frame)? {
                return Ok(true);
            }

            if !self.thread.is_running() {
                return Err(AudioError::PipeWireStopped);
            }

            let now = Instant::now();

            if now >= deadline {
                return Ok(false);
            }

            thread::park_timeout(deadline - now);
        }
    }
}

impl AudioInput for AudioCapture {
    fn read_frame(&mut self, frame: &mut [f32], timeout: Duration) -> Result<bool, AudioError> {
        AudioCapture::read_frame(self, frame, timeout)
    }

    fn overruns(&self) -> u64 {
        AudioCapture::overruns(self)
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    #[test]
    #[ignore = "needs a running PipeWire session"]
    fn default_sink_monitor_delivers_frames() {
        let config = AudioConfig::default();
        let mut capture = AudioCapture::start(&config).unwrap();

        let frame_samples = config.opus.frame_duration.samples_at(config.sample_rate) * 2;
        let mut frame = vec![0.0; frame_samples];
        let mut delivered = 0;

        for _ in 0..100 {
            if capture
                .read_frame(&mut frame, Duration::from_secs(1))
                .unwrap()
            {
                delivered += 1;
            }
        }

        assert_eq!(capture.native_rate(), config.sample_rate.hz());
        assert!(delivered >= 90, "only {delivered} frames in 100 reads");
    }
}
