mod codec_api;
mod com;
mod media_type;
mod pack;
mod params;
mod stream;
#[cfg(test)]
mod tests;

use std::{
    collections::VecDeque,
    mem, thread,
    time::{Duration, Instant},
};

use rusplay_config::{MediaFoundationAdapter, MediaFoundationConfig, RateControl, VideoConfig};
use rusplay_core::{
    BitDepth, ChromaSiting, ChromaSubsampling, Codec, ColorSpace, EncodedFrame, Frame, FrameRate,
    HdrLevels, PixelFormat, Resolution, Timestamp,
};
use windows::{
    Win32::Media::MediaFoundation::{
        IMFMediaType, IMFSample, MF_E_INVALIDMEDIATYPE, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    },
    core::Error,
};

pub(crate) use self::com::AdapterInfo;
use self::{
    codec_api::{CodecSetting, Refusal},
    com::{Apartment, CodedSample, Event, Output, Runtime, SampleTiming, Transform},
    pack::{Layout, pack},
    params::MediaFoundationParams,
};
use crate::{
    Backend, Capabilities, EncodeError, MftMessage, MftStream, VideoEncoder,
    input::{YuvFrame, fourcc_for},
    obu::AccessUnit,
    pool::FramePool,
};

const BACKEND: Backend = Backend::MediaFoundation;
const PROBE_RESOLUTION: Resolution = Resolution::new(1280, 720);
const HUNDRED_NS_PER_MICROSECOND: i64 = 10;
const HUNDRED_NS_PER_SECOND: i64 = 10_000_000;
const PIPELINED_OUTPUT_WAIT: Duration = Duration::from_millis(50);
const EVENT_POLL: Duration = Duration::from_micros(250);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Settings {
    codec: Codec,
    format: PixelFormat,
    color: ColorSpace,
    siting: ChromaSiting,
    frame_rate: FrameRate,
    vbv_frames: u8,
    bitrate_kbps: u32,
    rate_control: RateControl,
    params: MediaFoundationParams,
}

impl Settings {
    fn new(
        video: &VideoConfig,
        media: &MediaFoundationConfig,
        siting: ChromaSiting,
        params: MediaFoundationParams,
    ) -> Self {
        Self {
            codec: video.stream_codec(),
            format: video.stream_pixel_format(),
            color: video.color,
            siting,
            frame_rate: video.stream_frame_rate(),
            vbv_frames: video.vbv_frames,
            bitrate_kbps: video.bitrate_kbps,
            rate_control: media.rate_control,
            params,
        }
    }
}

pub(crate) fn hardware_adapters() -> Vec<AdapterInfo> {
    com::adapters()
        .unwrap_or_default()
        .into_iter()
        .filter(|adapter| !adapter.software)
        .collect()
}

fn adapter_luid(
    choice: MediaFoundationAdapter,
    listed: Result<Vec<AdapterInfo>, EncodeError>,
) -> Result<Option<u64>, EncodeError> {
    let missing = EncodeError::AdapterMissing { adapter: choice };

    match choice {
        MediaFoundationAdapter::Auto => Ok(listed
            .ok()
            .and_then(|all| all.into_iter().find(|adapter| !adapter.software))
            .map(|adapter| adapter.luid)),
        MediaFoundationAdapter::Index(index) => listed?
            .get(index as usize)
            .map(|adapter| Some(adapter.luid))
            .ok_or(missing),
        MediaFoundationAdapter::Luid(luid) => listed?
            .iter()
            .any(|adapter| adapter.luid == luid)
            .then_some(Some(luid))
            .ok_or(missing),
    }
}

fn offered(codec: Codec, format: PixelFormat) -> Result<(), EncodeError> {
    if format.chroma != ChromaSubsampling::Yuv420 {
        return Err(EncodeError::ChromaUnsupported {
            backend: BACKEND,
            chroma: format.chroma,
        });
    }

    if media_type::profile(codec, format.depth).is_none() {
        return Err(EncodeError::BitDepthUnsupported {
            backend: BACKEND,
            depth: format.depth,
        });
    }

    Ok(())
}

fn candidate_refusal(error: EncodeError, settings: &Settings) -> EncodeError {
    match error {
        EncodeError::MediaTypeRejected { .. } if settings.format.depth != BitDepth::Eight => {
            EncodeError::BitDepthUnsupported {
                backend: BACKEND,
                depth: settings.format.depth,
            }
        }

        other => other,
    }
}

fn apply_setting(
    transform: &Transform,
    setting: CodecSetting,
    rate_control: RateControl,
) -> Result<(), EncodeError> {
    match (
        transform.set_value(setting.property, setting.value),
        setting.refusal,
    ) {
        (Ok(()), _) | (Err(_), Refusal::Optional) => Ok(()),
        (Err(source), Refusal::Value) => Err(EncodeError::CodecApiValue {
            property: setting.property.name(),
            source,
        }),
        (Err(_), Refusal::RateControl) => Err(EncodeError::RateControlUnsupported {
            backend: BACKEND,
            rate_control,
        }),
        (Err(_), Refusal::Parameter(key)) => Err(EncodeError::DriverParameterUnsupported {
            backend: BACKEND,
            key: key.to_owned(),
        }),
    }
}

fn rejected(stream: MftStream, codec: Codec) -> impl FnOnce(Error) -> EncodeError {
    move |source| EncodeError::MediaTypeRejected {
        stream,
        codec,
        source,
    }
}

fn input_type(
    transform: &Transform,
    settings: &Settings,
    resolution: Resolution,
) -> Result<IMFMediaType, EncodeError> {
    let layout = Layout::of(resolution, settings.format.depth);
    let wanted = media_type::input(settings, resolution, layout.stride);
    let subtype = media_type::input_subtype(settings.format.depth);
    let offered = transform.input_types();

    if offered.is_empty() {
        return com::media_type(&wanted).map_err(EncodeError::MediaTypeBuild);
    }

    let chosen = offered
        .into_iter()
        .find(|candidate| com::subtype(candidate) == Some(subtype))
        .ok_or_else(|| {
            rejected(MftStream::Input, settings.codec)(Error::from(MF_E_INVALIDMEDIATYPE))
        })?;

    com::apply(&chosen, &wanted).map_err(EncodeError::MediaTypeBuild)?;

    Ok(chosen)
}

fn configure(
    transform: &Transform,
    settings: &Settings,
    resolution: Resolution,
) -> Result<(), EncodeError> {
    for setting in codec_api::stream_settings(settings) {
        apply_setting(transform, setting, settings.rate_control)?;
    }

    let output = com::media_type(&media_type::output(settings, resolution))
        .map_err(EncodeError::MediaTypeBuild)?;

    transform
        .set_output_type(&output)
        .map_err(rejected(MftStream::Output, settings.codec))?;

    let input = input_type(transform, settings, resolution)?;

    transform
        .set_input_type(&input)
        .map_err(rejected(MftStream::Input, settings.codec))?;

    for (message, kind) in [
        (
            MftMessage::BeginStreaming,
            MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        ),
        (
            MftMessage::StartOfStream,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        ),
    ] {
        transform
            .message(kind)
            .map_err(|source| EncodeError::MftMessage { message, source })?;
    }

    Ok(())
}

enum Selection {
    Accepted(Transform),
    Refused(EncodeError),
}

fn select(
    luid: Option<u64>,
    settings: &Settings,
    resolution: Resolution,
) -> Result<Selection, EncodeError> {
    if let Err(refusal) = offered(settings.codec, settings.format) {
        return Ok(Selection::Refused(refusal));
    }

    let mut refusal = EncodeError::CodecUnsupported {
        backend: BACKEND,
        codec: settings.codec,
    };

    for activate in com::hardware_encoders(settings.codec, luid)? {
        let configured = Transform::activate(activate).and_then(|transform| {
            configure(&transform, settings, resolution)?;
            Ok(transform)
        });

        match configured {
            Ok(transform) => return Ok(Selection::Accepted(transform)),
            Err(error) => refusal = candidate_refusal(error, settings),
        }
    }

    Ok(Selection::Refused(refusal))
}

pub(crate) fn capabilities(media: &MediaFoundationConfig) -> Result<Capabilities, EncodeError> {
    let params = MediaFoundationParams::parse(&media.params)?;
    let video = VideoConfig::default();

    let _apartment = Apartment::enter()?;
    let _runtime = Runtime::start()?;
    let luid = adapter_luid(media.adapter, com::adapters())?;

    Capabilities::probe(BACKEND, |codec, format| {
        let settings = Settings {
            codec,
            format,
            ..Settings::new(&video, media, ChromaSiting::default(), params.clone())
        };

        Ok(matches!(
            select(luid, &settings, PROBE_RESOLUTION)?,
            Selection::Accepted(_)
        ))
    })
}

fn hundred_ns(timestamp: Timestamp) -> i64 {
    i64::try_from(timestamp.as_micros())
        .unwrap_or(i64::MAX)
        .saturating_mul(HUNDRED_NS_PER_MICROSECOND)
}

fn from_hundred_ns(time: i64) -> Timestamp {
    Timestamp::from_micros(u64::try_from(time / HUNDRED_NS_PER_MICROSECOND).unwrap_or(0))
}

fn frame_duration(rate: FrameRate) -> i64 {
    if rate.numerator == 0 {
        return 0;
    }

    HUNDRED_NS_PER_SECOND.saturating_mul(i64::from(rate.denominator)) / i64::from(rate.numerator)
}

struct Session {
    transform: Transform,
    resolution: Resolution,
    hdr: HdrLevels,
    layout: Layout,
    output_size: Option<u32>,
    credits: u32,
    pending: Option<IMFSample>,
    in_flight: VecDeque<Timestamp>,
    outputs: VecDeque<EncodedFrame>,
    pool: FramePool,
}

impl Session {
    fn open(
        luid: Option<u64>,
        settings: &Settings,
        resolution: Resolution,
    ) -> Result<Self, EncodeError> {
        let transform = match select(luid, settings, resolution)? {
            Selection::Accepted(transform) => transform,
            Selection::Refused(refusal) => return Err(refusal),
        };
        let output_size = transform
            .output_buffer_size()
            .map_err(EncodeError::MftOutput)?;

        Ok(Self {
            transform,
            resolution,
            hdr: settings.color.hdr,
            layout: Layout::of(resolution, settings.format.depth),
            output_size,
            credits: 0,
            pending: None,
            in_flight: VecDeque::new(),
            outputs: VecDeque::new(),
            pool: FramePool::default(),
        })
    }

    fn submit(&mut self) -> Result<(), EncodeError> {
        if self.credits == 0 {
            return Ok(());
        }

        if let Some(sample) = self.pending.take() {
            self.transform
                .process_input(&sample)
                .map_err(EncodeError::MftInput)?;
            self.credits -= 1;
        }

        Ok(())
    }

    fn exchange(
        &mut self,
        sample: IMFSample,
        timestamp: Timestamp,
        codec: Codec,
    ) -> Result<Option<EncodedFrame>, EncodeError> {
        self.pending = Some(sample);
        self.in_flight.push_back(timestamp);
        self.submit()?;

        let mut deadline = None;

        loop {
            if self.pending.is_none()
                && let Some(front) = self.outputs.pop_front()
            {
                return Ok(Some(front));
            }

            let Some(event) = self
                .transform
                .next_event(deadline.is_none())
                .map_err(EncodeError::MftEvent)?
            else {
                if deadline.is_some_and(|limit| Instant::now() >= limit) {
                    return Ok(self.outputs.pop_front());
                }

                thread::sleep(EVENT_POLL);
                continue;
            };

            match event {
                Event::NeedInput => {
                    self.credits += 1;
                    if self.pending.is_some() {
                        self.submit()?;
                    } else {
                        deadline.get_or_insert_with(|| Instant::now() + PIPELINED_OUTPUT_WAIT);
                    }
                }

                Event::HaveOutput => self.drain(codec)?,
                Event::Failed(status) => return Err(EncodeError::MftFailed(Error::from(status))),
                Event::Other => {}
            }
        }
    }

    fn drain(&mut self, codec: Codec) -> Result<(), EncodeError> {
        let fallback = u32::try_from(self.layout.len()).unwrap_or(u32::MAX);
        let provided = self
            .output_size
            .map(|size| com::output_sample(size.max(fallback)))
            .transpose()
            .map_err(EncodeError::MftOutput)?;

        match self
            .transform
            .process_output(provided)
            .map_err(EncodeError::MftOutput)?
        {
            Output::Sample(sample) => {
                if let Some(frame) = self.read(&sample, codec)? {
                    self.outputs.push_back(frame);
                }
            }

            Output::StreamChange => self
                .transform
                .renegotiate_output()
                .map_err(rejected(MftStream::Output, codec))?,
            Output::NeedMoreInput => {}
        }

        Ok(())
    }

    fn read(
        &mut self,
        sample: &IMFSample,
        codec: Codec,
    ) -> Result<Option<EncodedFrame>, EncodeError> {
        let mut unit = AccessUnit::new(codec == Codec::Av1, self.pool.take());
        let mut coded_bytes = 0;

        let CodedSample { time, clean_point } = com::read_sample(sample, |bytes| {
            coded_bytes = bytes.len();

            if !bytes.is_empty() {
                unit.push(bytes);
            }
        })
        .map_err(EncodeError::SampleRead)?;

        let submitted = self.in_flight.pop_front();
        let mut data = unit.finish();

        if coded_bytes == 0 {
            self.pool.give_back(data);
            return Ok(None);
        }

        let keyframe = stream::complete(codec, &self.hdr, clean_point, &mut data);
        let timestamp = time.map(from_hundred_ns).or(submitted).unwrap_or_default();

        Ok(Some(EncodedFrame {
            codec,
            timestamp,
            keyframe,
            data: self.pool.wrap(data),
        }))
    }
}

pub struct MediaFoundationEncoder {
    session: Option<Session>,
    luid: Option<u64>,
    settings: Settings,
    resolution: Option<Resolution>,
    keyframe_requested: bool,
    runtime: Option<Runtime>,
}

unsafe impl Send for MediaFoundationEncoder {}

impl MediaFoundationEncoder {
    pub fn new(
        video: &VideoConfig,
        media: &MediaFoundationConfig,
        siting: ChromaSiting,
    ) -> Result<Self, EncodeError> {
        let params = MediaFoundationParams::parse(&media.params)?;
        let settings = Settings::new(video, media, siting, params);

        if media_type::primaries(settings.color.primaries).is_none() {
            return Err(EncodeError::ColorPrimariesUnsignalable {
                backend: BACKEND,
                primaries: settings.color.primaries,
            });
        }

        offered(settings.codec, settings.format)?;

        let _apartment = Apartment::enter()?;
        let runtime = Runtime::start()?;
        let luid = adapter_luid(media.adapter, com::adapters())?;

        let mut encoder = Self {
            session: None,
            luid,
            settings,
            resolution: video.resolution,
            keyframe_requested: false,
            runtime: Some(runtime),
        };

        match encoder.resolution {
            Some(resolution) => {
                encoder.session = Some(Session::open(luid, &encoder.settings, resolution)?);
            }

            None => {
                if let Selection::Refused(refusal) =
                    select(luid, &encoder.settings, PROBE_RESOLUTION)?
                {
                    return Err(refusal);
                }
            }
        }

        Ok(encoder)
    }

    fn session(&mut self, resolution: Resolution) -> Result<&mut Session, EncodeError> {
        let session = match &mut self.session {
            Some(session) => session,
            empty => empty.insert(Session::open(self.luid, &self.settings, resolution)?),
        };

        if session.resolution == resolution {
            Ok(session)
        } else {
            Err(EncodeError::FrameResolutionMismatch {
                backend: BACKEND,
                expected: session.resolution,
                actual: resolution,
            })
        }
    }
}

impl Drop for MediaFoundationEncoder {
    fn drop(&mut self) {
        let _apartment = Apartment::enter();

        self.session = None;
        self.runtime = None;
    }
}

impl VideoEncoder for MediaFoundationEncoder {
    fn encode(&mut self, frame: &Frame) -> Result<Option<EncodedFrame>, EncodeError> {
        let view = YuvFrame::from_frame(frame, BACKEND, self.settings.format)?;

        self.encode_planes(&view, frame.timestamp)
    }

    fn reads_planes(&self) -> bool {
        true
    }

    fn encode_planes(
        &mut self,
        planes: &YuvFrame<'_>,
        timestamp: Timestamp,
    ) -> Result<Option<EncodedFrame>, EncodeError> {
        if planes.format != self.settings.format {
            return Err(EncodeError::FrameFormatMismatch {
                backend: BACKEND,
                expected: fourcc_for(self.settings.format),
                actual: fourcc_for(planes.format),
            });
        }

        if let Some(expected) = self.resolution
            && planes.resolution != expected
        {
            return Err(EncodeError::FrameResolutionMismatch {
                backend: BACKEND,
                expected,
                actual: planes.resolution,
            });
        }

        let _apartment = Apartment::enter()?;
        let requested = mem::take(&mut self.keyframe_requested);
        let codec = self.settings.codec;
        let rate_control = self.settings.rate_control;
        let timing = SampleTiming {
            time: hundred_ns(timestamp),
            duration: frame_duration(self.settings.frame_rate),
        };
        let session = self.session(planes.resolution)?;

        if requested {
            apply_setting(
                &session.transform,
                codec_api::force_keyframe(),
                rate_control,
            )?;
        }

        let layout = session.layout;
        let sample = com::input_sample(layout.len(), |out| pack(planes, layout, out), timing)
            .map_err(EncodeError::SampleBuild)?;

        session.exchange(sample, timestamp, codec)
    }

    fn request_keyframe(&mut self) {
        self.keyframe_requested = true;
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<(), EncodeError> {
        let bps = codec_api::bitrate_bps(kbps).ok_or(EncodeError::BitrateRejected {
            backend: BACKEND,
            kbps,
        })?;

        self.settings.bitrate_kbps = kbps;

        let rate_control = self.settings.rate_control;

        if matches!(rate_control, RateControl::ConstantQuality { .. }) {
            return Ok(());
        }

        let Some(session) = &self.session else {
            return Ok(());
        };

        let _apartment = Apartment::enter()?;

        apply_setting(
            &session.transform,
            codec_api::mean_bitrate(bps),
            rate_control,
        )
    }
}
