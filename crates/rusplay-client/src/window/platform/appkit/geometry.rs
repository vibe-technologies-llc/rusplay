use rusplay_input::capture::StreamRegion;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

pub(super) fn child_frame(
    position: (i32, i32),
    size: (u32, u32),
    parent_bounds: Rect,
    flipped: bool,
) -> Rect {
    let width = f64::from(size.0);
    let height = f64::from(size.1);
    let (x, top) = view_point(
        f64::from(position.0),
        f64::from(position.1),
        parent_bounds,
        flipped,
    );

    Rect {
        x,
        y: if flipped { top } else { top - height },
        width,
        height,
    }
}

pub(super) fn view_point(x: f64, y: f64, parent_bounds: Rect, flipped: bool) -> (f64, f64) {
    let view_y = if flipped {
        parent_bounds.y + y
    } else {
        parent_bounds.y + parent_bounds.height - y
    };

    (parent_bounds.x + x, view_y)
}

pub(super) fn top_left_point(x: f64, y: f64, parent_bounds: Rect, flipped: bool) -> (f64, f64) {
    let top = if flipped {
        y - parent_bounds.y
    } else {
        parent_bounds.y + parent_bounds.height - y
    };

    (x - parent_bounds.x, top)
}

pub(super) fn region_contains(region: StreamRegion, x: f64, y: f64) -> bool {
    region.width > 0.0
        && region.height > 0.0
        && (region.x..=region.x + region.width).contains(&x)
        && (region.y..=region.y + region.height).contains(&y)
}

pub(super) fn region_centre(region: StreamRegion) -> (f64, f64) {
    (
        region.x + region.width / 2.0,
        region.y + region.height / 2.0,
    )
}

pub(super) fn global_display_point(
    screen_x: f64,
    screen_y: f64,
    primary_screen_height: f64,
) -> (f64, f64) {
    (screen_x, primary_screen_height - screen_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARENT: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1280.0,
        height: 800.0,
    };

    #[test]
    fn an_unflipped_parent_puts_the_frame_origin_at_its_bottom_edge() {
        let frame = child_frame((100, 40), (640, 360), PARENT, false);

        assert_eq!(
            frame,
            Rect {
                x: 100.0,
                y: 400.0,
                width: 640.0,
                height: 360.0,
            }
        );
    }

    #[test]
    fn a_flipped_parent_keeps_the_top_left_origin() {
        let frame = child_frame((100, 40), (640, 360), PARENT, true);

        assert_eq!(
            frame,
            Rect {
                x: 100.0,
                y: 40.0,
                width: 640.0,
                height: 360.0,
            }
        );
    }

    #[test]
    fn a_shifted_bounds_origin_moves_the_frame_with_it() {
        let parent = Rect {
            x: 10.0,
            y: 20.0,
            ..PARENT
        };

        let unflipped = child_frame((0, 0), (100, 50), parent, false);
        let flipped = child_frame((0, 0), (100, 50), parent, true);

        assert_eq!((unflipped.x, unflipped.y), (10.0, 770.0));
        assert_eq!((flipped.x, flipped.y), (10.0, 20.0));
    }

    #[test]
    fn view_and_top_left_points_round_trip() {
        for flipped in [false, true] {
            let (view_x, view_y) = view_point(300.0, 120.0, PARENT, flipped);

            let back = top_left_point(view_x, view_y, PARENT, flipped);

            assert_eq!(back, (300.0, 120.0), "flipped {flipped}");
        }

        assert_eq!(top_left_point(300.0, 680.0, PARENT, false), (300.0, 120.0));
    }

    #[test]
    fn the_region_contains_its_edges_and_nothing_when_empty() {
        let region = StreamRegion {
            x: 100.0,
            y: 50.0,
            width: 200.0,
            height: 100.0,
        };
        let empty = StreamRegion {
            width: 0.0,
            ..region
        };

        assert!(region_contains(region, 100.0, 50.0));
        assert!(region_contains(region, 300.0, 150.0));
        assert!(!region_contains(region, 99.0, 60.0));
        assert!(!region_contains(region, 150.0, 151.0));
        assert!(!region_contains(empty, 100.0, 50.0));
        assert_eq!(region_centre(region), (200.0, 100.0));
    }

    #[test]
    fn global_display_points_count_down_from_the_primary_screen_top() {
        assert_eq!(global_display_point(10.0, 1000.0, 1080.0), (10.0, 80.0));
    }
}
