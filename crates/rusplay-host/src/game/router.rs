use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rusplay_capture::{CaptureError, Frame, GameCapture, GameFrame, Signal};
use rusplay_core::Resolution;

use crate::game::GameRules;

pub(crate) trait GameFrames: Send {
    fn next_game_frame(&mut self) -> Result<Option<GameFrame>, CaptureError>;

    fn signal_games(&self, signal: &Signal) -> bool;
}

impl GameFrames for GameCapture {
    fn next_game_frame(&mut self) -> Result<Option<GameFrame>, CaptureError> {
        self.next_frame_timeout(Duration::ZERO)
    }

    fn signal_games(&self, signal: &Signal) -> bool {
        GameCapture::signal_frames(self, signal.clone());
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DisplayPlace {
    pub(crate) position: Option<(i32, i32)>,
    pub(crate) size: Option<Resolution>,
}

impl DisplayPlace {
    pub(crate) const fn at(position: Option<(i32, i32)>) -> Self {
        Self {
            position,
            size: None,
        }
    }
}

pub(crate) fn display_of(
    frame: Resolution,
    output: Option<(i32, i32)>,
    displays: &[DisplayPlace],
    fullscreen_only: bool,
) -> Option<usize> {
    let placed = displays.iter().all(|display| display.position.is_some());

    match output.filter(|_| placed) {
        Some(output) => display_at(output, frame, displays),
        None => display_sized(frame, displays, fullscreen_only),
    }
}

fn display_at(output: (i32, i32), frame: Resolution, displays: &[DisplayPlace]) -> Option<usize> {
    let there = |display: &DisplayPlace| display.position == Some(output);

    displays
        .iter()
        .position(|display| there(display) && display.size == Some(frame))
        .or_else(|| displays.iter().position(there))
}

fn display_sized(
    frame: Resolution,
    displays: &[DisplayPlace],
    fullscreen_only: bool,
) -> Option<usize> {
    let could_fit = |display: &DisplayPlace| display.size.is_none_or(|size| size == frame);
    let mut fitting = (0..displays.len()).filter(|index| could_fit(&displays[*index]));

    match (fitting.next(), fitting.next()) {
        (Some(0), _) => Some(0),
        (Some(only), None) if displays[only].size.is_some() => Some(only),
        _ if fullscreen_only => None,
        _ => Some(0),
    }
}

struct Routed {
    display: usize,
    frame: Frame,
    at: Instant,
}

pub(crate) struct GameRouter {
    games: Box<dyn GameFrames>,
    displays: Vec<DisplayPlace>,
    rules: GameRules,
    waiting: Option<Routed>,
}

impl GameRouter {
    pub(crate) fn new(
        games: Box<dyn GameFrames>,
        displays: Vec<DisplayPlace>,
        rules: GameRules,
    ) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            games,
            displays,
            rules,
            waiting: None,
        }))
    }

    pub(crate) const fn rules(&self) -> GameRules {
        self.rules
    }

    pub(crate) fn signal(&self, signal: &Signal) -> bool {
        self.games.signal_games(signal)
    }

    pub(crate) fn observe_desktop(&mut self, display: usize, size: Resolution) {
        if let Some(place) = self.displays.get_mut(display) {
            place.size = Some(size);
        }
    }

    pub(crate) fn take(&mut self, display: usize) -> Result<Option<Frame>, CaptureError> {
        if let Some(GameFrame { frame, output }) = self.games.next_game_frame()? {
            self.waiting = display_of(
                frame.resolution,
                output,
                &self.displays,
                self.rules.fullscreen_only,
            )
            .map(|display| Routed {
                display,
                frame,
                at: Instant::now(),
            });
        }

        let idle = self.rules.idle;

        Ok(self
            .waiting
            .take_if(|routed| routed.display == display || routed.at.elapsed() >= idle)
            .filter(|routed| routed.display == display && routed.at.elapsed() < idle)
            .map(|routed| routed.frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UHD: Resolution = Resolution::new(3840, 2160);
    const QHD: Resolution = Resolution::new(2560, 1440);
    const LEFT: (i32, i32) = (0, 0);
    const RIGHT: (i32, i32) = (2560, 180);

    fn place(position: (i32, i32), size: impl Into<Option<Resolution>>) -> DisplayPlace {
        DisplayPlace {
            position: Some(position),
            size: size.into(),
        }
    }

    #[test]
    fn a_known_output_picks_its_display_whatever_the_sizes() {
        let twins = [place(LEFT, QHD), place(RIGHT, QHD)];
        let unseen = [place(LEFT, QHD), place(RIGHT, None)];

        assert_eq!(display_of(QHD, Some(RIGHT), &twins, true), Some(1));
        assert_eq!(display_of(QHD, Some(LEFT), &twins, true), Some(0));
        assert_eq!(display_of(QHD, Some(RIGHT), &unseen, true), Some(1));
        assert_eq!(display_of(UHD, Some(RIGHT), &twins, true), Some(1));
    }

    #[test]
    fn a_game_on_an_output_that_is_not_captured_replaces_nothing() {
        let lone = [place(LEFT, QHD)];

        assert_eq!(display_of(QHD, Some(RIGHT), &lone, true), None);
        assert_eq!(display_of(QHD, Some(RIGHT), &lone, false), None);
    }

    #[test]
    fn mirrored_displays_share_a_position_and_the_size_decides() {
        let mirrored = [place(LEFT, UHD), place(LEFT, QHD)];

        assert_eq!(display_of(QHD, Some(LEFT), &mirrored, true), Some(1));
        assert_eq!(display_of(UHD, Some(LEFT), &mirrored, true), Some(0));
    }

    #[test]
    fn an_output_means_nothing_beside_a_display_without_a_position() {
        let unplaced = [
            DisplayPlace {
                position: None,
                size: Some(QHD),
            },
            place(RIGHT, QHD),
        ];

        assert_eq!(display_of(QHD, Some(RIGHT), &unplaced, true), Some(0));
    }

    #[test]
    fn without_an_output_the_only_display_of_the_games_size_is_taken() {
        let displays = [place(LEFT, UHD), place(RIGHT, QHD)];

        assert_eq!(display_of(QHD, None, &displays, true), Some(1));
        assert_eq!(display_of(UHD, None, &displays, true), Some(0));
    }

    #[test]
    fn without_an_output_the_lead_display_wins_a_tie() {
        let twins = [place(LEFT, QHD), place(RIGHT, QHD)];
        let unseen_lead = [place(LEFT, None), place(RIGHT, QHD)];

        assert_eq!(display_of(QHD, None, &twins, true), Some(0));
        assert_eq!(display_of(QHD, None, &unseen_lead, true), Some(0));
    }

    #[test]
    fn an_ambiguous_size_away_from_the_lead_leaves_the_desktop() {
        let twins = [place(LEFT, UHD), place(RIGHT, QHD), place((5120, 0), QHD)];
        let unseen = [place(LEFT, UHD), place(RIGHT, None)];

        assert_eq!(display_of(QHD, None, &twins, true), None);
        assert_eq!(display_of(QHD, None, &unseen, true), None);
    }

    #[test]
    fn a_game_of_no_displays_size_needs_fullscreen_only_off() {
        let displays = [place(LEFT, UHD), place(RIGHT, QHD)];
        let game = Resolution::new(1280, 720);

        assert_eq!(display_of(game, None, &displays, true), None);
        assert_eq!(display_of(game, None, &displays, false), Some(0));
    }
}
