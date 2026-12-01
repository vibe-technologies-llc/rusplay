use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use parking_lot::Mutex;

use crate::{InputError, InputEvent, KeySet, TouchEvent};

const BUTTON_CODES: Range<u32> = 0x110..0x120;
const VALUE120_PER_NOTCH: f64 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Keyboard,
    Pointer,
    PointerAbsolute,
    Button,
    Scroll,
    Touch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EiRequest {
    Key { code: u32, pressed: bool },
    MotionRelative { dx: f32, dy: f32 },
    MotionNormalised { x: f32, y: f32 },
    Button { code: u32, pressed: bool },
    Scroll120 { dx: i32, dy: i32 },
    TouchDown { slot: u8, x: f32, y: f32 },
    TouchMotion { slot: u8, x: f32, y: f32 },
    TouchUp { slot: u8 },
    TouchCancel { slot: u8 },
}

impl EiRequest {
    pub fn capability(&self) -> Capability {
        match self {
            Self::Key { .. } => Capability::Keyboard,
            Self::MotionRelative { .. } => Capability::Pointer,
            Self::MotionNormalised { .. } => Capability::PointerAbsolute,
            Self::Button { .. } => Capability::Button,
            Self::Scroll120 { .. } => Capability::Scroll,
            Self::TouchDown { .. }
            | Self::TouchMotion { .. }
            | Self::TouchUp { .. }
            | Self::TouchCancel { .. } => Capability::Touch,
        }
    }
}

pub fn translate(event: InputEvent) -> Result<EiRequest, InputError> {
    match event {
        InputEvent::Key { keycode, pressed } if keycode < KeySet::CAPACITY => Ok(EiRequest::Key {
            code: keycode,
            pressed,
        }),
        InputEvent::Key { keycode, .. } => Err(InputError::KeycodeOutOfRange(keycode)),
        InputEvent::PointerMotion { dx, dy } => Ok(EiRequest::MotionRelative {
            dx: narrow(dx)?,
            dy: narrow(dy)?,
        }),
        InputEvent::PointerAbsolute { x, y } => Ok(EiRequest::MotionNormalised {
            x: narrow(x)?.clamp(0.0, 1.0),
            y: narrow(y)?.clamp(0.0, 1.0),
        }),
        InputEvent::PointerButton { button, pressed } if BUTTON_CODES.contains(&button) => {
            Ok(EiRequest::Button {
                code: button,
                pressed,
            })
        }
        InputEvent::PointerButton { button, .. } => Err(InputError::ButtonOutOfRange(button)),
        InputEvent::Scroll { dx, dy } => Ok(EiRequest::Scroll120 {
            dx: notches_to_value120(dx)?,
            dy: notches_to_value120(dy)?,
        }),
        InputEvent::Gamepad { .. } => Err(InputError::GamepadUnsupported),
        InputEvent::Locks(_) => Err(InputError::LocksNotARequest),
        InputEvent::Touch { slot, event } => translate_touch(slot, event),
    }
}

fn translate_touch(slot: u8, event: TouchEvent) -> Result<EiRequest, InputError> {
    match event {
        TouchEvent::Down { x, y } => Ok(EiRequest::TouchDown {
            slot,
            x: narrow(x)?.clamp(0.0, 1.0),
            y: narrow(y)?.clamp(0.0, 1.0),
        }),
        TouchEvent::Motion { x, y } => Ok(EiRequest::TouchMotion {
            slot,
            x: narrow(x)?.clamp(0.0, 1.0),
            y: narrow(y)?.clamp(0.0, 1.0),
        }),
        TouchEvent::Up => Ok(EiRequest::TouchUp { slot }),
        TouchEvent::Cancel => Ok(EiRequest::TouchCancel { slot }),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn narrow(value: f64) -> Result<f32, InputError> {
    if value.is_finite() {
        Ok(value as f32)
    } else {
        Err(InputError::NonFiniteValue)
    }
}

#[allow(clippy::cast_possible_truncation)]
fn notches_to_value120(notches: f64) -> Result<i32, InputError> {
    if !notches.is_finite() {
        return Err(InputError::NonFiniteValue);
    }

    let scaled = (notches * VALUE120_PER_NOTCH).round();
    Ok(scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Region {
    fn right(&self) -> f32 {
        self.x + self.width
    }

    fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MappedRegion {
    pub region: Region,
    pub mapping_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AbsoluteTarget {
    #[default]
    Bounds,
    Mapping(String),
    Regions(Vec<String>),
}

impl AbsoluteTarget {
    fn selects(&self, region: &MappedRegion) -> bool {
        match self {
            Self::Bounds => true,
            Self::Mapping(id) => region.mapping_id.as_deref() == Some(id.as_str()),
            Self::Regions(ids) => region
                .mapping_id
                .as_ref()
                .is_some_and(|mapping| ids.contains(mapping)),
        }
    }
}

#[derive(Debug, Default)]
struct TargetState {
    generation: AtomicU64,
    target: Mutex<AbsoluteTarget>,
}

#[derive(Clone, Debug, Default)]
pub struct TargetHandle {
    state: Arc<TargetState>,
}

impl TargetHandle {
    pub fn new(target: AbsoluteTarget) -> Self {
        Self {
            state: Arc::new(TargetState {
                generation: AtomicU64::new(0),
                target: Mutex::new(target),
            }),
        }
    }

    pub fn set(&self, target: AbsoluteTarget) {
        let mut current = self.state.target.lock();

        if *current != target {
            *current = target;
            self.state.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub fn current(&self) -> AbsoluteTarget {
        self.state.target.lock().clone()
    }

    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AbsoluteMapper {
    bounds: Region,
}

impl AbsoluteMapper {
    pub fn new(regions: &[MappedRegion], target: &AbsoluteTarget) -> Result<Self, InputError> {
        let selected: Vec<&Region> = regions
            .iter()
            .filter(|region| target.selects(region))
            .map(|region| &region.region)
            .collect();

        let no_region = || InputError::NoRegion {
            target: target.clone(),
        };

        let first = selected.first().ok_or_else(no_region)?;
        let (left, top, right, bottom) = selected.iter().fold(
            (first.x, first.y, first.right(), first.bottom()),
            |(left, top, right, bottom), region| {
                (
                    left.min(region.x),
                    top.min(region.y),
                    right.max(region.right()),
                    bottom.max(region.bottom()),
                )
            },
        );

        if right <= left || bottom <= top {
            return Err(no_region());
        }

        Ok(Self {
            bounds: Region {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            },
        })
    }

    pub fn new_or_bounds(
        regions: &[MappedRegion],
        target: &AbsoluteTarget,
    ) -> Result<Self, InputError> {
        Self::new(regions, target).or_else(|error| match target {
            AbsoluteTarget::Mapping(_) | AbsoluteTarget::Regions(_) => {
                Self::new(regions, &AbsoluteTarget::Bounds)
            }
            AbsoluteTarget::Bounds => Err(error),
        })
    }

    pub fn map(&self, x: f32, y: f32) -> (f32, f32) {
        let bounds = &self.bounds;
        let mapped_x =
            (bounds.x + x.clamp(0.0, 1.0) * bounds.width).min(bounds.right().next_down());
        let mapped_y =
            (bounds.y + y.clamp(0.0, 1.0) * bounds.height).min(bounds.bottom().next_down());

        (mapped_x, mapped_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GamepadEvent, InputEvent};

    fn region(x: f32, y: f32, width: f32, height: f32, id: Option<&str>) -> MappedRegion {
        MappedRegion {
            region: Region {
                x,
                y,
                width,
                height,
            },
            mapping_id: id.map(str::to_owned),
        }
    }

    #[test]
    fn keycodes_the_held_state_cannot_track_are_rejected() {
        let last = translate(InputEvent::Key {
            keycode: KeySet::CAPACITY - 1,
            pressed: true,
        });
        let beyond = translate(InputEvent::Key {
            keycode: KeySet::CAPACITY,
            pressed: true,
        });

        assert!(last.is_ok());
        assert!(matches!(
            beyond,
            Err(InputError::KeycodeOutOfRange(code)) if code == KeySet::CAPACITY
        ));
    }

    #[test]
    fn buttons_outside_the_mouse_range_are_rejected() {
        let button = |button| {
            translate(InputEvent::PointerButton {
                button,
                pressed: true,
            })
        };

        assert!(button(0x110).is_ok());
        assert!(button(0x11f).is_ok());
        assert!(matches!(button(30), Err(InputError::ButtonOutOfRange(30))));
        assert!(matches!(
            button(0x120),
            Err(InputError::ButtonOutOfRange(0x120))
        ));
    }

    #[test]
    fn keys_and_buttons_keep_their_evdev_codes() {
        let key = translate(InputEvent::Key {
            keycode: 30,
            pressed: true,
        })
        .unwrap();
        let button = translate(InputEvent::PointerButton {
            button: 0x110,
            pressed: false,
        })
        .unwrap();

        assert_eq!(
            key,
            EiRequest::Key {
                code: 30,
                pressed: true
            }
        );
        assert_eq!(
            button,
            EiRequest::Button {
                code: 0x110,
                pressed: false
            }
        );
        assert_eq!(key.capability(), Capability::Keyboard);
        assert_eq!(button.capability(), Capability::Button);
    }

    #[test]
    fn relative_motion_narrows_to_f32() {
        let request = translate(InputEvent::PointerMotion { dx: 2.5, dy: -4.0 }).unwrap();

        assert_eq!(request, EiRequest::MotionRelative { dx: 2.5, dy: -4.0 });
        assert_eq!(request.capability(), Capability::Pointer);
    }

    #[test]
    fn absolute_motion_is_clamped_to_the_unit_square() {
        let request = translate(InputEvent::PointerAbsolute { x: -0.5, y: 3.0 }).unwrap();

        assert_eq!(request, EiRequest::MotionNormalised { x: 0.0, y: 1.0 });
        assert_eq!(request.capability(), Capability::PointerAbsolute);
    }

    #[test]
    fn scroll_notches_become_value120() {
        let request = translate(InputEvent::Scroll { dx: 0.0, dy: -1.5 }).unwrap();

        assert_eq!(request, EiRequest::Scroll120 { dx: 0, dy: -180 });
        assert_eq!(request.capability(), Capability::Scroll);
    }

    #[test]
    fn scroll_saturates_instead_of_wrapping() {
        let request = translate(InputEvent::Scroll {
            dx: 1.0e30,
            dy: -1.0e30,
        })
        .unwrap();

        assert_eq!(
            request,
            EiRequest::Scroll120 {
                dx: i32::MAX,
                dy: i32::MIN
            }
        );
    }

    #[test]
    fn non_finite_values_are_rejected() {
        let motion = translate(InputEvent::PointerMotion {
            dx: f64::NAN,
            dy: 0.0,
        });
        let absolute = translate(InputEvent::PointerAbsolute {
            x: 0.0,
            y: f64::INFINITY,
        });
        let scroll = translate(InputEvent::Scroll {
            dx: f64::NEG_INFINITY,
            dy: 0.0,
        });

        assert!(matches!(motion, Err(InputError::NonFiniteValue)));
        assert!(matches!(absolute, Err(InputError::NonFiniteValue)));
        assert!(matches!(scroll, Err(InputError::NonFiniteValue)));
    }

    #[test]
    fn touch_events_translate_with_clamped_coordinates() {
        let down = translate(InputEvent::Touch {
            slot: 2,
            event: TouchEvent::Down { x: -1.0, y: 0.5 },
        })
        .unwrap();
        let up = translate(InputEvent::Touch {
            slot: 2,
            event: TouchEvent::Up,
        })
        .unwrap();
        let bad = translate(InputEvent::Touch {
            slot: 2,
            event: TouchEvent::Motion {
                x: f64::NAN,
                y: 0.0,
            },
        });

        assert_eq!(
            down,
            EiRequest::TouchDown {
                slot: 2,
                x: 0.0,
                y: 0.5
            }
        );
        assert_eq!(up, EiRequest::TouchUp { slot: 2 });
        assert_eq!(down.capability(), Capability::Touch);
        assert!(matches!(bad, Err(InputError::NonFiniteValue)));
    }

    #[test]
    fn gamepad_events_are_not_handled() {
        let result = translate(InputEvent::Gamepad {
            slot: 0,
            event: GamepadEvent::Connected,
        });

        assert!(matches!(result, Err(InputError::GamepadUnsupported)));
    }

    #[test]
    fn single_region_maps_corners_inside_the_region() {
        let mapper = AbsoluteMapper::new(
            &[region(100.0, 50.0, 1920.0, 1080.0, None)],
            &AbsoluteTarget::Bounds,
        )
        .unwrap();

        let origin = mapper.map(0.0, 0.0);
        let centre = mapper.map(0.5, 0.5);
        let far = mapper.map(1.0, 1.0);

        assert_eq!(origin, (100.0, 50.0));
        assert_eq!(centre, (1060.0, 590.0));
        assert!(far.0 < 2020.0 && far.0 > 2019.0);
        assert!(far.1 < 1130.0 && far.1 > 1129.0);
    }

    #[test]
    fn bounds_cover_every_region() {
        let mapper = AbsoluteMapper::new(
            &[
                region(0.0, 0.0, 1920.0, 1080.0, None),
                region(1920.0, 0.0, 1280.0, 1024.0, None),
            ],
            &AbsoluteTarget::Bounds,
        )
        .unwrap();

        assert_eq!(mapper.map(0.5, 0.0), (1600.0, 0.0));
    }

    #[test]
    fn mapping_target_selects_one_region() {
        let regions = [
            region(0.0, 0.0, 1920.0, 1080.0, Some("left")),
            region(1920.0, 0.0, 1280.0, 1024.0, Some("right")),
        ];

        let mapper =
            AbsoluteMapper::new(&regions, &AbsoluteTarget::Mapping("right".into())).unwrap();

        assert_eq!(mapper.map(0.0, 0.0), (1920.0, 0.0));
        assert_eq!(mapper.map(0.5, 0.5), (2560.0, 512.0));
    }

    #[test]
    fn unknown_mapping_has_no_region() {
        let regions = [region(0.0, 0.0, 1920.0, 1080.0, Some("left"))];

        let result = AbsoluteMapper::new(&regions, &AbsoluteTarget::Mapping("right".into()));

        assert!(matches!(result, Err(InputError::NoRegion { .. })));
    }

    #[test]
    fn an_unknown_mapping_falls_back_to_the_bounds_of_every_region() {
        let regions = [
            region(0.0, 0.0, 1920.0, 1080.0, Some("left")),
            region(1920.0, 0.0, 1280.0, 1024.0, Some("right")),
        ];

        let mapper =
            AbsoluteMapper::new_or_bounds(&regions, &AbsoluteTarget::Mapping("other".into()))
                .unwrap();
        let known =
            AbsoluteMapper::new_or_bounds(&regions, &AbsoluteTarget::Mapping("right".into()))
                .unwrap();

        assert_eq!(mapper.map(0.5, 0.0), (1600.0, 0.0));
        assert_eq!(known.map(0.0, 0.0), (1920.0, 0.0));
    }

    fn three_outputs() -> [MappedRegion; 3] {
        [
            region(0.0, 0.0, 1920.0, 1080.0, Some("left")),
            region(1920.0, 0.0, 2560.0, 1440.0, Some("middle")),
            region(4480.0, 200.0, 1280.0, 1024.0, Some("right")),
        ]
    }

    #[test]
    fn a_regions_target_spans_the_union_of_the_listed_outputs() {
        let regions = three_outputs();

        let pair = AbsoluteMapper::new(
            &regions,
            &AbsoluteTarget::Regions(vec!["middle".into(), "right".into()]),
        )
        .unwrap();
        let all = AbsoluteMapper::new(
            &regions,
            &AbsoluteTarget::Regions(vec!["left".into(), "middle".into(), "right".into()]),
        )
        .unwrap();

        assert_eq!(pair.map(0.0, 0.0), (1920.0, 0.0));
        assert_eq!(pair.map(0.5, 0.5), (3840.0, 720.0));
        assert_eq!(all.map(0.0, 0.0), (0.0, 0.0));
        assert_eq!(all.map(0.5, 0.0), (2880.0, 0.0));
    }

    #[test]
    fn a_regions_target_ignores_unknown_ids_and_falls_back_when_none_match() {
        let regions = three_outputs();

        let partial = AbsoluteMapper::new(
            &regions,
            &AbsoluteTarget::Regions(vec!["left".into(), "gone".into()]),
        )
        .unwrap();
        let none = AbsoluteMapper::new(&regions, &AbsoluteTarget::Regions(vec!["gone".into()]));
        let fallback =
            AbsoluteMapper::new_or_bounds(&regions, &AbsoluteTarget::Regions(vec!["gone".into()]))
                .unwrap();

        assert_eq!(partial.map(1.0, 1.0).0.ceil(), 1920.0);
        assert!(matches!(none, Err(InputError::NoRegion { .. })));
        assert_eq!(fallback.map(0.5, 0.0), (2880.0, 0.0));
    }

    #[test]
    fn a_target_handle_counts_only_real_changes() {
        let handle = TargetHandle::new(AbsoluteTarget::Mapping("left".into()));
        let follower = handle.clone();

        let start = follower.generation();

        handle.set(AbsoluteTarget::Mapping("left".into()));

        let unchanged = follower.generation();

        handle.set(AbsoluteTarget::Regions(vec!["left".into(), "right".into()]));

        assert_eq!(unchanged, start);
        assert_eq!(follower.generation(), start + 1);
        assert_eq!(
            follower.current(),
            AbsoluteTarget::Regions(vec!["left".into(), "right".into()])
        );
    }

    #[test]
    fn empty_and_degenerate_regions_have_no_region() {
        let none = AbsoluteMapper::new(&[], &AbsoluteTarget::Bounds);
        let flat = AbsoluteMapper::new(
            &[region(0.0, 0.0, 0.0, 1080.0, None)],
            &AbsoluteTarget::Bounds,
        );

        assert!(matches!(none, Err(InputError::NoRegion { .. })));
        assert!(matches!(flat, Err(InputError::NoRegion { .. })));
    }
}
