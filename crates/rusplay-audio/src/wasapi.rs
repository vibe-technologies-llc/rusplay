use std::{
    ffi::c_void,
    ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_config::AudioConfig;
use rusplay_core::ChannelLayout;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_FAILED},
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
                IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
                MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole,
                eRender,
            },
            KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE},
            Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT},
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            Threading::{
                AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
                WaitForSingleObject,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    AudioError, AudioInput, PcmResampler,
    mixdown::{ChannelMatrix, SampleEncoding, speaker_positions},
    ring::{MIN_RING_MILLISECONDS, RingWriter, sample_ring},
    silence::SilenceFill,
    source::{SampleSource, SharedWaiter, wake},
};

const THREAD_NAME: &str = "rusplay-audio-loopback";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const BUFFER_DURATION_HNS: i64 = 1_000_000;
const WAIT_SLICE_MS: u32 = 10;
const IDLE_AFTER: Duration = Duration::from_millis(30);
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_millis(500);
const EXTENSIBLE_EXTRA_BYTES: u16 = 22;
const SILENCE_CHUNK_FRAMES: usize = 480;

struct ComApartment;

impl ComApartment {
    fn enter() -> Result<Self, AudioError> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(AudioError::ComInit)?;

        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct ProAudioTask(HANDLE);

impl ProAudioTask {
    fn register() -> Option<Self> {
        let mut task_index = 0;

        unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &raw mut task_index) }
            .ok()
            .map(Self)
    }
}

impl Drop for ProAudioTask {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

struct Event(HANDLE);

impl Event {
    fn new() -> Result<Self, AudioError> {
        unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map(Self)
            .map_err(AudioError::LoopbackEvent)
    }

    fn wait(&self, milliseconds: u32) -> Result<(), AudioError> {
        if unsafe { WaitForSingleObject(self.0, milliseconds) } == WAIT_FAILED {
            return Err(AudioError::LoopbackWait(windows::core::Error::from_thread()));
        }

        Ok(())
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct MixFormat(*mut WAVEFORMATEX);

impl MixFormat {
    fn of(client: &IAudioClient) -> Result<Self, AudioError> {
        unsafe { client.GetMixFormat() }
            .map(Self)
            .map_err(AudioError::MixFormat)
    }

    fn describe(&self) -> Result<DeviceFormat, AudioError> {
        let base = unsafe { self.0.read_unaligned() };
        let tag = u32::from(base.wFormatTag);
        let bits = base.wBitsPerSample;

        let (float, mask) =
            if tag == WAVE_FORMAT_EXTENSIBLE && base.cbSize >= EXTENSIBLE_EXTRA_BYTES {
                let extensible = unsafe { self.0.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned() };
                let sub_format = extensible.SubFormat;
                let float = if sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    true
                } else if sub_format == KSDATAFORMAT_SUBTYPE_PCM {
                    false
                } else {
                    return Err(AudioError::MixFormatUnsupported {
                        tag: base.wFormatTag,
                        bits,
                    });
                };

                (float, extensible.dwChannelMask)
            } else if tag == WAVE_FORMAT_IEEE_FLOAT {
                (true, 0)
            } else if tag == WAVE_FORMAT_PCM {
                (false, 0)
            } else {
                return Err(AudioError::MixFormatUnsupported {
                    tag: base.wFormatTag,
                    bits,
                });
            };

        let encoding = SampleEncoding::from_container(float, bits).ok_or(
            AudioError::MixFormatUnsupported {
                tag: base.wFormatTag,
                bits,
            },
        )?;

        Ok(DeviceFormat {
            encoding,
            channels: usize::from(base.nChannels),
            mask,
            rate: base.nSamplesPerSec,
            block_align: usize::from(base.nBlockAlign),
        })
    }
}

impl Drop for MixFormat {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast_const().cast::<c_void>())) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeviceFormat {
    encoding: SampleEncoding,
    channels: usize,
    mask: u32,
    rate: u32,
    block_align: usize,
}

fn endpoint_id(device: &IMMDevice) -> Option<Vec<u16>> {
    let id = unsafe { device.GetId() }.ok()?;
    let wide = unsafe { id.as_wide() }.to_vec();

    unsafe { CoTaskMemFree(Some(id.0.cast_const().cast::<c_void>())) };
    Some(wide)
}

fn default_endpoint(enumerator: &IMMDeviceEnumerator) -> Result<IMMDevice, AudioError> {
    unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(AudioError::RenderEndpointMissing)
}

struct LoopbackStream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: DeviceFormat,
    endpoint: Option<Vec<u16>>,
}

impl LoopbackStream {
    fn open(enumerator: &IMMDeviceEnumerator, event: &Event) -> Result<Self, AudioError> {
        let device = default_endpoint(enumerator)?;
        let endpoint = endpoint_id(&device);

        let client: IAudioClient =
            unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(AudioError::EndpointActivate)?;
        let mix = MixFormat::of(&client)?;
        let format = mix.describe()?;

        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                BUFFER_DURATION_HNS,
                0,
                mix.0,
                None,
            )
        }
        .map_err(AudioError::LoopbackInit)?;
        unsafe { client.SetEventHandle(event.0) }.map_err(AudioError::LoopbackEvent)?;

        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(AudioError::LoopbackStart)?;

        unsafe { client.Start() }.map_err(AudioError::LoopbackStart)?;

        Ok(Self {
            client,
            capture,
            format,
            endpoint,
        })
    }

    fn drain(&self, pipeline: &mut Pipeline, sink: &mut Sink) -> Result<bool, AudioError> {
        let mut delivered = false;

        loop {
            let pending =
                unsafe { self.capture.GetNextPacketSize() }.map_err(AudioError::LoopbackRead)?;

            if pending == 0 {
                return Ok(delivered);
            }

            let mut data = ptr::null_mut();
            let mut frames = 0;
            let mut flags = 0;

            unsafe {
                self.capture
                    .GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)
            }
            .map_err(AudioError::LoopbackRead)?;

            let frame_count = frames as usize;
            let silent = flags & u32::try_from(AUDCLNT_BUFFERFLAGS_SILENT.0).unwrap_or(0) != 0;

            if silent || data.is_null() {
                pipeline.push_silence(frame_count, sink)?;
            } else {
                let bytes =
                    unsafe { slice::from_raw_parts(data, frame_count * self.format.block_align) };

                pipeline.push(bytes, sink)?;
            }

            unsafe { self.capture.ReleaseBuffer(frames) }.map_err(AudioError::LoopbackRead)?;
            delivered = true;
        }
    }
}

impl Drop for LoopbackStream {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

struct Sink {
    writer: RingWriter,
    overruns: Arc<AtomicU64>,
    waiter: SharedWaiter,
    channels: usize,
    silence: Vec<f32>,
}

impl Sink {
    fn write(&mut self, samples: &[f32]) {
        let dropped = self.writer.write(samples);

        if dropped > 0 {
            self.overruns
                .fetch_add((dropped / self.channels) as u64, Ordering::Relaxed);
        }

        wake(&self.waiter);
    }

    fn write_silence(&mut self, frames: usize) {
        let mut left = frames;

        while left > 0 {
            let chunk = left.min(SILENCE_CHUNK_FRAMES);
            let samples = chunk * self.channels;
            let dropped = self.writer.write(&self.silence[..samples]);

            if dropped > 0 {
                self.overruns
                    .fetch_add((dropped / self.channels) as u64, Ordering::Relaxed);
            }

            left -= chunk;
        }

        wake(&self.waiter);
    }
}

struct Pipeline {
    format: DeviceFormat,
    matrix: ChannelMatrix,
    resampler: PcmResampler,
    frame_scratch: Vec<f32>,
    mixed: Vec<f32>,
    resampled: Vec<f32>,
}

impl Pipeline {
    fn new(format: DeviceFormat, layout: ChannelLayout, rate: u32) -> Result<Self, AudioError> {
        let matrix = ChannelMatrix::new(&speaker_positions(format.channels, format.mask), layout);
        let resampler = PcmResampler::new(format.rate, rate, layout.channel_count())?;

        Ok(Self {
            format,
            matrix,
            resampler,
            frame_scratch: Vec::new(),
            mixed: Vec::new(),
            resampled: Vec::new(),
        })
    }

    fn push(&mut self, bytes: &[u8], sink: &mut Sink) -> Result<(), AudioError> {
        self.mixed.clear();
        self.matrix.mix_bytes(
            self.format.encoding,
            bytes,
            &mut self.frame_scratch,
            &mut self.mixed,
        );
        self.forward(sink)
    }

    fn push_silence(&mut self, frames: usize, sink: &mut Sink) -> Result<(), AudioError> {
        self.mixed.clear();
        self.mixed.resize(frames * self.matrix.outputs(), 0.0);
        self.forward(sink)
    }

    fn forward(&mut self, sink: &mut Sink) -> Result<(), AudioError> {
        self.resampled.clear();
        self.resampler.push(&self.mixed, &mut self.resampled)?;
        sink.write(&self.resampled);
        Ok(())
    }
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    native_rate: AtomicU32,
    reopens: AtomicU64,
    failure: Mutex<Option<AudioError>>,
}

#[derive(Clone, Copy)]
struct Settings {
    layout: ChannelLayout,
    rate: u32,
}

struct Follower<'a> {
    enumerator: &'a IMMDeviceEnumerator,
    event: &'a Event,
    settings: Settings,
    shared: &'a Shared,
}

impl Follower<'_> {
    fn open(&self) -> Result<(LoopbackStream, Pipeline), AudioError> {
        let stream = LoopbackStream::open(self.enumerator, self.event)?;
        let pipeline = Pipeline::new(stream.format, self.settings.layout, self.settings.rate)?;

        self.shared
            .native_rate
            .store(stream.format.rate, Ordering::Relaxed);
        Ok((stream, pipeline))
    }

    fn default_moved(&self, current: Option<&LoopbackStream>) -> bool {
        let Some(stream) = current else {
            return true;
        };
        let Ok(device) = default_endpoint(self.enumerator) else {
            return true;
        };

        endpoint_id(&device) != stream.endpoint
    }
}

fn run(
    settings: Settings,
    mut sink: Sink,
    shared: &Shared,
    startup: &mpsc::Sender<Result<u32, AudioError>>,
) {
    let _apartment = match ComApartment::enter() {
        Ok(apartment) => apartment,

        Err(error) => {
            let _ = startup.send(Err(error));

            return;
        }
    };
    let _task = ProAudioTask::register();

    let enumerator: IMMDeviceEnumerator =
        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(enumerator) => enumerator,

            Err(error) => {
                let _ = startup.send(Err(AudioError::EndpointEnumerator(error)));

                return;
            }
        };
    let event = match Event::new() {
        Ok(event) => event,

        Err(error) => {
            let _ = startup.send(Err(error));

            return;
        }
    };

    let follower = Follower {
        enumerator: &enumerator,
        event: &event,
        settings,
        shared,
    };

    let (stream, pipeline) = match follower.open() {
        Ok(opened) => opened,

        Err(error) => {
            let _ = startup.send(Err(error));

            return;
        }
    };

    let _ = startup.send(Ok(stream.format.rate));

    if let Err(error) = serve(&follower, stream, pipeline, &mut sink) {
        *shared.failure.lock() = Some(error);
    }
}

fn serve(
    follower: &Follower<'_>,
    stream: LoopbackStream,
    pipeline: Pipeline,
    sink: &mut Sink,
) -> Result<(), AudioError> {
    let mut active = Some((stream, pipeline));
    let mut silence = SilenceFill::new(follower.settings.rate, IDLE_AFTER, Instant::now());
    let mut next_check = Instant::now() + DEVICE_CHECK_INTERVAL;

    while !follower.shared.stop.load(Ordering::Relaxed) {
        follower.event.wait(WAIT_SLICE_MS)?;

        if let Some((stream, pipeline)) = active.as_mut() {
            match stream.drain(pipeline, sink) {
                Ok(true) => silence.audio_arrived(Instant::now()),
                Ok(false) => {}
                Err(_) => active = None,
            }
        }

        let now = Instant::now();

        if now >= next_check {
            next_check = now + DEVICE_CHECK_INTERVAL;

            if follower.default_moved(active.as_ref().map(|(stream, _)| stream)) {
                active = None;

                if let Ok(reopened) = follower.open() {
                    active = Some(reopened);
                    follower.shared.reopens.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        let due = silence.due(now);

        if due > 0 {
            sink.write_silence(due);
        }
    }

    Ok(())
}

pub struct LoopbackCapture {
    source: SampleSource,
    waiter: SharedWaiter,
    overruns: Arc<AtomicU64>,
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
}

impl LoopbackCapture {
    pub fn start(config: &AudioConfig) -> Result<Self, AudioError> {
        let settings = Settings {
            layout: config.channels,
            rate: config.sample_rate.hz(),
        };
        let channels = usize::from(config.channels.channel_count());

        let (writer, consumer) = sample_ring(settings.rate, channels, MIN_RING_MILLISECONDS);
        let overruns = Arc::new(AtomicU64::new(0));
        let waiter: SharedWaiter = Arc::new(Mutex::new(None));
        let shared = Arc::new(Shared::default());

        let sink = Sink {
            writer,
            overruns: Arc::clone(&overruns),
            waiter: Arc::clone(&waiter),
            channels,
            silence: vec![0.0; SILENCE_CHUNK_FRAMES * channels],
        };
        let (startup, startup_receiver) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);

        let join = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || run(settings, sink, &worker_shared, &startup))
            .map_err(AudioError::ThreadSpawn)?;

        let mut capture = Self {
            source: SampleSource::new(
                consumer,
                PcmResampler::new(
                    settings.rate,
                    settings.rate,
                    config.channels.channel_count(),
                )?,
                channels,
            ),
            waiter,
            overruns,
            shared,
            join: Some(join),
        };

        match startup_receiver.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(_)) => Ok(capture),

            Ok(Err(error)) => {
                capture.stop();
                Err(error)
            }

            Err(_) => {
                capture.stop();
                Err(AudioError::LoopbackStartupTimeout {
                    waited: STARTUP_TIMEOUT,
                })
            }
        }
    }

    pub fn native_rate(&self) -> u32 {
        self.shared.native_rate.load(Ordering::Relaxed)
    }

    pub fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }

    pub fn reopens(&self) -> u64 {
        self.shared.reopens.load(Ordering::Relaxed)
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

            self.check()?;

            let now = Instant::now();

            if now >= deadline {
                return Ok(false);
            }

            thread::park_timeout(deadline - now);
        }
    }

    fn check(&self) -> Result<(), AudioError> {
        if let Some(error) = self.shared.failure.lock().take() {
            return Err(error);
        }

        if self.join.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(AudioError::LoopbackStopped);
        }

        Ok(())
    }

    fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);

        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

impl AudioInput for LoopbackCapture {
    fn read_frame(&mut self, frame: &mut [f32], timeout: Duration) -> Result<bool, AudioError> {
        LoopbackCapture::read_frame(self, frame, timeout)
    }

    fn overruns(&self) -> u64 {
        LoopbackCapture::overruns(self)
    }
}

#[cfg(test)]
mod live_tests {
    use rusplay_core::SampleRate;

    use super::*;
    use crate::hardware;

    fn start_or_skip(config: &AudioConfig) -> Option<LoopbackCapture> {
        match LoopbackCapture::start(config) {
            Ok(capture) => Some(capture),

            Err(AudioError::RenderEndpointMissing(error)) => {
                hardware::missing(format!("a default audio output ({error})"));
                None
            }

            Err(error) => panic!("loopback capture failed to start: {error:?}"),
        }
    }

    fn read_frames(capture: &mut LoopbackCapture, config: &AudioConfig, reads: usize) -> usize {
        let mut frame =
            vec![0.0; config.frame_samples() * usize::from(config.channels.channel_count())];

        (0..reads)
            .filter(|_| {
                capture
                    .read_frame(&mut frame, Duration::from_secs(1))
                    .unwrap()
            })
            .count()
    }

    #[test]
    fn an_idle_output_still_delivers_a_steady_cadence() {
        let config = AudioConfig::default();
        let Some(mut capture) = start_or_skip(&config) else {
            return;
        };

        let started = Instant::now();
        let delivered = read_frames(&mut capture, &config, 100);
        let elapsed = started.elapsed();

        assert_eq!(delivered, 100);
        assert!(capture.native_rate() > 0);
        assert!(
            elapsed < Duration::from_secs(2),
            "100 frames of 5 ms took {elapsed:?}"
        );
    }

    #[test]
    fn another_rate_and_layout_are_converted() {
        let config = AudioConfig {
            sample_rate: SampleRate::Hz96000,
            channels: ChannelLayout::Surround51,
            ..AudioConfig::default()
        };
        let Some(mut capture) = start_or_skip(&config) else {
            return;
        };

        assert_eq!(read_frames(&mut capture, &config, 40), 40);
    }

    #[cfg(feature = "cpal")]
    #[test]
    #[ignore = "plays a -60 dBFS tone on the default output"]
    fn a_tone_played_on_the_default_output_comes_back() {
        const TONE_AMPLITUDE: f32 = 0.001;

        let config = AudioConfig::default();
        let Some(mut capture) = start_or_skip(&config) else {
            return;
        };
        let frame_samples = config.frame_samples();

        let player = thread::spawn(move || {
            let mut playback = crate::AudioPlayback::start(&config).unwrap();
            let rate = f32::from(u16::try_from(config.sample_rate.hz()).unwrap_or(u16::MAX));

            for index in 0..160_usize {
                let frame: Vec<f32> = (0..frame_samples)
                    .flat_map(|offset| {
                        let position = u16::try_from(index * frame_samples + offset).unwrap();
                        let time = f32::from(position) / rate;
                        let sample = (time * 1_000.0 * std::f32::consts::TAU).sin();

                        [sample * TONE_AMPLITUDE; 2]
                    })
                    .collect();

                playback.submit(&frame).unwrap();
                thread::sleep(Duration::from_millis(5));
            }
        });

        let mut frame = vec![0.0; frame_samples * 2];
        let mut peak = 0.0_f32;

        for _ in 0..200 {
            if capture
                .read_frame(&mut frame, Duration::from_secs(1))
                .unwrap()
            {
                peak = frame
                    .iter()
                    .fold(peak, |peak, sample| peak.max(sample.abs()));
            }
        }

        player.join().unwrap();

        assert!(peak > TONE_AMPLITUDE / 4.0, "loopback peak {peak}");
    }
}
