use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use parking_lot::{Mutex, MutexGuard};
use rusplay_capture::{
    CaptureError, CursorUpdate, Frame, OutputOffer, ShmFallback, Signal, SourceRefresh, Subscriber,
};
use rusplay_config::InitialDisplay;
use rusplay_core::{BitDepth, ColorSpace, FrameRate, Resolution};

use crate::{
    cover::{Cover, DesktopCover},
    displays::{DisplayEntry, DisplaySet, Layout},
    picture::Picture,
    tuning::TuningRefusals,
    upload::source_depth,
};

pub trait FrameSource: Send {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError>;

    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        None
    }

    fn shm_fallback(&self) -> Option<ShmFallback> {
        None
    }

    fn output_offer(&self) -> Option<OutputOffer> {
        None
    }

    fn source_refresh(&self) -> Option<SourceRefresh> {
        None
    }

    fn desktop_cover(&self) -> Option<DesktopCover> {
        None
    }

    fn signal_frames(&self, _signal: &Signal) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourceTraits {
    pub depth: BitDepth,
    pub color: ColorSpace,
}

impl SourceTraits {
    pub(crate) fn of(picture: &Picture) -> Option<Self> {
        let color = picture.color()?;
        let deepest = picture
            .frames()
            .map(|frame| source_depth(frame.format))
            .max_by_key(|depth| depth.bits())?;

        let depth = match deepest {
            BitDepth::Eight if color.transfer.is_hdr() => BitDepth::Ten,
            depth => depth,
        };

        Some(Self { depth, color })
    }
}

pub(crate) type Sources = Vec<Box<dyn FrameSource>>;
pub(crate) type LatestFrames = Vec<Option<Arc<Frame>>>;

pub struct CaptureFeed {
    sources: Mutex<Sources>,
    displays: DisplaySet,
    signalled: bool,
    retained: Mutex<Option<Picture>>,
    latest: Mutex<LatestFrames>,
    layout: Mutex<Option<Layout>>,
    cursors: Vec<Option<Subscriber<CursorUpdate>>>,
    cursor_signal: Option<Signal>,
    cursor_state: Mutex<Vec<Option<CursorUpdate>>>,
    covers: Vec<Option<DesktopCover>>,
    fallback: Option<ShmFallback>,
    offer: Option<OutputOffer>,
    refresh: Option<SourceRefresh>,
    traits: Mutex<Option<SourceTraits>>,
    capture_size: AtomicU64,
    refusals: TuningRefusals,
}

impl CaptureFeed {
    pub fn new(source: impl FrameSource + 'static) -> Arc<Self> {
        Self::tuned(source, TuningRefusals::default())
    }

    pub(crate) fn tuned(source: impl FrameSource + 'static, refusals: TuningRefusals) -> Arc<Self> {
        Self::with_displays(
            vec![(DisplayEntry::default(), Box::new(source))],
            InitialDisplay::First,
            refusals,
        )
    }

    pub(crate) fn with_displays(
        mut displays: Vec<(DisplayEntry, Box<dyn FrameSource>)>,
        initial: InitialDisplay,
        refusals: TuningRefusals,
    ) -> Arc<Self> {
        displays.truncate(rusplay_protocol::HostDisplays::MAX_DISPLAYS);

        let (entries, sources): (Vec<_>, Sources) = displays.into_iter().unzip();
        let displays = DisplaySet::new(entries, initial);
        let count = sources.len();
        let lead = sources.first();

        let mut signalled = count > 1;

        if signalled {
            for source in &sources {
                signalled &= source.signal_frames(displays.signal());
            }
        }

        let covers = sources
            .iter()
            .map(|source| source.desktop_cover())
            .collect();
        let cursors: Vec<_> = sources.iter().map(|source| source.cursor_feed()).collect();
        let cursor_signal = (cursors.iter().flatten().count() > 1).then(|| {
            let signal = Signal::default();

            for subscriber in cursors.iter().flatten() {
                subscriber.notify(signal.clone());
            }
            signal
        });

        Arc::new(Self {
            refusals,
            covers,
            cursors,
            cursor_signal,
            fallback: lead.and_then(|source| source.shm_fallback()),
            offer: lead.and_then(|source| source.output_offer()),
            refresh: lead.and_then(|source| source.source_refresh()),
            traits: Mutex::new(None),
            signalled,
            displays,
            sources: Mutex::new(sources),
            retained: Mutex::new(None),
            latest: Mutex::new(vec![None; count]),
            layout: Mutex::new(None),
            cursor_state: Mutex::new(vec![None; count]),
            capture_size: AtomicU64::new(0),
        })
    }

    pub(crate) fn sources(&self) -> MutexGuard<'_, Sources> {
        self.sources.lock()
    }

    pub(crate) fn displays(&self) -> &DisplaySet {
        &self.displays
    }

    pub(crate) fn signalled(&self) -> bool {
        self.signalled
    }

    pub(crate) fn thread_priority_failures(&self) -> u64 {
        self.refusals.count()
    }

    pub(crate) fn retain(&self, picture: Picture) {
        *self.retained.lock() = Some(picture);
    }

    pub(crate) fn observe(&self, picture: &Picture) {
        self.set_capture_size(picture.resolution());

        if let Some(traits) = SourceTraits::of(picture) {
            *self.traits.lock() = Some(traits);
        }

        let layout = match picture {
            Picture::Single(_) => None,
            Picture::Composite(composite) => Some(Layout {
                canvas: composite.canvas,
                origins: composite
                    .frames
                    .iter()
                    .map(|placed| placed.origin)
                    .collect(),
            }),
        };

        *self.layout.lock() = layout;
    }

    pub(crate) fn layout(&self) -> Option<Layout> {
        self.layout.lock().clone()
    }

    pub(crate) fn source_traits(&self) -> Option<SourceTraits> {
        *self.traits.lock()
    }

    pub(crate) fn source_refresh(&self) -> Option<FrameRate> {
        self.refresh.as_ref().and_then(SourceRefresh::get)
    }

    pub(crate) fn set_capture_size(&self, size: Resolution) {
        let packed = u64::from(size.width) << u32::BITS | u64::from(size.height);

        self.capture_size.store(packed, Ordering::Relaxed);
    }

    pub(crate) fn capture_size(&self) -> Option<Resolution> {
        let packed = self.capture_size.load(Ordering::Relaxed).to_be_bytes();
        let (width, height) = packed.split_at(4);

        let size = Resolution::new(
            u32::from_be_bytes(width.try_into().ok()?),
            u32::from_be_bytes(height.try_into().ok()?),
        );

        (size.pixel_count() > 0).then_some(size)
    }

    pub(crate) fn take_retained(&self) -> Option<Picture> {
        self.retained.lock().take()
    }

    pub(crate) fn take_latest(&self) -> LatestFrames {
        std::mem::take(&mut *self.latest.lock())
    }

    pub(crate) fn keep_latest(&self, latest: LatestFrames) {
        *self.latest.lock() = latest;
    }

    pub(crate) fn shm_fallback(&self) -> Option<ShmFallback> {
        self.fallback.clone()
    }

    pub(crate) fn output_offer(&self) -> Option<OutputOffer> {
        self.offer.clone()
    }

    pub(crate) fn cursor_subscribers(&self) -> &[Option<Subscriber<CursorUpdate>>] {
        &self.cursors
    }

    pub(crate) fn cursor_signal(&self) -> Option<&Signal> {
        self.cursor_signal.as_ref()
    }

    pub(crate) fn cover(&self, display: usize) -> Option<Cover> {
        self.covers.get(display)?.as_ref()?.get()
    }

    pub(crate) fn has_cursor(&self) -> bool {
        self.cursors.iter().any(Option::is_some)
    }

    pub(crate) fn take_cursor_state(&self) -> Vec<Option<CursorUpdate>> {
        std::mem::take(&mut *self.cursor_state.lock())
    }

    pub(crate) fn keep_cursor_state(&self, state: Vec<Option<CursorUpdate>>) {
        *self.cursor_state.lock() = state;
    }
}

impl fmt::Debug for CaptureFeed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CaptureFeed")
            .field("displays", &self.displays)
            .field("retained", &self.retained.lock().is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(all(feature = "pipewire", target_os = "linux"))]
mod portal {
    use std::{sync::Arc, time::Duration};

    use parking_lot::Mutex;
    use rusplay_capture::{
        CaptureError, CaptureSource, CursorUpdate, DrmFourcc, FormatModifiers, Frame, GAME_FORMATS,
        GameCapture, GameOptions, GameSocketAddress, OutputOffer, PipeWireCapture, PortalSession,
        PortalStream, RestoreTokenStore, ShmFallback, Signal, SourceRefresh, StreamOptions,
        Subscriber,
    };
    use rusplay_config::{Config, GameCaptureConfig};
    use rusplay_priority::{ThreadRole, ThreadTuning};
    use rusplay_scale::{DmaBufFormat, DmaBufImporter};

    use crate::{
        CaptureFeed, FrameSource, Gpu, HostError,
        displays::DisplayEntry,
        game::{DisplayPlace, GameRouter, GameRules, GameSwitch},
        tuning::TuningRefusals,
        upload::upload_format_for,
    };

    const CAPTURE_LOOP_ROLE: ThreadRole = ThreadRole::Frame;

    impl FrameSource for PipeWireCapture {
        fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
            self.next_frame_timeout(timeout)
        }

        fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
            CaptureSource::cursor_feed(self)
        }

        fn shm_fallback(&self) -> Option<ShmFallback> {
            Some(PipeWireCapture::shm_fallback(self))
        }

        fn output_offer(&self) -> Option<OutputOffer> {
            Some(PipeWireCapture::output_offer(self))
        }

        fn source_refresh(&self) -> Option<SourceRefresh> {
            Some(PipeWireCapture::source_refresh(self))
        }

        fn signal_frames(&self, signal: &Signal) -> bool {
            PipeWireCapture::signal_frames(self, signal.clone());
            true
        }
    }

    pub fn open_portal_capture(config: &Config, gpu: &Gpu) -> Result<Arc<CaptureFeed>, HostError> {
        feed_from_session(open_capture_session(config)?, config, gpu)
    }

    pub(crate) fn open_capture_session(config: &Config) -> Result<PortalSession, HostError> {
        let capture = &config.capture;
        let session = if capture.persist_session {
            let store = RestoreTokenStore::from_config(capture)?;
            pollster::block_on(PortalSession::open_persistent(capture, &store))?
        } else {
            pollster::block_on(PortalSession::open(capture))?
        };

        Ok(session)
    }

    pub(crate) fn feed_from_session(
        session: PortalSession,
        config: &Config,
        gpu: &Gpu,
    ) -> Result<Arc<CaptureFeed>, HostError> {
        let importer = DmaBufImporter::new(&gpu.device).ok();
        let options = capture_options(config, |fourcc| {
            importable_modifiers(importer.as_ref(), fourcc)
        });

        let tuning = ThreadTuning::from_config(&config.network);
        let refusals = TuningRefusals::default();
        let tally = refusals.clone();

        let captures = PipeWireCapture::from_portal_streams(session, &options, move || {
            tally.tune(tuning, CAPTURE_LOOP_ROLE);
        })?;
        let games = open_game_capture(config, |fourcc| {
            importable_modifiers(importer.as_ref(), fourcc)
        })?
        .map(|game| {
            let places = captures
                .iter()
                .map(|(stream, _)| DisplayPlace::at(stream.position))
                .collect();

            route_games(game, places, &config.capture.game)
        });

        let displays = captures
            .into_iter()
            .enumerate()
            .map(|(display, (stream, capture))| {
                let desktop = Box::new(capture) as Box<dyn FrameSource>;
                let source = match &games {
                    Some(games) => Box::new(GameSwitch::new(desktop, Arc::clone(games), display)),
                    None => desktop,
                };

                (display_entry(stream), source)
            })
            .collect();

        Ok(CaptureFeed::with_displays(
            displays,
            config.capture.initial_display,
            refusals,
        ))
    }

    fn route_games(
        game: GameCapture,
        places: Vec<DisplayPlace>,
        config: &GameCaptureConfig,
    ) -> Arc<Mutex<GameRouter>> {
        GameRouter::new(
            Box::new(game),
            places,
            GameRules {
                idle: Duration::from_millis(u64::from(config.idle_ms)),
                fullscreen_only: config.fullscreen_only,
            },
        )
    }

    fn open_game_capture(
        config: &Config,
        importable: impl Fn(DrmFourcc) -> Vec<u64>,
    ) -> Result<Option<GameCapture>, HostError> {
        let game = &config.capture.game;

        if !game.enabled {
            return Ok(None);
        }

        let socket = game
            .socket
            .as_deref()
            .map_or_else(GameOptions::default_socket, |socket| {
                GameSocketAddress::from_setting(socket.as_os_str())
            });

        Ok(Some(GameCapture::listen(GameOptions {
            socket,
            hdr: config.video.color.hdr,
            fence_timeout: Duration::from_millis(u64::from(config.capture.dmabuf_fence_timeout_ms)),
            formats: game_formats(importable),
            pass_through: game.pass_through,
        })?))
    }

    pub(crate) fn game_formats(importable: impl Fn(DrmFourcc) -> Vec<u64>) -> Vec<FormatModifiers> {
        GAME_FORMATS
            .into_iter()
            .filter(|fourcc| upload_format_for(*fourcc).is_ok())
            .map(|fourcc| FormatModifiers::new(fourcc, importable(fourcc)))
            .filter(|entry| !entry.modifiers.is_empty())
            .collect()
    }

    fn display_entry(stream: PortalStream) -> DisplayEntry {
        DisplayEntry {
            size: stream.size,
            position: stream.position,
            mapping_id: stream.mapping_id,
        }
    }

    fn importable_modifiers(importer: Option<&DmaBufImporter>, fourcc: DrmFourcc) -> Vec<u64> {
        importer
            .zip(DmaBufFormat::from_fourcc(fourcc.0))
            .map_or_default(|(importer, format)| importer.modifiers(format))
    }

    pub(crate) fn capture_options(
        config: &Config,
        importable: impl Fn(DrmFourcc) -> Vec<u64>,
    ) -> StreamOptions {
        let mut options = StreamOptions::new(&config.capture, &config.video);

        options
            .formats
            .retain(|fourcc| upload_format_for(*fourcc).is_ok());
        options.modifiers = options
            .formats
            .iter()
            .map(|fourcc| FormatModifiers::new(*fourcc, importable(*fourcc)))
            .collect();

        if options
            .modifiers
            .iter()
            .all(|entry| entry.modifiers.is_empty())
        {
            options.prefer_dmabuf = false;
        }

        options
    }

    #[cfg(test)]
    mod tests {
        use rusplay_capture::{DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, modifiers_for};
        use rusplay_core::{BitDepth, ChromaSubsampling, PixelFormat};

        use super::*;

        const AMD_TILED: u64 = 0x0200_0000_0000_0001;
        const XR24: DrmFourcc = DrmFourcc::from_code(*b"XR24");

        fn ten_bit() -> Config {
            let mut config = Config::default();

            config.video.pixel_format = rusplay_config::PixelFormatChoice::pinned(PixelFormat {
                chroma: ChromaSubsampling::Yuv444,
                depth: BitDepth::Ten,
            });
            config
        }

        #[test]
        fn capture_offers_the_modifiers_the_gpu_imports_for_uploadable_formats() {
            let config = ten_bit();

            let options = capture_options(&config, |fourcc| {
                if fourcc == XR24 {
                    vec![AMD_TILED, DRM_FORMAT_MOD_LINEAR]
                } else {
                    vec![DRM_FORMAT_MOD_LINEAR]
                }
            });

            assert!(options.prefer_dmabuf);
            assert_eq!(options.formats[0], DrmFourcc::from_code(*b"XR30"));
            assert!(
                options
                    .formats
                    .iter()
                    .all(|fourcc| upload_format_for(*fourcc).is_ok())
            );
            assert_eq!(
                modifiers_for(&options.modifiers, XR24),
                [AMD_TILED, DRM_FORMAT_MOD_LINEAR]
            );
            assert_eq!(options.modifiers.len(), options.formats.len());
        }

        #[test]
        fn capture_without_importable_modifiers_asks_for_shared_memory() {
            let options = capture_options(&Config::default(), |_| Vec::new());

            assert!(!options.prefer_dmabuf);
        }

        #[test]
        fn capture_honours_prefer_dmabuf_off() {
            let mut config = Config::default();

            config.capture.prefer_dmabuf = false;

            let options = capture_options(&config, |_| vec![DRM_FORMAT_MOD_LINEAR]);

            assert!(!options.prefer_dmabuf);
        }

        #[test]
        fn the_gpu_never_offers_the_implicit_modifier() {
            let Some(gpu) = crate::hardware::require(Gpu::open().ok(), "a wgpu device") else {
                return;
            };
            let Some(importer) =
                crate::hardware::require(DmaBufImporter::new(&gpu.device).ok(), "dma-buf import")
            else {
                return;
            };

            let options = capture_options(&Config::default(), |fourcc| {
                importable_modifiers(Some(&importer), fourcc)
            });

            assert!(options.prefer_dmabuf);
            assert!(modifiers_for(&options.modifiers, XR24).contains(&DRM_FORMAT_MOD_LINEAR));

            for entry in &options.modifiers {
                assert!(!entry.modifiers.contains(&DRM_FORMAT_MOD_INVALID));
            }
        }
    }
}

#[cfg(all(feature = "pipewire", target_os = "linux"))]
pub use self::portal::open_portal_capture;
#[cfg(all(feature = "pipewire", feature = "input", target_os = "linux"))]
pub(crate) use self::portal::{feed_from_session, open_capture_session};

#[cfg(all(not(feature = "pipewire"), target_os = "linux"))]
pub fn open_portal_capture(
    _config: &rusplay_config::Config,
    _gpu: &crate::Gpu,
) -> Result<Arc<CaptureFeed>, crate::HostError> {
    Err(crate::HostError::CaptureNotCompiled)
}

#[cfg(test)]
mod tests {
    use rusplay_capture::{DrmFourcc, FrameBuffer};
    use rusplay_core::{ColorPrimaries, Timestamp, TransferFunction};

    use super::*;
    use crate::picture::Composite;

    const SIZE: Resolution = Resolution::new(16, 8);

    fn frame(fourcc: [u8; 4], primaries: ColorPrimaries, transfer: TransferFunction) -> Arc<Frame> {
        Arc::new(Frame {
            resolution: SIZE,
            format: DrmFourcc::from_code(fourcc),
            color: ColorSpace {
                primaries,
                transfer,
                ..ColorSpace::default()
            },
            timestamp: Timestamp::ZERO,
            buffer: FrameBuffer::Shm {
                data: Vec::new().into(),
                stride: 0,
            },
        })
    }

    fn composite(frames: Vec<Arc<Frame>>) -> Picture {
        let origins = vec![(0, 0); frames.len()];

        Picture::Composite(Composite::new(
            frames,
            &Layout {
                canvas: SIZE,
                origins,
            },
        ))
    }

    #[test]
    fn a_composite_is_as_deep_and_as_wide_as_its_widest_display() {
        let srgb = || frame(*b"XR24", ColorPrimaries::Bt709, TransferFunction::Srgb);
        let deep = frame(*b"XR30", ColorPrimaries::Bt709, TransferFunction::Srgb);
        let hdr = frame(*b"XR24", ColorPrimaries::Bt2020, TransferFunction::Pq);

        let single = SourceTraits::of(&Picture::Single(hdr.clone())).unwrap();
        let plain = SourceTraits::of(&composite(vec![srgb(), srgb()])).unwrap();
        let deepened = SourceTraits::of(&composite(vec![srgb(), deep])).unwrap();
        let mixed = SourceTraits::of(&composite(vec![srgb(), hdr.clone()])).unwrap();

        assert_eq!(plain.depth, BitDepth::Eight);
        assert_eq!(deepened.depth, BitDepth::Ten);
        assert_eq!(mixed, single);
        assert_eq!(mixed.depth, BitDepth::Ten);
        assert_eq!(mixed.color, hdr.color);
        assert_eq!(SourceTraits::of(&composite(Vec::new())), None);
    }
}
