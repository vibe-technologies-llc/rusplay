use std::sync::Arc;

use parking_lot::Mutex;
use rusplay_core::Resolution;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cover {
    pub desktop: Resolution,
    pub frame: Resolution,
}

#[derive(Clone, Debug, Default)]
pub struct DesktopCover(Arc<Mutex<Option<Cover>>>);

impl DesktopCover {
    pub fn get(&self) -> Option<Cover> {
        *self.0.lock()
    }

    pub fn set(&self, cover: Option<Cover>) {
        *self.0.lock() = cover;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorSpace {
    pub offset: (i32, i32),
    pub size: Resolution,
}

impl CursorSpace {
    #[cfg(test)]
    pub(crate) fn of_picture(size: Resolution) -> Self {
        Self::on_canvas((0, 0), size, None)
    }

    pub(crate) fn on_canvas(origin: (u32, u32), canvas: Resolution, cover: Option<Cover>) -> Self {
        let Some(fit) = cover.and_then(Fit::of) else {
            return Self {
                offset: (saturated(origin.0), saturated(origin.1)),
                size: canvas,
            };
        };

        Self {
            offset: (
                rounded(f64::from(origin.0) * fit.scale - fit.bars.0),
                rounded(f64::from(origin.1) * fit.scale - fit.bars.1),
            ),
            size: Resolution::new(
                scaled_length(canvas.width, fit.scale),
                scaled_length(canvas.height, fit.scale),
            ),
        }
    }
}

struct Fit {
    scale: f64,
    bars: (f64, f64),
}

impl Fit {
    fn of(cover: Cover) -> Option<Self> {
        let Cover { desktop, frame } = cover;

        if desktop == frame || desktop.pixel_count() == 0 || frame.pixel_count() == 0 {
            return None;
        }

        let (width, height) = (f64::from(desktop.width), f64::from(desktop.height));
        let (frame_width, frame_height) = (f64::from(frame.width), f64::from(frame.height));

        let scale = (width / frame_width).min(height / frame_height);

        Some(Self {
            scale,
            bars: (
                (width - frame_width * scale) / 2.0,
                (height - frame_height * scale) / 2.0,
            ),
        })
    }
}

fn saturated(length: u32) -> i32 {
    i32::try_from(length).unwrap_or(i32::MAX)
}

#[allow(clippy::cast_possible_truncation)]
fn rounded(length: f64) -> i32 {
    length.round() as i32
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scaled_length(length: u32, scale: f64) -> u32 {
    ((f64::from(length) * scale).round() as u32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UHD: Resolution = Resolution::new(3840, 2160);
    const QHD: Resolution = Resolution::new(2560, 1440);

    fn covered(desktop: Resolution, frame: Resolution) -> CursorSpace {
        CursorSpace::on_canvas((0, 0), frame, Some(Cover { desktop, frame }))
    }

    fn on_stream(space: CursorSpace, cursor: (i32, i32), stream: Resolution) -> (i64, i64) {
        let along = |position: i32, offset: i32, stream: u32, space: u32| {
            i64::from(position + offset) * i64::from(stream) / i64::from(space)
        };

        (
            along(cursor.0, space.offset.0, stream.width, space.size.width),
            along(cursor.1, space.offset.1, stream.height, space.size.height),
        )
    }

    #[test]
    fn a_game_of_the_desktops_size_leaves_the_cursor_alone() {
        let same = covered(UHD, UHD);
        let desktop = CursorSpace::of_picture(UHD);

        assert_eq!(same, desktop);
        assert_eq!(desktop.offset, (0, 0));
        assert_eq!(desktop.size, UHD);
    }

    #[test]
    fn a_smaller_game_of_the_same_shape_keeps_the_desktops_space() {
        let space = covered(UHD, QHD);

        assert_eq!(space.offset, (0, 0));
        assert_eq!(space.size, UHD);
        assert_eq!(on_stream(space, (1920, 1080), QHD), (1280, 720));
    }

    #[test]
    fn a_game_larger_than_the_desktop_keeps_the_desktops_space() {
        let space = covered(QHD, UHD);

        assert_eq!(space.size, QHD);
        assert_eq!(on_stream(space, (1280, 720), UHD), (1920, 1080));
    }

    #[test]
    fn a_narrower_game_is_centred_between_bars() {
        let game = Resolution::new(1600, 1200);

        let space = covered(UHD, game);

        assert_eq!(space.size, Resolution::new(2880, 2160));
        assert_eq!(space.offset, (-480, 0));
        assert_eq!(on_stream(space, (480, 0), game), (0, 0));
        assert_eq!(on_stream(space, (1920, 1080), game), (800, 600));
        assert_eq!(on_stream(space, (3360, 2160), game), (1600, 1200));
    }

    #[test]
    fn a_wider_game_is_centred_between_bars() {
        let game = Resolution::new(2560, 1080);

        let space = covered(UHD, game);

        assert_eq!(space.size, Resolution::new(3840, 1620));
        assert_eq!(space.offset, (0, -270));
        assert_eq!(on_stream(space, (0, 270), game), (0, 0));
    }

    #[test]
    fn a_covered_display_on_a_canvas_keeps_its_origin() {
        let canvas = Resolution::new(3840, 1440);
        let origin = (1280, 0);
        let cover = Cover {
            desktop: UHD,
            frame: QHD,
        };

        let space = CursorSpace::on_canvas(origin, canvas, Some(cover));

        assert_eq!(space.offset, (1920, 0));
        assert_eq!(space.size, Resolution::new(5760, 2160));
        assert_eq!(on_stream(space, (0, 0), canvas), (1280, 0));
        assert_eq!(on_stream(space, (3840, 2160), canvas), (3840, 1440));
    }

    #[test]
    fn an_empty_desktop_or_frame_changes_nothing() {
        let empty = Resolution::new(0, 0);

        assert_eq!(covered(empty, QHD), CursorSpace::of_picture(QHD));
        assert_eq!(covered(QHD, empty), CursorSpace::of_picture(empty));
    }
}
