use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use cpal::{
    BufferSize, ErrorKind, SampleFormat, StreamConfig, SupportedStreamConfig,
    SupportedStreamConfigRange,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use parking_lot::Mutex;
use rusplay_config::{AudioConfig, DeviceName};

use crate::{
    AudioError, AudioInput, AudioOutput, AudioOutputStats, PcmResampler,
    playout::{BYTES_PER_SAMPLE, Feed, JitterPolicy, PlaybackCounters, Playout},
    ring::{MIN_RING_MILLISECONDS, playback_ring_rate, ring_milliseconds, sample_ring},
    source::{SampleSource, SharedWaiter, wake},
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const PREALLOCATED_CALLBACK_FRAMES: usize = 8192;
const KNOWN_VIRTUAL_CABLES: [&str; 7] = [
    "CABLE Input",
    "CABLE-A Input",
    "CABLE-B Input",
    "VoiceMeeter Input",
    "VoiceMeeter Aux Input",
    "Virtual Audio Cable",
    "BlackHole",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackTarget {
    #[default]
    Device,
    VirtualSource,
}

type FailureSlot = Arc<Mutex<Option<cpal::Error>>>;
type StartupSender = mpsc::Sender<Result<u32, AudioError>>;

fn is_fatal(kind: ErrorKind) -> bool {
    !matches!(
        kind,
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied | ErrorKind::Xrun
    )
}

fn failure_recorder(slot: &FailureSlot) -> impl FnMut(cpal::Error) + Send + 'static {
    let slot = Arc::clone(slot);

    move |error| {
        if is_fatal(error.kind()) {
            slot.lock().get_or_insert(error);
        }
    }
}

fn channel_count(config: &AudioConfig) -> u16 {
    u16::from(config.channels.channel_count())
}

fn choose_config(
    ranges: impl Iterator<Item = SupportedStreamConfigRange>,
    channels: u16,
    preferred: &[u32],
) -> Option<SupportedStreamConfig> {
    let candidates: Vec<SupportedStreamConfigRange> = ranges
        .filter(|range| range.channels() == channels && range.sample_format() == SampleFormat::F32)
        .collect();

    preferred
        .iter()
        .find_map(|rate| {
            candidates
                .iter()
                .find_map(|range| (*range).try_with_sample_rate(*rate))
        })
        .or_else(|| {
            candidates
                .into_iter()
                .next()
                .map(SupportedStreamConfigRange::with_max_sample_rate)
        })
}

fn choose_output_config(
    ranges: &[SupportedStreamConfigRange],
    channels: u16,
    preferred: &[u32],
    spread_mono: bool,
) -> Option<SupportedStreamConfig> {
    choose_config(ranges.iter().copied(), channels, preferred).or_else(|| {
        let spread = spread_mono && channels == 1;
        let device_channels = ranges
            .iter()
            .find(|range| spread && range.sample_format() == SampleFormat::F32)?
            .channels();

        choose_config(ranges.iter().copied(), device_channels, preferred)
    })
}

fn virtual_cable_index(
    names: &[&str],
    configured: Option<DeviceName>,
) -> Result<usize, AudioError> {
    if let Some(wanted) = configured {
        return names
            .iter()
            .position(|name| wanted.matches(name))
            .ok_or(AudioError::OutputDeviceNotFound(wanted));
    }

    KNOWN_VIRTUAL_CABLES
        .iter()
        .find_map(|cable| {
            let cable = cable.to_lowercase();

            names
                .iter()
                .position(|name| name.to_lowercase().contains(&cable))
        })
        .ok_or(AudioError::VirtualMicrophoneMissing)
}

fn output_device(config: &AudioConfig, target: PlaybackTarget) -> Result<cpal::Device, AudioError> {
    let host = cpal::default_host();

    match target {
        PlaybackTarget::Device => host
            .default_output_device()
            .ok_or(AudioError::OutputDeviceMissing),

        PlaybackTarget::VirtualSource => {
            let mut devices: Vec<(String, cpal::Device)> = host
                .output_devices()
                .map_err(AudioError::DeviceQuery)?
                .filter_map(|device| {
                    let name = device.description().ok()?.name().to_owned();

                    Some((name, device))
                })
                .collect();

            let names: Vec<&str> = devices.iter().map(|(name, _)| name.as_str()).collect();
            let index = virtual_cable_index(&names, config.microphone.output_device)?;

            Ok(devices.swap_remove(index).1)
        }
    }
}

fn spread_frames(
    samples: &[[u8; BYTES_PER_SAMPLE]],
    channels: usize,
    out: &mut [f32],
    device_channels: usize,
) {
    for (device_frame, frame) in out
        .chunks_exact_mut(device_channels)
        .zip(samples.chunks_exact(channels))
    {
        for (index, slot) in device_frame.iter_mut().enumerate() {
            *slot = f32::from_le_bytes(frame[index % channels]);
        }
    }
}

fn stream_config(chosen: &SupportedStreamConfig) -> StreamConfig {
    StreamConfig {
        channels: chosen.channels(),
        sample_rate: chosen.sample_rate(),
        buffer_size: BufferSize::Default,
    }
}

struct StreamThread {
    quit: mpsc::Sender<()>,
    join: Option<JoinHandle<()>>,
    failure: FailureSlot,
}

impl StreamThread {
    fn spawn<Build>(name: &str, build: Build) -> Result<(Self, u32), AudioError>
    where
        Build: FnOnce(&FailureSlot) -> Result<(cpal::Stream, u32), AudioError> + Send + 'static,
    {
        let (quit, quit_receiver) = mpsc::channel::<()>();
        let (startup, startup_receiver) = mpsc::channel();
        let failure: FailureSlot = Arc::new(Mutex::new(None));
        let worker_failure = Arc::clone(&failure);

        let join = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || run_stream(build, &worker_failure, &startup, &quit_receiver))
            .map_err(AudioError::ThreadSpawn)?;

        let mut running = Self {
            quit,
            join: Some(join),
            failure,
        };

        match startup_receiver.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(rate)) => Ok((running, rate)),

            Ok(Err(error)) => {
                running.stop();
                Err(error)
            }

            Err(_) => {
                running.stop();
                Err(AudioError::StreamStartupTimeout {
                    waited: STARTUP_TIMEOUT,
                })
            }
        }
    }

    fn check(&self) -> Result<(), AudioError> {
        if let Some(error) = self.failure.lock().clone() {
            return Err(AudioError::StreamFailed(error));
        }

        if self.join.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(AudioError::StreamStopped);
        }

        Ok(())
    }

    fn stop(&mut self) {
        let _ = self.quit.send(());

        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for StreamThread {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_stream<Build>(
    build: Build,
    failure: &FailureSlot,
    startup: &StartupSender,
    quit: &mpsc::Receiver<()>,
) where
    Build: FnOnce(&FailureSlot) -> Result<(cpal::Stream, u32), AudioError>,
{
    let stream = match build(failure) {
        Ok((stream, rate)) => match stream.play() {
            Ok(()) => {
                let _ = startup.send(Ok(rate));
                stream
            }

            Err(error) => {
                let _ = startup.send(Err(AudioError::StreamOpen(error)));

                return;
            }
        },

        Err(error) => {
            let _ = startup.send(Err(error));

            return;
        }
    };

    let _ = quit.recv();

    drop(stream);
}

fn open_output(
    config: &AudioConfig,
    target: PlaybackTarget,
    playout: Playout,
    channels: usize,
    failure: &FailureSlot,
) -> Result<(cpal::Stream, u32), AudioError> {
    let device = output_device(config, target)?;

    let device_rate = device
        .default_output_config()
        .map_err(AudioError::DeviceQuery)?
        .sample_rate();
    let ranges: Vec<SupportedStreamConfigRange> = device
        .supported_output_configs()
        .map_err(AudioError::DeviceQuery)?
        .collect();
    let wanted = channel_count(config);

    let chosen = choose_output_config(
        &ranges,
        wanted,
        &[device_rate, config.sample_rate.hz()],
        target == PlaybackTarget::VirtualSource,
    )
    .ok_or(AudioError::DeviceFormatUnsupported { channels: wanted })?;

    let rate = chosen.sample_rate();
    let device_channels = usize::from(chosen.channels());
    let mut playout = playout;
    let mut scratch = vec![0_u8; PREALLOCATED_CALLBACK_FRAMES * channels * BYTES_PER_SAMPLE];

    playout.retarget(rate);

    let stream = device
        .build_output_stream::<f32, _, _>(
            stream_config(&chosen),
            move |out: &mut [f32], _| {
                let bytes = out.len() / device_channels * channels * BYTES_PER_SAMPLE;

                if scratch.len() < bytes {
                    scratch.resize(bytes, 0);
                }

                playout.render(&mut scratch[..bytes]);

                let (samples, _) = scratch[..bytes].as_chunks::<BYTES_PER_SAMPLE>();

                spread_frames(samples, channels, out, device_channels);
            },
            failure_recorder(failure),
            None,
        )
        .map_err(AudioError::StreamOpen)?;

    Ok((stream, rate))
}

pub struct AudioPlayback {
    feed: Feed,
    thread: StreamThread,
    counters: Arc<PlaybackCounters>,
    overflows: u64,
    native_rate: u32,
}

impl AudioPlayback {
    pub fn start(config: &AudioConfig) -> Result<Self, AudioError> {
        Self::start_to(config, PlaybackTarget::Device)
    }

    pub fn start_to(config: &AudioConfig, target: PlaybackTarget) -> Result<Self, AudioError> {
        let channels = usize::from(config.channels.channel_count());
        let policy = JitterPolicy::from_config(config);
        let rate = config.sample_rate.hz();

        let (writer, consumer) = sample_ring(
            playback_ring_rate(rate),
            channels,
            ring_milliseconds(config.jitter_buffer_max_ms.max(config.jitter_buffer_ms)),
        );
        let counters = Arc::new(PlaybackCounters::default());

        let playout = Playout::new(consumer, channels, policy, rate, Arc::clone(&counters));
        let stream_settings = *config;

        let (thread, native_rate) =
            StreamThread::spawn("rusplay-audio-playback", move |failure| {
                open_output(&stream_settings, target, playout, channels, failure)
            })?;

        let feed = Feed::new(writer, config, &policy, native_rate, Arc::clone(&counters))?;

        Ok(Self {
            feed,
            thread,
            counters,
            overflows: 0,
            native_rate,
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
        self.thread.check()?;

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

struct InputSink {
    writer: crate::ring::RingWriter,
    overruns: Arc<AtomicU64>,
    waiter: SharedWaiter,
    channels: usize,
}

fn open_input(
    config: &AudioConfig,
    sink: InputSink,
    failure: &FailureSlot,
) -> Result<(cpal::Stream, u32), AudioError> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or(AudioError::InputDeviceMissing)?;

    let device_rate = device
        .default_input_config()
        .map_err(AudioError::DeviceQuery)?
        .sample_rate();
    let ranges = device
        .supported_input_configs()
        .map_err(AudioError::DeviceQuery)?;
    let wanted = channel_count(config);

    let chosen = choose_config(ranges, wanted, &[config.sample_rate.hz(), device_rate])
        .ok_or(AudioError::DeviceFormatUnsupported { channels: wanted })?;

    let rate = chosen.sample_rate();
    let mut sink = sink;

    let stream = device
        .build_input_stream::<f32, _, _>(
            stream_config(&chosen),
            move |data: &[f32], _| {
                let dropped = sink.writer.write(data);

                if dropped > 0 {
                    sink.overruns
                        .fetch_add((dropped / sink.channels) as u64, Ordering::Relaxed);
                }

                wake(&sink.waiter);
            },
            failure_recorder(failure),
            None,
        )
        .map_err(AudioError::StreamOpen)?;

    Ok((stream, rate))
}

pub struct AudioCapture {
    source: SampleSource,
    thread: StreamThread,
    waiter: SharedWaiter,
    overruns: Arc<AtomicU64>,
    native_rate: u32,
}

impl AudioCapture {
    pub fn start(config: &AudioConfig) -> Result<Self, AudioError> {
        let channels = usize::from(config.channels.channel_count());
        let rate = playback_ring_rate(config.sample_rate.hz());

        let (writer, consumer) = sample_ring(rate, channels, MIN_RING_MILLISECONDS);
        let overruns = Arc::new(AtomicU64::new(0));
        let waiter: SharedWaiter = Arc::new(Mutex::new(None));

        let sink = InputSink {
            writer,
            overruns: Arc::clone(&overruns),
            waiter: Arc::clone(&waiter),
            channels,
        };
        let stream_settings = *config;

        let (thread, native_rate) =
            StreamThread::spawn("rusplay-microphone-capture", move |failure| {
                open_input(&stream_settings, sink, failure)
            })?;

        let resampler = PcmResampler::new(
            native_rate,
            config.sample_rate.hz(),
            config.channels.channel_count(),
        )?;

        Ok(Self {
            source: SampleSource::new(consumer, resampler, channels),
            thread,
            waiter,
            overruns,
            native_rate,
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

            self.thread.check()?;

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
mod tests {
    use cpal::SupportedBufferSize;

    use super::*;

    fn range(
        channels: u16,
        format: SampleFormat,
        min: u32,
        max: u32,
    ) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(channels, min, max, SupportedBufferSize::Unknown, format)
    }

    #[test]
    fn the_first_preferred_rate_a_float_range_holds_wins() {
        let ranges = vec![
            range(2, SampleFormat::I16, 8_000, 192_000),
            range(2, SampleFormat::F32, 44_100, 48_000),
        ];

        let chosen = choose_config(ranges.into_iter(), 2, &[96_000, 48_000]).unwrap();

        assert_eq!(chosen.sample_rate(), 48_000);
        assert_eq!(chosen.sample_format(), SampleFormat::F32);
    }

    #[test]
    fn without_a_preferred_rate_the_range_maximum_is_taken() {
        let ranges = vec![range(2, SampleFormat::F32, 8_000, 44_100)];

        let chosen = choose_config(ranges.into_iter(), 2, &[48_000]).unwrap();

        assert_eq!(chosen.sample_rate(), 44_100);
    }

    #[test]
    fn another_channel_count_or_integer_samples_find_nothing() {
        let ranges = vec![
            range(6, SampleFormat::F32, 48_000, 48_000),
            range(2, SampleFormat::I32, 48_000, 48_000),
        ];

        assert!(choose_config(ranges.into_iter(), 2, &[48_000]).is_none());
    }

    #[test]
    fn a_configured_name_picks_the_first_device_containing_it() {
        let names = ["Speakers (Realtek)", "CABLE Input (VB-Audio)", "Headset"];
        let wanted = DeviceName::new("headset").unwrap();

        assert_eq!(virtual_cable_index(&names, Some(wanted)).unwrap(), 2);
        assert!(matches!(
            virtual_cable_index(&names, Some(DeviceName::new("missing").unwrap())),
            Err(AudioError::OutputDeviceNotFound(name)) if name.as_str() == "missing"
        ));
    }

    #[test]
    fn without_a_name_the_first_known_cable_wins_in_preference_order() {
        let names = [
            "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)",
            "Speakers (Realtek)",
            "CABLE Input (VB-Audio Virtual Cable)",
        ];

        assert_eq!(virtual_cable_index(&names, None).unwrap(), 2);
        assert_eq!(virtual_cable_index(&names[..2], None).unwrap(), 0);
        assert!(matches!(
            virtual_cable_index(&names[1..2], None),
            Err(AudioError::VirtualMicrophoneMissing)
        ));
    }

    #[test]
    fn a_mono_microphone_may_open_a_stereo_cable() {
        let ranges = vec![range(2, SampleFormat::F32, 44_100, 48_000)];

        let spread = choose_output_config(&ranges, 1, &[48_000], true).unwrap();

        assert_eq!(spread.channels(), 2);
        assert!(choose_output_config(&ranges, 1, &[48_000], false).is_none());
        assert!(choose_output_config(&ranges, 6, &[48_000], true).is_none());
    }

    #[test]
    fn mono_frames_spread_to_every_device_channel() {
        let samples = [0.5_f32.to_le_bytes(), (-0.25_f32).to_le_bytes()];
        let mut out = [0.0; 4];

        spread_frames(&samples, 1, &mut out, 2);

        assert_eq!(out, [0.5, 0.5, -0.25, -0.25]);
    }

    #[test]
    fn route_changes_and_xruns_keep_the_stream() {
        assert!(!is_fatal(ErrorKind::DeviceChanged));
        assert!(!is_fatal(ErrorKind::Xrun));
        assert!(is_fatal(ErrorKind::DeviceNotAvailable));
        assert!(is_fatal(ErrorKind::StreamInvalidated));
    }
}

#[cfg(all(test, windows))]
mod live_tests {
    use rusplay_core::ChannelLayout;

    use super::*;
    use crate::hardware;

    fn microphone_config(output_device: &str) -> AudioConfig {
        let mut config = AudioConfig::default();

        config.microphone.output_device = Some(DeviceName::new(output_device).unwrap());
        config.microphone_stream()
    }

    #[test]
    fn a_named_output_that_does_not_exist_is_reported() {
        let config = microphone_config("rusplay-no-such-output-device");

        let opened = AudioPlayback::start_to(&config, PlaybackTarget::VirtualSource);

        match opened {
            Err(AudioError::OutputDeviceNotFound(name)) => {
                assert_eq!(name.as_str(), "rusplay-no-such-output-device");
            }

            Err(AudioError::DeviceQuery(error)) => {
                hardware::missing(format!("an audio device list ({error})"));
            }

            other => panic!("expected the output to be missing, got {:?}", other.err()),
        }
    }

    #[test]
    fn the_virtual_source_plays_mono_into_a_named_output() {
        let Some(name) = cpal::default_host()
            .default_output_device()
            .and_then(|device| device.description().ok())
            .map(|description| description.name().to_owned())
        else {
            hardware::missing("an audio output device");
            return;
        };
        let config = microphone_config(&name);

        let mut playback = AudioPlayback::start_to(&config, PlaybackTarget::VirtualSource).unwrap();
        let frame = vec![0.1; config.frame_samples()];

        for _ in 0..10 {
            playback.submit(&frame).unwrap();
        }

        assert_eq!(config.channels, ChannelLayout::Mono);
        assert!(playback.native_rate() > 0);
    }
}
