mod router;

use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_capture::{
    CaptureError, CursorUpdate, Frame, OutputOffer, ShmFallback, Signal, SourceRefresh, Subscriber,
};
use rusplay_core::Resolution;

pub(crate) use crate::game::router::{DisplayPlace, GameRouter};
use crate::{Cover, DesktopCover, FrameSource};

const POLL_SLICE: Duration = Duration::from_millis(2);

#[derive(Clone, Copy, Debug)]
pub(crate) struct GameRules {
    pub(crate) idle: Duration,
    pub(crate) fullscreen_only: bool,
}

pub(crate) struct GameSwitch {
    desktop: Box<dyn FrameSource>,
    games: Arc<Mutex<GameRouter>>,
    display: usize,
    rules: GameRules,
    signal: Option<Signal>,
    last_game: Option<Instant>,
    held_desktop: Option<Frame>,
    desktop_size: Option<Resolution>,
    cover: DesktopCover,
}

impl GameSwitch {
    pub(crate) fn new(
        desktop: Box<dyn FrameSource>,
        games: Arc<Mutex<GameRouter>>,
        display: usize,
    ) -> Self {
        let signal = Signal::default();
        let signalled = desktop.signal_frames(&signal) && games.lock().signal(&signal);
        let rules = games.lock().rules();

        Self {
            desktop,
            games,
            display,
            rules,
            signal: signalled.then_some(signal),
            last_game: None,
            held_desktop: None,
            desktop_size: None,
            cover: DesktopCover::default(),
        }
    }

    fn game_ends(&self) -> Option<Instant> {
        self.last_game
            .map(|at| at + self.rules.idle)
            .filter(|end| *end > Instant::now())
    }

    fn fills_display(&self, frame: &Frame) -> bool {
        !self.rules.fullscreen_only
            || self
                .desktop_size
                .is_none_or(|size| size == frame.resolution)
    }

    fn cover_desktop(&self, frame: Resolution) {
        self.cover
            .set(self.desktop_size.map(|desktop| Cover { desktop, frame }));
    }

    fn uncover(&self, frame: Option<Frame>) -> Option<Frame> {
        if frame.is_some() {
            self.cover.set(None);
        }

        frame
    }

    fn next_game_frame(&self) -> Result<Option<Frame>, CaptureError> {
        let mut games = self.games.lock();

        if let Some(size) = self.desktop_size {
            games.observe_desktop(self.display, size);
        }

        games.take(self.display)
    }

    fn take_ready(&mut self) -> Result<Option<Frame>, CaptureError> {
        let desktop = self.desktop.next_frame(Duration::ZERO)?;

        if let Some(frame) = &desktop {
            self.desktop_size = Some(frame.resolution);
        }

        if let Some(frame) = self.next_game_frame()?
            && self.fills_display(&frame)
        {
            if let Some(desktop) = desktop {
                self.held_desktop = Some(desktop);
            }

            self.last_game = Some(Instant::now());
            self.cover_desktop(frame.resolution);
            return Ok(Some(frame));
        }

        let gaming = self.game_ends().is_some();

        match desktop {
            Some(frame) if gaming => {
                self.held_desktop = Some(frame);
                Ok(None)
            }

            Some(frame) => {
                self.held_desktop = None;
                Ok(self.uncover(Some(frame)))
            }

            None if gaming => Ok(None),

            None => {
                let held = self.held_desktop.take();

                Ok(self.uncover(held))
            }
        }
    }

    fn wait(&self, until: Instant) {
        let now = Instant::now();
        let until = self.game_ends().map_or(until, |end| end.min(until));

        let slice = until.saturating_duration_since(now);

        match &self.signal {
            Some(signal) => {
                signal.wait(slice);
            }

            None => thread::sleep(slice.min(POLL_SLICE)),
        }
    }
}

impl FrameSource for GameSwitch {
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        let deadline = Instant::now() + timeout;

        loop {
            if let Some(frame) = self.take_ready()? {
                return Ok(Some(frame));
            }

            if Instant::now() >= deadline {
                return Ok(None);
            }

            self.wait(deadline);
        }
    }

    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        self.desktop.cursor_feed()
    }

    fn shm_fallback(&self) -> Option<ShmFallback> {
        self.desktop.shm_fallback()
    }

    fn output_offer(&self) -> Option<OutputOffer> {
        self.desktop.output_offer()
    }

    fn source_refresh(&self) -> Option<SourceRefresh> {
        self.desktop.source_refresh()
    }

    fn desktop_cover(&self) -> Option<DesktopCover> {
        Some(self.cover.clone())
    }

    fn signal_frames(&self, signal: &Signal) -> bool {
        self.desktop.signal_frames(signal) && self.games.lock().signal(signal)
    }
}

#[cfg(test)]
mod tests {
    use rusplay_capture::{DrmFourcc, FrameBuffer, GameFrame, Publisher, Received, latest};
    use rusplay_core::{ColorSpace, Resolution, Timestamp};

    use super::*;
    use crate::game::router::GameFrames;

    const IDLE: Duration = Duration::from_millis(80);
    const DESKTOP: Resolution = Resolution::new(32, 16);
    const GAME: Resolution = Resolution::new(16, 8);
    const LEFT: (i32, i32) = (0, 0);
    const RIGHT: (i32, i32) = (32, 0);

    struct Handoff {
        frames: Subscriber<Frame>,
    }

    impl FrameSource for Handoff {
        fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
            match self.frames.recv_timeout(timeout) {
                Received::Value(frame) => Ok(Some(frame)),
                Received::Empty => Ok(None),
                Received::Closed => Err(CaptureError::StreamEnded),
            }
        }

        fn signal_frames(&self, signal: &Signal) -> bool {
            self.frames.notify(signal.clone());
            true
        }
    }

    struct Games {
        frames: Subscriber<GameFrame>,
    }

    impl GameFrames for Games {
        fn next_game_frame(&mut self) -> Result<Option<GameFrame>, CaptureError> {
            match self.frames.recv_timeout(Duration::ZERO) {
                Received::Value(frame) => Ok(Some(frame)),
                Received::Empty => Ok(None),
                Received::Closed => Err(CaptureError::StreamEnded),
            }
        }

        fn signal_games(&self, signal: &Signal) -> bool {
            self.frames.notify(signal.clone());
            true
        }
    }

    struct GamePublisher(Publisher<GameFrame>);

    impl GamePublisher {
        fn replace(&self, frame: Frame) {
            self.replace_on(None, frame);
        }

        fn replace_on(&self, output: Option<(i32, i32)>, frame: Frame) {
            self.0.replace(GameFrame { frame, output });
        }
    }

    fn frame(resolution: Resolution, stamp: u64) -> Frame {
        Frame {
            resolution,
            format: DrmFourcc::from_code(*b"XR24"),
            timestamp: Timestamp::from_micros(stamp),
            color: ColorSpace::default(),
            buffer: FrameBuffer::Shm {
                data: vec![0; (resolution.width * resolution.height * 4) as usize].into(),
                stride: resolution.width * 4,
            },
        }
    }

    fn switch() -> (Publisher<Frame>, GamePublisher, GameSwitch) {
        switch_with(false)
    }

    fn switch_with(fullscreen_only: bool) -> (Publisher<Frame>, GamePublisher, GameSwitch) {
        let (mut desktops, game, mut switches) =
            switches_at(&[DisplayPlace::default()], fullscreen_only);

        (desktops.remove(0), game, switches.remove(0))
    }

    fn switches_at(
        places: &[DisplayPlace],
        fullscreen_only: bool,
    ) -> (Vec<Publisher<Frame>>, GamePublisher, Vec<GameSwitch>) {
        let (game, frames) = latest();
        let router = GameRouter::new(
            Box::new(Games { frames }),
            places.to_vec(),
            GameRules {
                idle: IDLE,
                fullscreen_only,
            },
        );

        let (desktops, switches) = (0..places.len())
            .map(|display| {
                let (desktop, frames) = latest();
                let source = Box::new(Handoff { frames });

                (
                    desktop,
                    GameSwitch::new(source, Arc::clone(&router), display),
                )
            })
            .unzip();

        (desktops, GamePublisher(game), switches)
    }

    fn twin_displays() -> [DisplayPlace; 2] {
        [LEFT, RIGHT].map(|position| DisplayPlace::at(Some(position)))
    }

    fn stamp(source: &mut GameSwitch, timeout: Duration) -> Option<(Resolution, u64)> {
        source
            .next_frame(timeout)
            .unwrap()
            .map(|frame| (frame.resolution, frame.timestamp.as_micros()))
    }

    #[test]
    fn desktop_frames_pass_until_a_game_presents() {
        let (desktop, game, mut switch) = switch();

        desktop.replace(frame(DESKTOP, 1));

        let first = stamp(&mut switch, Duration::ZERO);

        game.replace(frame(GAME, 2));
        desktop.replace(frame(DESKTOP, 3));

        let gamed = stamp(&mut switch, Duration::ZERO);
        let hidden = stamp(&mut switch, Duration::from_millis(10));

        assert_eq!(first, Some((DESKTOP, 1)));
        assert_eq!(gamed, Some((GAME, 2)));
        assert_eq!(hidden, None);
    }

    #[test]
    fn the_newest_desktop_frame_returns_once_the_game_goes_idle() {
        let (desktop, game, mut switch) = switch();

        game.replace(frame(GAME, 1));

        let gamed = stamp(&mut switch, Duration::ZERO);

        desktop.replace(frame(DESKTOP, 2));
        desktop.replace(frame(DESKTOP, 3));

        let held = stamp(&mut switch, Duration::from_millis(10));
        let started = Instant::now();
        let back = stamp(&mut switch, IDLE * 4);
        let waited = started.elapsed();

        assert_eq!(gamed, Some((GAME, 1)));
        assert_eq!(held, None);
        assert_eq!(back, Some((DESKTOP, 3)));
        assert!(waited < IDLE * 3, "{waited:?}");
    }

    #[test]
    fn a_game_frame_wakes_a_waiting_switch() {
        let (_desktop, game, mut switch) = switch();

        let producer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            game.replace(frame(GAME, 7));
            game
        });

        let woken = stamp(&mut switch, Duration::from_secs(5));

        drop(producer.join().unwrap());

        assert_eq!(woken, Some((GAME, 7)));
    }

    #[test]
    fn a_windowed_game_leaves_the_desktop_and_a_fullscreen_one_takes_it() {
        let (desktop, game, mut switch) = switch_with(true);

        desktop.replace(frame(DESKTOP, 1));
        game.replace(frame(GAME, 2));

        let windowed = stamp(&mut switch, Duration::ZERO);

        desktop.replace(frame(DESKTOP, 3));

        let desktop_again = stamp(&mut switch, Duration::ZERO);

        game.replace(frame(DESKTOP, 4));

        let fullscreen = stamp(&mut switch, Duration::ZERO);

        assert_eq!(windowed, Some((DESKTOP, 1)));
        assert_eq!(desktop_again, Some((DESKTOP, 3)));
        assert_eq!(fullscreen, Some((DESKTOP, 4)));
    }

    #[test]
    fn a_game_before_any_desktop_frame_is_taken_as_fullscreen() {
        let (_desktop, game, mut switch) = switch_with(true);

        game.replace(frame(GAME, 5));

        assert_eq!(stamp(&mut switch, Duration::ZERO), Some((GAME, 5)));
    }

    #[test]
    fn the_desktop_is_covered_only_while_a_game_frame_is_shown() {
        let (desktop, game, mut switch) = switch();

        let cover = switch.desktop_cover().unwrap();

        desktop.replace(frame(DESKTOP, 1));
        stamp(&mut switch, Duration::ZERO);

        let before = cover.get();

        game.replace(frame(GAME, 2));
        stamp(&mut switch, Duration::ZERO);

        let during = cover.get();

        desktop.replace(frame(DESKTOP, 3));
        stamp(&mut switch, IDLE * 4);

        assert_eq!(before, None);
        assert_eq!(
            during,
            Some(Cover {
                desktop: DESKTOP,
                frame: GAME
            })
        );
        assert_eq!(cover.get(), None);
    }

    #[test]
    fn a_game_replaces_only_the_display_it_is_on() {
        let (desktops, game, mut switches) = switches_at(&twin_displays(), true);

        desktops[0].replace(frame(DESKTOP, 1));
        desktops[1].replace(frame(DESKTOP, 2));
        game.replace_on(Some(RIGHT), frame(DESKTOP, 3));

        let left = stamp(&mut switches[0], Duration::ZERO);
        let right = stamp(&mut switches[1], Duration::ZERO);

        assert_eq!(left, Some((DESKTOP, 1)));
        assert_eq!(right, Some((DESKTOP, 3)));
    }

    #[test]
    fn a_game_that_moves_leaves_the_old_display_to_its_desktop() {
        let (desktops, game, mut switches) = switches_at(&twin_displays(), true);

        desktops[0].replace(frame(DESKTOP, 1));
        game.replace_on(Some(LEFT), frame(DESKTOP, 2));

        let first = stamp(&mut switches[0], Duration::ZERO);

        desktops[0].replace(frame(DESKTOP, 3));
        game.replace_on(Some(RIGHT), frame(DESKTOP, 4));

        let moved = stamp(&mut switches[1], Duration::ZERO);
        let uncovered = stamp(&mut switches[0], IDLE * 4);

        assert_eq!(first, Some((DESKTOP, 2)));
        assert_eq!(moved, Some((DESKTOP, 4)));
        assert_eq!(uncovered, Some((DESKTOP, 3)));
    }

    #[test]
    fn a_game_on_an_uncaptured_output_never_covers_the_desktop() {
        let (desktops, game, mut switches) = switches_at(&twin_displays()[..1], true);

        desktops[0].replace(frame(DESKTOP, 1));
        game.replace_on(Some(RIGHT), frame(DESKTOP, 2));

        assert_eq!(stamp(&mut switches[0], Duration::ZERO), Some((DESKTOP, 1)));
    }

    #[test]
    fn a_frame_kept_for_a_display_nobody_views_is_dropped_once_the_game_is_idle() {
        let (desktops, game, mut switches) = switches_at(&twin_displays(), true);

        desktops[0].replace(frame(DESKTOP, 1));
        game.replace_on(Some(RIGHT), frame(DESKTOP, 2));
        stamp(&mut switches[0], Duration::ZERO);
        thread::sleep(IDLE * 2);
        desktops[1].replace(frame(DESKTOP, 3));

        assert_eq!(stamp(&mut switches[1], Duration::ZERO), Some((DESKTOP, 3)));
    }

    #[test]
    fn a_failing_source_ends_the_switch() {
        let (desktop, _game, mut switch) = switch();

        drop(desktop);

        assert!(matches!(
            switch.next_frame(Duration::ZERO),
            Err(CaptureError::StreamEnded)
        ));
    }
}
