use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use parking_lot::Mutex;

const ABSOLUTE_SPAN: i64 = 65_536;
const ABSOLUTE_MAX: i64 = 65_535;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DesktopRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl DesktopRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i64 {
        self.right as i64 - self.left as i64
    }

    pub const fn height(self) -> i64 {
        self.bottom as i64 - self.top as i64
    }

    pub const fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn bounding(rects: &[Self]) -> Option<Self> {
        rects
            .iter()
            .copied()
            .filter(|rect| !rect.is_empty())
            .reduce(|bounds, rect| Self {
                left: bounds.left.min(rect.left),
                top: bounds.top.min(rect.top),
                right: bounds.right.max(rect.right),
                bottom: bounds.bottom.max(rect.bottom),
            })
    }
}

#[derive(Debug, Default)]
struct AreaState {
    generation: AtomicU64,
    rects: Mutex<Vec<DesktopRect>>,
}

#[derive(Clone, Debug, Default)]
pub struct AbsoluteArea {
    state: Arc<AreaState>,
}

impl AbsoluteArea {
    pub fn new(rects: Vec<DesktopRect>) -> Self {
        Self {
            state: Arc::new(AreaState {
                generation: AtomicU64::new(0),
                rects: Mutex::new(rects),
            }),
        }
    }

    pub fn set(&self, rects: Vec<DesktopRect>) {
        let mut current = self.state.rects.lock();

        if *current != rects {
            *current = rects;
            self.state.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub fn current(&self) -> Vec<DesktopRect> {
        self.state.rects.lock().clone()
    }

    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    pub(super) fn bounds(&self) -> Option<DesktopRect> {
        DesktopRect::bounding(&self.state.rects.lock())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DesktopMap {
    target: DesktopRect,
    desktop: DesktopRect,
}

impl DesktopMap {
    pub fn new(
        area: Option<DesktopRect>,
        desktop: DesktopRect,
        primary: DesktopRect,
    ) -> Option<Self> {
        if desktop.is_empty() {
            return None;
        }

        let target = area
            .filter(|rect| !rect.is_empty())
            .or(Some(primary).filter(|rect| !rect.is_empty()))
            .unwrap_or(desktop);

        Some(Self { target, desktop })
    }

    pub fn pixel(self, x: f64, y: f64) -> (i32, i32) {
        (
            axis_pixel(
                x,
                self.target.left,
                self.target.width(),
                self.desktop.left,
                self.desktop.right,
            ),
            axis_pixel(
                y,
                self.target.top,
                self.target.height(),
                self.desktop.top,
                self.desktop.bottom,
            ),
        )
    }

    pub fn normalised(self, x: f64, y: f64) -> (i32, i32) {
        let (pixel_x, pixel_y) = self.pixel(x, y);

        (
            axis_normalised(pixel_x, self.desktop.left, self.desktop.width()),
            axis_normalised(pixel_y, self.desktop.top, self.desktop.height()),
        )
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn axis_pixel(unit: f64, start: i32, extent: i64, desktop_start: i32, desktop_end: i32) -> i32 {
    let offset = (unit.clamp(0.0, 1.0) * extent as f64).floor() as i64;
    let inside = (i64::from(start) + offset).min(i64::from(start) + extent - 1);
    let clamped = inside.clamp(i64::from(desktop_start), i64::from(desktop_end) - 1);

    i32::try_from(clamped).unwrap_or(desktop_start)
}

fn axis_normalised(pixel: i32, desktop_start: i32, desktop_extent: i64) -> i32 {
    let offset = i64::from(pixel) - i64::from(desktop_start);
    let centred = ((2 * offset + 1) * ABSOLUTE_SPAN) / (2 * desktop_extent);

    i32::try_from(centred.clamp(0, ABSOLUTE_MAX)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT_SCREEN: DesktopRect = DesktopRect::new(-1920, 0, 0, 1080);
    const PRIMARY: DesktopRect = DesktopRect::new(0, 0, 2560, 1440);
    const DESKTOP: DesktopRect = DesktopRect::new(-1920, 0, 2560, 1440);

    fn windows_pixel(normalised: i32, desktop_start: i32, desktop_extent: i64) -> i64 {
        i64::from(desktop_start) + i64::from(normalised) * desktop_extent / ABSOLUTE_SPAN
    }

    #[test]
    fn the_bounding_box_covers_every_non_empty_rectangle() {
        let empty = DesktopRect::new(5000, 5000, 5000, 6000);

        assert_eq!(
            DesktopRect::bounding(&[LEFT_SCREEN, PRIMARY, empty]),
            Some(DESKTOP)
        );
        assert_eq!(DesktopRect::bounding(&[empty]), None);
        assert_eq!(DesktopRect::bounding(&[]), None);
    }

    #[test]
    fn the_area_handle_bumps_its_generation_only_on_a_real_change() {
        let area = AbsoluteArea::default();
        let shared = area.clone();

        area.set(Vec::new());

        assert_eq!(shared.generation(), 0);
        assert_eq!(shared.bounds(), None);

        area.set(vec![LEFT_SCREEN]);
        area.set(vec![LEFT_SCREEN]);

        assert_eq!(shared.generation(), 1);
        assert_eq!(shared.current(), vec![LEFT_SCREEN]);
        assert_eq!(shared.bounds(), Some(LEFT_SCREEN));
    }

    #[test]
    fn positions_map_onto_the_area_with_the_far_edge_just_inside() {
        let map = DesktopMap::new(Some(LEFT_SCREEN), DESKTOP, PRIMARY).unwrap();

        assert_eq!(map.pixel(0.0, 0.0), (-1920, 0));
        assert_eq!(map.pixel(0.5, 0.5), (-960, 540));
        assert_eq!(map.pixel(1.0, 1.0), (-1, 1079));
        assert_eq!(map.pixel(-3.0, 7.0), (-1920, 1079));
    }

    #[test]
    fn without_an_area_the_primary_monitor_is_the_target() {
        let map = DesktopMap::new(None, DESKTOP, PRIMARY).unwrap();
        let empty_area = DesktopMap::new(Some(DesktopRect::default()), DESKTOP, PRIMARY).unwrap();

        assert_eq!(map.pixel(0.0, 0.0), (0, 0));
        assert_eq!(map.pixel(1.0, 1.0), (2559, 1439));
        assert_eq!(empty_area, map);
        assert_eq!(DesktopMap::new(None, DesktopRect::default(), PRIMARY), None);
    }

    #[test]
    fn an_area_outside_the_desktop_is_clamped_into_it() {
        let stale = DesktopRect::new(4000, 2000, 5000, 3000);

        let map = DesktopMap::new(Some(stale), DESKTOP, PRIMARY).unwrap();

        assert_eq!(map.pixel(0.5, 0.5), (2559, 1439));
    }

    #[test]
    fn normalised_coordinates_land_on_the_mapped_pixel_under_either_rounding() {
        let map = DesktopMap::new(Some(DESKTOP), DESKTOP, PRIMARY).unwrap();
        let width = DESKTOP.width();

        for step in 0..=100 {
            let unit = f64::from(step) / 100.0;

            let (pixel_x, _) = map.pixel(unit, 0.0);
            let (normalised_x, _) = map.normalised(unit, 0.0);

            assert!((0..=65_535).contains(&normalised_x));
            assert_eq!(
                windows_pixel(normalised_x, DESKTOP.left, width),
                i64::from(pixel_x)
            );
            assert_eq!(
                i64::from(DESKTOP.left) + i64::from(normalised_x) * width / ABSOLUTE_MAX,
                i64::from(pixel_x)
            );
        }
    }

    #[test]
    fn the_corners_of_the_desktop_reach_the_ends_of_the_absolute_range() {
        let map = DesktopMap::new(Some(DESKTOP), DESKTOP, PRIMARY).unwrap();

        let (left, top) = map.normalised(0.0, 0.0);
        let (right, bottom) = map.normalised(1.0, 1.0);

        assert!(left < 16 && top < 32);
        assert!(right > 65_520 && bottom > 65_500);
    }
}
