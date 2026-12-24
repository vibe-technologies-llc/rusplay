use std::sync::Arc;

use parking_lot::Mutex;
use rusplay_config::CursorMode;
use rusplay_core::Resolution;

use crate::{CursorBitmap, PointerKind, PointerShape};

const PROGRAM_SUFFIX: &str = ".exe";
const SMALLEST_ENCODABLE_SIDE: u32 = 160;
const SURFACE_GROWTH: u32 = 256;
const COLOR_CURSOR_BITS: u16 = 32;
const COLOR_CURSOR_BYTES: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenWindow {
    pub title: String,
    pub program: String,
}

pub(crate) fn choose_window(wanted: &str, front_to_back: &[OpenWindow]) -> Option<usize> {
    let wanted = wanted.trim().to_lowercase();

    if wanted.is_empty() {
        return None;
    }

    let runs = |window: &OpenWindow| {
        let program = window.program.to_lowercase();

        program == wanted || program.strip_suffix(PROGRAM_SUFFIX) == Some(wanted.as_str())
    };
    let is_titled = |window: &OpenWindow| window.title.to_lowercase().contains(&wanted);

    front_to_back
        .iter()
        .position(runs)
        .or_else(|| front_to_back.iter().position(is_titled))
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CursorDelivery {
    Withheld,
    InPicture,
    Separate,
}

impl CursorDelivery {
    pub(crate) const fn wanted(mode: CursorMode) -> Self {
        match mode {
            CursorMode::Hidden => Self::Withheld,
            CursorMode::Embedded => Self::InPicture,
            CursorMode::Metadata => Self::Separate,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopArea {
    pub position: (i32, i32),
    pub resolution: Resolution,
}

impl DesktopArea {
    pub(crate) fn between((left, top): (i32, i32), (right, bottom): (i32, i32)) -> Option<Self> {
        let side = |start: i32, end: i32| {
            u32::try_from(i64::from(end) - i64::from(start))
                .ok()
                .filter(|length| *length > 0)
        };

        Some(Self {
            position: (left, top),
            resolution: Resolution::new(side(left, right)?, side(top, bottom)?),
        })
    }

    pub(crate) const fn relative(&self, (x, y): (i32, i32)) -> (i32, i32) {
        (
            x.saturating_sub(self.position.0),
            y.saturating_sub(self.position.1),
        )
    }
}

type AreaListener = Box<dyn Fn(DesktopArea) + Send>;

#[derive(Default)]
struct AreaState {
    current: Option<DesktopArea>,
    listener: Option<AreaListener>,
}

#[derive(Clone, Default)]
pub struct SourceArea(Arc<Mutex<AreaState>>);

impl SourceArea {
    pub fn follow(&self, listener: impl Fn(DesktopArea) + Send + 'static) {
        let mut state = self.0.lock();

        if let Some(area) = state.current {
            listener(area);
        }

        state.listener = Some(Box::new(listener));
    }

    pub(crate) fn set(&self, area: DesktopArea) {
        let mut state = self.0.lock();

        if state.current.replace(area) == Some(area) {
            return;
        }

        if let Some(listener) = &state.listener {
            listener(area);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowGeometry {
    pub frame: DesktopArea,
    pub client: DesktopArea,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PictureRegion {
    pub origin: (u32, u32),
    pub size: Resolution,
}

impl WindowGeometry {
    pub(crate) fn picture(&self, captured: Resolution) -> Option<PictureRegion> {
        let (x, y) = self.frame.relative(self.client.position);
        let left = u32::try_from(x).unwrap_or(0);
        let top = u32::try_from(y).unwrap_or(0);

        let size = Resolution::new(
            picture_side(self.client.resolution.width, captured.width, left)?,
            picture_side(self.client.resolution.height, captured.height, top)?,
        );

        Some(PictureRegion {
            origin: (left, top),
            size,
        })
    }
}

fn picture_side(client: u32, captured: u32, start: u32) -> Option<u32> {
    let even = client.min(captured.saturating_sub(start)) & !1;

    (even >= SMALLEST_ENCODABLE_SIDE).then_some(even)
}

pub(crate) const fn overlap(left: Resolution, right: Resolution) -> Resolution {
    Resolution::new(
        if left.width < right.width {
            left.width
        } else {
            right.width
        },
        if left.height < right.height {
            left.height
        } else {
            right.height
        },
    )
}

pub(crate) const fn holds(surface: Resolution, content: Resolution) -> bool {
    surface.width >= content.width && surface.height >= content.height
}

pub(crate) fn surface_for(content: Resolution, output: Resolution) -> Resolution {
    let side =
        |content: u32, output: u32| content.max(1).next_multiple_of(SURFACE_GROWTH).max(output);

    Resolution::new(
        side(content.width, output.width),
        side(content.height, output.height),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CursorBits {
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
    pub depth: u16,
    pub data: Vec<u8>,
}

impl CursorBits {
    fn is_masked(&self, x: usize, y: usize) -> bool {
        self.data
            .get(y * self.pitch + x / 8)
            .is_some_and(|byte| byte & (0x80 >> (x % 8)) != 0)
    }

    fn is_without_alpha(&self) -> bool {
        self.data
            .as_chunks::<COLOR_CURSOR_BYTES>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 0)
    }

    fn take_alpha_from(&mut self, mask: &Self) {
        for (y, row) in self.data.chunks_mut(self.pitch.max(1)).enumerate() {
            for (x, pixel) in row
                .as_chunks_mut::<COLOR_CURSOR_BYTES>()
                .0
                .iter_mut()
                .enumerate()
            {
                pixel[3] = if mask.is_masked(x, y) { u8::MAX } else { 0 };
            }
        }
    }

    fn shape(&self, kind: PointerKind, hotspot: (i32, i32)) -> Option<CursorBitmap> {
        PointerShape {
            kind,
            width: self.width,
            height: self.height,
            pitch: self.pitch,
            hotspot,
            data: &self.data,
        }
        .bitmap()
    }
}

pub(crate) fn cursor_bitmap(
    mask: &CursorBits,
    color: Option<CursorBits>,
    hotspot: (i32, i32),
) -> Option<CursorBitmap> {
    let Some(mut color) = color else {
        return mask.shape(PointerKind::Monochrome, hotspot);
    };

    if color.depth != COLOR_CURSOR_BITS {
        return None;
    }

    if color.is_without_alpha() {
        color.take_alpha_from(mask);

        return color.shape(PointerKind::MaskedColor, hotspot);
    }

    color.shape(PointerKind::Color, hotspot)
}

#[cfg(test)]
mod tests {
    use super::*;

    const QHD: Resolution = Resolution::new(2560, 1440);
    const OPAQUE: u8 = u8::MAX;

    fn window(program: &str, title: &str) -> OpenWindow {
        OpenWindow {
            title: title.to_owned(),
            program: program.to_owned(),
        }
    }

    fn area(left: i32, top: i32, right: i32, bottom: i32) -> DesktopArea {
        DesktopArea::between((left, top), (right, bottom)).unwrap()
    }

    fn titled_window() -> WindowGeometry {
        WindowGeometry {
            frame: area(100, 100, 1380, 852),
            client: area(101, 131, 1379, 851),
        }
    }

    #[test]
    fn a_window_is_chosen_by_its_program_with_or_without_the_suffix() {
        let windows = [window("Explorer.EXE", "Files"), window("Game.exe", "")];

        assert_eq!(choose_window("game.exe", &windows), Some(1));
        assert_eq!(choose_window(" GAME ", &windows), Some(1));
        assert_eq!(choose_window("gam", &windows), None);
    }

    #[test]
    fn a_window_is_chosen_by_part_of_its_title_when_no_program_matches() {
        let windows = [
            window("browser.exe", "How to play Chess"),
            window("launcher.exe", "Chess Deluxe"),
        ];

        assert_eq!(choose_window("deluxe", &windows), Some(1));
        assert_eq!(choose_window("ÜBER", &[window("a.exe", "über")]), Some(0));
        assert_eq!(choose_window("solitaire", &windows), None);
    }

    #[test]
    fn a_program_wins_over_a_title_and_the_frontmost_match_over_the_rest() {
        let windows = [
            window("browser.exe", "chess strategy"),
            window("chess.exe", "Menu"),
            window("chess.exe", "Board"),
        ];

        assert_eq!(choose_window("chess", &windows), Some(1));
        assert_eq!(choose_window("s", &windows), Some(0));
    }

    #[test]
    fn a_blank_name_and_an_unreadable_program_match_nothing() {
        let windows = [window("", ""), window(".exe", "")];

        assert_eq!(choose_window("  ", &windows), None);
        assert_eq!(choose_window("game", &windows), None);
    }

    #[test]
    fn a_program_is_named_by_its_file() {
        assert_eq!(file_name(r"C:\Games\Chess\chess.exe"), "chess.exe");
        assert_eq!(file_name("chess.exe"), "chess.exe");
        assert_eq!(file_name(""), "");
    }

    #[test]
    fn every_cursor_mode_has_one_way_to_the_client() {
        assert_eq!(
            CursorDelivery::wanted(CursorMode::Hidden),
            CursorDelivery::Withheld
        );
        assert_eq!(
            CursorDelivery::wanted(CursorMode::Embedded),
            CursorDelivery::InPicture
        );
        assert_eq!(
            CursorDelivery::wanted(CursorMode::Metadata),
            CursorDelivery::Separate
        );
    }

    #[test]
    fn an_empty_area_is_none() {
        assert_eq!(DesktopArea::between((0, 0), (0, 0)), None);
        assert_eq!(DesktopArea::between((10, 0), (5, 5)), None);
        assert_eq!(
            DesktopArea::between((i32::MIN, 0), (i32::MAX, 1))
                .unwrap()
                .resolution,
            Resolution::new(u32::MAX, 1)
        );
    }

    #[test]
    fn the_picture_is_the_client_area_inside_the_window_frame() {
        let region = titled_window().picture(Resolution::new(1280, 752)).unwrap();

        assert_eq!(region.origin, (1, 31));
        assert_eq!(region.size, Resolution::new(1278, 720));
    }

    #[test]
    fn a_frame_older_than_a_resize_gives_only_the_pixels_it_has() {
        let region = titled_window().picture(Resolution::new(801, 601)).unwrap();

        assert_eq!(region.origin, (1, 31));
        assert_eq!(region.size, Resolution::new(800, 570));
    }

    #[test]
    fn a_borderless_window_is_taken_whole_and_rounded_down_to_even_sides() {
        let place = area(-1921, 0, 0, 1081);
        let geometry = WindowGeometry {
            frame: place,
            client: place,
        };

        let region = geometry.picture(place.resolution).unwrap();

        assert_eq!(region.origin, (0, 0));
        assert_eq!(region.size, Resolution::new(1920, 1080));
    }

    #[test]
    fn a_client_area_starting_outside_the_frame_starts_at_its_edge() {
        let geometry = WindowGeometry {
            frame: area(0, 0, 1920, 1040),
            client: area(-8, -8, 1928, 1040),
        };

        let region = geometry.picture(Resolution::new(1920, 1040)).unwrap();

        assert_eq!(region.origin, (0, 0));
        assert_eq!(region.size, Resolution::new(1920, 1040));
    }

    #[test]
    fn a_window_too_small_to_encode_gives_no_picture() {
        let geometry = WindowGeometry {
            frame: area(0, 0, 400, 100),
            client: area(0, 30, 400, 100),
        };

        assert_eq!(geometry.picture(Resolution::new(400, 100)), None);
        assert_eq!(titled_window().picture(Resolution::new(0, 0)), None);
    }

    #[test]
    fn a_surface_covers_the_output_so_a_window_grows_without_a_new_one() {
        let surface = surface_for(Resolution::new(800, 600), QHD);

        assert_eq!(surface, QHD);
        assert!(holds(surface, Resolution::new(2560, 1400)));
        assert!(!holds(surface, Resolution::new(2561, 600)));
    }

    #[test]
    fn a_window_beyond_its_output_grows_the_surface_in_steps() {
        let content = Resolution::new(2561, 600);

        let surface = surface_for(content, QHD);

        assert_eq!(surface, Resolution::new(2816, 1440));
        assert!(holds(surface, content));
        assert!(holds(
            surface_for(Resolution::new(0, 0), Resolution::new(0, 0)),
            Resolution::new(1, 1)
        ));
    }

    #[test]
    fn an_overlap_takes_the_shorter_side_of_each_axis() {
        assert_eq!(
            overlap(Resolution::new(100, 900), Resolution::new(300, 200)),
            Resolution::new(100, 200)
        );
    }

    #[test]
    fn a_follower_hears_the_current_area_and_every_change_once() {
        let source = SourceArea::default();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let first = area(0, 0, 640, 480);
        let moved = area(50, 0, 690, 480);

        source.set(first);
        source.follow({
            let heard = Arc::clone(&heard);
            move |area| heard.lock().push(area)
        });
        source.set(first);
        source.set(moved);

        assert_eq!(*heard.lock(), [first, moved]);
    }

    #[test]
    fn the_pointer_is_measured_from_the_client_area() {
        let client = area(100, 200, 900, 800);

        assert_eq!(client.relative((150, 260)), (50, 60));
        assert_eq!(client.relative((0, 0)), (-100, -200));
    }

    #[test]
    fn a_colour_cursor_keeps_its_own_alpha() {
        let mask = CursorBits {
            width: 1,
            height: 1,
            pitch: 2,
            depth: 1,
            data: vec![0x80, 0],
        };
        let color = CursorBits {
            width: 1,
            height: 1,
            pitch: 4,
            depth: 32,
            data: vec![1, 2, 3, 128],
        };

        let bitmap = cursor_bitmap(&mask, Some(color), (0, 0)).unwrap();

        assert_eq!(bitmap.rgba, [3, 2, 1, 128]);
    }

    #[test]
    fn a_colour_cursor_without_alpha_is_cut_out_by_its_mask() {
        let mask = CursorBits {
            width: 3,
            height: 1,
            pitch: 2,
            depth: 1,
            data: vec![0b1010_0000, 0],
        };
        let color = CursorBits {
            width: 3,
            height: 1,
            pitch: 12,
            depth: 32,
            data: vec![0, 0, 0, 0, 10, 20, 30, 0, 255, 255, 255, 0],
        };

        let bitmap = cursor_bitmap(&mask, Some(color), (1, 0)).unwrap();

        assert_eq!(
            bitmap.rgba,
            [0, 0, 0, 0, 30, 20, 10, OPAQUE, 0, 0, 0, OPAQUE]
        );
        assert_eq!(bitmap.hotspot_x, 1);
    }

    #[test]
    fn a_cursor_without_colour_holds_both_masks() {
        let mask = CursorBits {
            width: 2,
            height: 2,
            pitch: 2,
            depth: 1,
            data: vec![0b1000_0000, 0, 0b0100_0000, 0],
        };

        let bitmap = cursor_bitmap(&mask, None, (0, 0)).unwrap();

        assert_eq!((bitmap.width, bitmap.height), (2, 1));
        assert_eq!(bitmap.rgba, [0, 0, 0, 0, OPAQUE, OPAQUE, OPAQUE, OPAQUE]);
    }

    #[test]
    fn a_cursor_of_another_depth_is_left_out() {
        let mask = CursorBits {
            width: 1,
            height: 1,
            pitch: 2,
            depth: 1,
            data: vec![0, 0],
        };
        let color = CursorBits {
            depth: 16,
            ..mask.clone()
        };

        assert_eq!(cursor_bitmap(&mask, Some(color), (0, 0)), None);
    }
}
