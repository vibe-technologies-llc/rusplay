use std::sync::{Arc, atomic::Ordering};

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
    AudioError, AudioOutput, AudioOutputStats,
    playout::{BYTES_PER_SAMPLE, Feed, JitterPolicy, PlaybackCounters, Playout},
    pw_common::{
        NegotiatedFormat, PipewireThread, StartupSender, format_pod_bytes, negotiated_format,
        node_latency,
    },
    ring::{playback_ring_rate, ring_milliseconds, sample_ring},
};

const VIRTUAL_SOURCE_NAME: &str = "rusplay-microphone";
const VIRTUAL_SOURCE_DESCRIPTION: &str = "Rusplay Microphone";
const VIRTUAL_SOURCE_CLASS: &str = "Audio/Source";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackTarget {
    #[default]
    Device,
    VirtualSource,
}

struct PlaybackCallbacks {
    playout: Playout,
    startup: Option<StartupSender>,
    channels: usize,
    fixed_format: Option<NegotiatedFormat>,
}

struct PlaybackSettings {
    layout: ChannelLayout,
    rate: u32,
    latency_frames: usize,
    target: PlaybackTarget,
}

fn run_playback(
    settings: &PlaybackSettings,
    callbacks: PlaybackCallbacks,
    quit: pipewire::channel::Receiver<()>,
) -> Result<(), AudioError> {
    pipewire::init();

    let mainloop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let mut props = match settings.target {
        PlaybackTarget::Device => properties! {
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Playback",
            *keys::MEDIA_ROLE => "Game",
            *keys::NODE_NAME => "rusplay-playback",
        },
        PlaybackTarget::VirtualSource => properties! {
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CLASS => VIRTUAL_SOURCE_CLASS,
            *keys::NODE_NAME => VIRTUAL_SOURCE_NAME,
            *keys::NODE_DESCRIPTION => VIRTUAL_SOURCE_DESCRIPTION,
        },
    };

    props.insert(
        *keys::NODE_LATENCY,
        node_latency(settings.latency_frames, settings.rate),
    );

    let stream = StreamBox::new(&core, "rusplay-playback", props)?;

    let _listener = stream
        .add_local_listener_with_user_data(callbacks)
        .param_changed(|_, state, id, param| {
            let Some(format) = negotiated_format(id, param) else {
                return;
            };

            state.playout.retarget(format.rate);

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
        .state_changed(|_, state, _, new| match new {
            StreamState::Error(reason) => {
                if let Some(startup) = state.startup.take() {
                    let _ = startup.send(Err(AudioError::PipeWireStream { reason }));
                }
            }

            StreamState::Paused | StreamState::Streaming => {
                if let Some(format) = state.fixed_format
                    && let Some(startup) = state.startup.take()
                {
                    let _ = startup.send(Ok(format));
                }
            }

            _ => {}
        })
        .process(|stream, state| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let requested = usize::try_from(buffer.requested()).unwrap_or(usize::MAX);
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let Some(mapped) = data.data() else {
                return;
            };

            let frame_bytes = state.channels * BYTES_PER_SAMPLE;
            let capacity = mapped.len() / frame_bytes;
            let frames = if requested == 0 {
                capacity
            } else {
                capacity.min(requested)
            };

            let rendered = state.playout.render(&mut mapped[..frames * frame_bytes]);

            let chunk = data.chunk_mut();

            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = i32::try_from(frame_bytes).unwrap_or(i32::MAX);
            *chunk.size_mut() = u32::try_from(rendered * frame_bytes).unwrap_or(u32::MAX);
        })
        .register()?;

    let pod_bytes = format_pod_bytes(settings.layout, settings.rate)?;
    let pod = Pod::from_bytes(&pod_bytes).ok_or(AudioError::PipeWireFormatEncode)?;

    let flags = match settings.target {
        PlaybackTarget::Device => {
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS
        }

        PlaybackTarget::VirtualSource => StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
    };

    stream.connect(Direction::Output, None, flags, &mut [pod])?;

    let loop_handle = mainloop.clone();
    let _quit = quit.attach(mainloop.loop_(), move |()| loop_handle.quit());

    mainloop.run();
    Ok(())
}

fn thread_name(target: PlaybackTarget) -> &'static str {
    match target {
        PlaybackTarget::Device => "rusplay-audio-playback",
        PlaybackTarget::VirtualSource => "rusplay-microphone-source",
    }
}

pub struct AudioPlayback {
    feed: Feed,
    thread: PipewireThread,
    counters: Arc<PlaybackCounters>,
    overflows: u64,
    native_rate: u32,
}

impl AudioPlayback {
    pub fn start(config: &AudioConfig) -> Result<Self, AudioError> {
        Self::start_to(config, PlaybackTarget::Device)
    }

    pub fn start_to(config: &AudioConfig, target: PlaybackTarget) -> Result<Self, AudioError> {
        let settings = PlaybackSettings {
            layout: config.channels,
            rate: config.sample_rate.hz(),
            latency_frames: config.frame_samples(),
            target,
        };
        let channels = usize::from(config.channels.channel_count());
        let policy = JitterPolicy::from_config(config);

        let (writer, consumer) = sample_ring(
            playback_ring_rate(settings.rate),
            channels,
            ring_milliseconds(config.jitter_buffer_max_ms.max(config.jitter_buffer_ms)),
        );
        let counters = Arc::new(PlaybackCounters::default());

        let playout = Playout::new(
            consumer,
            channels,
            policy,
            settings.rate,
            Arc::clone(&counters),
        );
        let fixed_format = match target {
            PlaybackTarget::Device => None,
            PlaybackTarget::VirtualSource => Some(NegotiatedFormat {
                rate: settings.rate,
                channels,
            }),
        };

        let callbacks = PlaybackCallbacks {
            playout,
            startup: None,
            channels,
            fixed_format,
        };

        let (thread, native) = PipewireThread::spawn(thread_name(target), move |quit, startup| {
            let mut callbacks = callbacks;

            callbacks.startup = Some(startup);
            run_playback(&settings, callbacks, quit)
        })?;

        let feed = Feed::new(writer, config, &policy, native.rate, Arc::clone(&counters))?;

        Ok(Self {
            feed,
            thread,
            counters,
            overflows: 0,
            native_rate: native.rate,
        })
    }

    pub fn native_rate(&self) -> u32 {
        self.native_rate
    }

    pub fn buffered_frames(&self) -> usize {
        self.feed.writer.buffered_frames()
    }

    pub fn underruns(&self) -> u64 {
        self.counters.underruns.load(Ordering::Relaxed)
    }

    pub fn trims(&self) -> u64 {
        self.counters.trims.load(Ordering::Relaxed)
    }

    pub fn jitter_target_us(&self) -> u32 {
        self.counters.jitter_target_us.load(Ordering::Relaxed)
    }

    pub fn overflows(&self) -> u64 {
        self.overflows
    }

    pub fn submit(&mut self, pcm: &[f32]) -> Result<usize, AudioError> {
        if !self.thread.is_running() {
            return Err(AudioError::PipeWireStopped);
        }

        let dropped = self.feed.submit(pcm)?;

        self.overflows += self.feed.writer.dropped_frames(dropped) as u64;

        Ok(dropped)
    }
}

impl AudioOutput for AudioPlayback {
    fn submit(&mut self, pcm: &[f32]) -> Result<usize, AudioError> {
        AudioPlayback::submit(self, pcm)
    }

    fn stats(&self) -> AudioOutputStats {
        AudioOutputStats {
            underruns: self.underruns(),
            trims: self.trims(),
            overflows: self.overflows(),
            jitter_target_us: self.jitter_target_us(),
        }
    }
}

#[cfg(test)]
mod live_tests {
    use std::{f32::consts::TAU, time::Duration};

    use super::*;
    use crate::AudioCapture;

    #[test]
    #[ignore = "needs a running PipeWire session and PIPEWIRE_NODE set to a null sink"]
    fn playback_reaches_a_capture_of_the_same_sink() {
        let target = std::env::var("PIPEWIRE_NODE");

        assert!(
            target.is_ok(),
            "set PIPEWIRE_NODE to a null sink so the test stays silent"
        );

        let config = AudioConfig::default();
        let channels = usize::from(config.channels.channel_count());
        let frame_samples = config.opus.frame_duration.samples_at(config.sample_rate);

        let mut capture = AudioCapture::start(&config).unwrap();
        let mut playback = AudioPlayback::start(&config).unwrap();

        let mut sent = 0;
        let mut peak = 0.0f32;
        let mut heard = vec![0.0; frame_samples * channels];

        for _ in 0..400 {
            let mut frame = vec![0.0; frame_samples * channels];

            for index in 0..frame_samples {
                let phase =
                    TAU * 997.0 * f32::from(u16::try_from(sent % 48_000).unwrap()) / 48_000.0;

                frame[index * channels] = 0.5 * phase.sin();
                frame[index * channels + 1] = 0.5 * phase.sin();
                sent += 1;
            }

            playback.submit(&frame).unwrap();

            if capture
                .read_frame(&mut heard, Duration::from_millis(100))
                .unwrap()
            {
                peak = heard
                    .iter()
                    .fold(peak, |peak, sample| peak.max(sample.abs()));
            }
        }

        assert!(peak > 0.4, "captured peak {peak}");
        assert_eq!(playback.native_rate(), config.sample_rate.hz());
    }

    #[test]
    #[ignore = "needs a running PipeWire session and PIPEWIRE_NODE=rusplay-microphone"]
    fn a_virtual_source_is_heard_by_a_source_capture() {
        use crate::{AudioCapture, CaptureTarget};

        assert_eq!(
            std::env::var("PIPEWIRE_NODE").as_deref(),
            Ok(VIRTUAL_SOURCE_NAME),
            "set PIPEWIRE_NODE=rusplay-microphone so the capture follows the virtual source"
        );

        let config = AudioConfig::default().microphone_stream();
        let frame_samples = config.frame_samples();

        let mut playback = AudioPlayback::start_to(&config, PlaybackTarget::VirtualSource).unwrap();
        let mut capture = AudioCapture::start_from(&config, CaptureTarget::Source).unwrap();

        let mut sent = 0;
        let mut peak = 0.0f32;
        let mut heard = vec![0.0; frame_samples];

        for _ in 0..400 {
            let frame: Vec<f32> = (0..frame_samples)
                .map(|_| {
                    let phase =
                        TAU * 997.0 * f32::from(u16::try_from(sent % 48_000).unwrap()) / 48_000.0;

                    sent += 1;
                    0.5 * phase.sin()
                })
                .collect();

            playback.submit(&frame).unwrap();

            if capture
                .read_frame(&mut heard, Duration::from_millis(100))
                .unwrap()
            {
                peak = heard
                    .iter()
                    .fold(peak, |peak, sample| peak.max(sample.abs()));
            }
        }

        assert!(peak > 0.4, "captured peak {peak}");
    }
}
