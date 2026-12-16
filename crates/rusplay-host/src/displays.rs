use std::fmt;

use parking_lot::Mutex;
use rusplay_capture::Signal;
use rusplay_config::InitialDisplay;
use rusplay_core::Resolution;
use rusplay_protocol::{DisplaySelection, HostDisplay, HostDisplays};

use crate::HostError;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayEntry {
    pub size: Option<Resolution>,
    pub position: Option<(i32, i32)>,
    pub mapping_id: Option<String>,
}

type SelectionListener = Box<dyn Fn(DisplaySelection) + Send + Sync>;

pub(crate) struct DisplaySet {
    entries: Vec<DisplayEntry>,
    observed: Mutex<Vec<Option<Resolution>>>,
    selection: Mutex<DisplaySelection>,
    listeners: Mutex<Vec<SelectionListener>>,
    signal: Signal,
}

impl DisplaySet {
    pub(crate) fn new(mut entries: Vec<DisplayEntry>, initial: InitialDisplay) -> Self {
        entries.truncate(HostDisplays::MAX_DISPLAYS);

        let count = entries.len();

        Self {
            observed: Mutex::new(vec![None; count]),
            selection: Mutex::new(initial_selection(initial, count)),
            listeners: Mutex::new(Vec::new()),
            signal: Signal::default(),
            entries,
        }
    }

    pub(crate) fn count(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_multiple(&self) -> bool {
        self.count() > 1
    }

    pub(crate) fn selection(&self) -> DisplaySelection {
        *self.selection.lock()
    }

    pub(crate) fn signal(&self) -> &Signal {
        &self.signal
    }

    pub(crate) fn select(&self, selection: DisplaySelection) -> Result<bool, HostError> {
        check_selection(selection, self.count())?;

        let changed = {
            let mut current = self.selection.lock();

            std::mem::replace(&mut *current, selection) != selection
        };

        if changed {
            for listener in self.listeners.lock().iter() {
                listener(selection);
            }

            self.signal.raise();
        }
        Ok(changed)
    }

    #[cfg_attr(not(feature = "input"), allow(dead_code))]
    pub(crate) fn follow(&self, listener: impl Fn(DisplaySelection) + Send + Sync + 'static) {
        let mut listeners = self.listeners.lock();

        listener(self.selection());
        listeners.push(Box::new(listener));
    }

    pub(crate) fn observe(&self, index: usize, size: Resolution) {
        if let Some(slot) = self.observed.lock().get_mut(index) {
            *slot = Some(size);
        }
    }

    pub(crate) fn list(&self) -> Option<HostDisplays> {
        if !self.is_multiple() {
            return None;
        }

        let observed = self.observed.lock();
        let displays = self
            .entries
            .iter()
            .zip(observed.iter())
            .map(|(entry, observed)| {
                observed.or(entry.size).map(|resolution| HostDisplay {
                    resolution,
                    position: entry.position,
                })
            })
            .collect::<Option<Vec<_>>>()?;

        HostDisplays::new(&displays, self.selection()).ok()
    }

    pub(crate) fn placements(&self, natives: &[Resolution]) -> Vec<Placement> {
        self.entries
            .iter()
            .zip(natives)
            .map(|(entry, native)| Placement {
                position: entry.position,
                logical: entry.size,
                native: *native,
            })
            .collect()
    }
}

impl fmt::Debug for DisplaySet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DisplaySet")
            .field("entries", &self.entries)
            .field("selection", &self.selection())
            .finish_non_exhaustive()
    }
}

pub(crate) fn active(selection: DisplaySelection, count: usize) -> Vec<usize> {
    match selection {
        DisplaySelection::One(index) => vec![usize::from(index).min(count.saturating_sub(1))],
        DisplaySelection::All => (0..count).collect(),
    }
}

fn initial_selection(initial: InitialDisplay, count: usize) -> DisplaySelection {
    match initial {
        InitialDisplay::All if count > 1 => DisplaySelection::All,
        InitialDisplay::First | InitialDisplay::All => DisplaySelection::One(0),
    }
}

fn check_selection(selection: DisplaySelection, count: usize) -> Result<(), HostError> {
    match selection {
        DisplaySelection::One(index) if usize::from(index) < count => Ok(()),
        DisplaySelection::One(index) => Err(HostError::DisplayOutOfRange { index, count }),
        DisplaySelection::All if count > 1 => Ok(()),
        DisplaySelection::All => Err(HostError::CompositeNeedsDisplays { count }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub position: Option<(i32, i32)>,
    pub logical: Option<Resolution>,
    pub native: Resolution,
}

impl Placement {
    fn scale(&self) -> Option<f64> {
        self.logical
            .filter(|logical| logical.width > 0)
            .map(|logical| f64::from(self.native.width) / f64::from(logical.width))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub canvas: Resolution,
    pub origins: Vec<(u32, u32)>,
}

pub(crate) fn lay_out(placements: &[Placement]) -> Layout {
    let positions = placements
        .iter()
        .map(|placement| placement.position)
        .collect::<Option<Vec<_>>>()
        .filter(|positions| !positions.is_empty());
    let origins = match positions {
        Some(positions) => arranged(placements, &positions),
        None => side_by_side(placements),
    };

    let extent = |axis: fn(&Resolution) -> u32, origin: fn(&(u32, u32)) -> u32| {
        placements
            .iter()
            .zip(&origins)
            .map(|(placement, start)| origin(start).saturating_add(axis(&placement.native)))
            .max()
            .unwrap_or(0)
    };
    let width = extent(|size| size.width, |origin| origin.0);
    let height = extent(|size| size.height, |origin| origin.1);

    Layout {
        canvas: Resolution::new(even(width), even(height)),
        origins,
    }
}

fn arranged(placements: &[Placement], positions: &[(i32, i32)]) -> Vec<(u32, u32)> {
    let scale = placements
        .iter()
        .filter_map(Placement::scale)
        .fold(None, |widest: Option<f64>, scale| {
            Some(widest.map_or(scale, |widest| widest.max(scale)))
        })
        .unwrap_or(1.0);
    let left = positions.iter().map(|(x, _)| *x).min().unwrap_or(0);
    let top = positions.iter().map(|(_, y)| *y).min().unwrap_or(0);

    positions
        .iter()
        .map(|(x, y)| {
            (
                scaled_offset(*x, left, scale),
                scaled_offset(*y, top, scale),
            )
        })
        .collect()
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scaled_offset(position: i32, start: i32, scale: f64) -> u32 {
    ((f64::from(position) - f64::from(start)) * scale).round() as u32
}

fn side_by_side(placements: &[Placement]) -> Vec<(u32, u32)> {
    placements
        .iter()
        .scan(0u32, |left, placement| {
            let origin = (*left, 0);

            *left = left.saturating_add(placement.native.width);
            Some(origin)
        })
        .collect()
}

const fn even(length: u32) -> u32 {
    length.saturating_add(length & 1)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    const QHD: Resolution = Resolution::new(2560, 1440);
    const FHD: Resolution = Resolution::new(1920, 1080);

    fn entry(size: Resolution, position: Option<(i32, i32)>, id: &str) -> DisplayEntry {
        DisplayEntry {
            size: Some(size),
            position,
            mapping_id: Some(id.to_owned()),
        }
    }

    fn two_displays(initial: InitialDisplay) -> DisplaySet {
        DisplaySet::new(
            vec![
                entry(QHD, Some((0, 0)), "left"),
                entry(FHD, Some((2560, 180)), "right"),
            ],
            initial,
        )
    }

    fn placed(position: Option<(i32, i32)>, logical: Resolution, native: Resolution) -> Placement {
        Placement {
            position,
            logical: Some(logical),
            native,
        }
    }

    #[test]
    fn the_initial_selection_follows_the_config_and_the_display_count() {
        let first = two_displays(InitialDisplay::First);
        let all = two_displays(InitialDisplay::All);
        let lone = DisplaySet::new(vec![entry(FHD, None, "only")], InitialDisplay::All);

        assert_eq!(first.selection(), DisplaySelection::One(0));
        assert_eq!(all.selection(), DisplaySelection::All);
        assert_eq!(lone.selection(), DisplaySelection::One(0));
        assert!(!lone.is_multiple());
    }

    #[test]
    fn a_selection_is_validated_before_it_switches() {
        let displays = two_displays(InitialDisplay::First);
        let lone = DisplaySet::new(vec![entry(FHD, None, "only")], InitialDisplay::First);

        let switched = displays.select(DisplaySelection::One(1)).unwrap();
        let again = displays.select(DisplaySelection::One(1)).unwrap();
        let out_of_range = displays.select(DisplaySelection::One(2));
        let lone_all = lone.select(DisplaySelection::All);

        assert!(switched);
        assert!(!again);
        assert!(matches!(
            out_of_range,
            Err(HostError::DisplayOutOfRange { index: 2, count: 2 })
        ));
        assert!(matches!(
            lone_all,
            Err(HostError::CompositeNeedsDisplays { count: 1 })
        ));
        assert_eq!(displays.selection(), DisplaySelection::One(1));
        assert_eq!(lone.selection(), DisplaySelection::One(0));
    }

    #[test]
    fn cycling_visits_every_display_then_all() {
        let displays = two_displays(InitialDisplay::First);
        let mut visited = Vec::new();

        for _ in 0..4 {
            let next = displays.selection().next(displays.count());

            displays.select(next).unwrap();
            visited.push(displays.selection());
        }

        assert_eq!(
            visited,
            [
                DisplaySelection::One(1),
                DisplaySelection::All,
                DisplaySelection::One(0),
                DisplaySelection::One(1),
            ]
        );
    }

    #[test]
    fn listeners_hear_the_current_selection_and_every_change_and_the_signal_wakes() {
        let displays = two_displays(InitialDisplay::First);
        let heard = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(AtomicUsize::new(0));

        displays.follow({
            let heard = Arc::clone(&heard);
            let calls = Arc::clone(&calls);
            move |selection| {
                heard.lock().push(selection);
                calls.fetch_add(1, Ordering::Relaxed);
            }
        });

        let idle = displays.signal().wait(std::time::Duration::ZERO);

        displays.select(DisplaySelection::All).unwrap();
        displays.select(DisplaySelection::All).unwrap();

        let woken = displays.signal().wait(std::time::Duration::ZERO);

        assert_eq!(
            *heard.lock(),
            [DisplaySelection::One(0), DisplaySelection::All]
        );
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(!idle);
        assert!(woken);
    }

    #[test]
    fn the_list_prefers_observed_sizes_and_waits_for_every_size() {
        let displays = two_displays(InitialDisplay::First);
        let unsized_display = DisplaySet::new(
            vec![
                entry(QHD, Some((0, 0)), "left"),
                DisplayEntry {
                    size: None,
                    position: None,
                    mapping_id: None,
                },
            ],
            InitialDisplay::First,
        );
        let lone = DisplaySet::new(vec![entry(FHD, None, "only")], InitialDisplay::First);

        displays.observe(0, Resolution::new(3840, 2160));

        let list = displays.list().unwrap();
        let waiting = unsized_display.list();

        unsized_display.observe(1, FHD);

        assert_eq!(list.displays()[0].resolution, Resolution::new(3840, 2160));
        assert_eq!(list.displays()[1].position, Some((2560, 180)));
        assert_eq!(list.active(), DisplaySelection::One(0));
        assert_eq!(waiting, None);
        assert_eq!(unsized_display.list().unwrap().displays()[1].position, None);
        assert_eq!(lone.list(), None);
    }

    #[test]
    fn displays_are_laid_out_as_the_compositor_arranges_them() {
        let layout = lay_out(&[
            placed(Some((0, 0)), QHD, QHD),
            placed(Some((2560, 180)), FHD, FHD),
        ]);

        assert_eq!(layout.origins, [(0, 0), (2560, 180)]);
        assert_eq!(layout.canvas, Resolution::new(4480, 1440));
    }

    #[test]
    fn negative_positions_move_the_layout_to_the_canvas_origin() {
        let layout = lay_out(&[
            placed(Some((0, 0)), QHD, QHD),
            placed(Some((-1920, -1080)), FHD, FHD),
        ]);

        assert_eq!(layout.origins, [(1920, 1080), (0, 0)]);
        assert_eq!(layout.canvas, Resolution::new(4480, 2520));
    }

    #[test]
    fn a_scaled_output_spreads_the_layout_by_the_largest_scale() {
        let layout = lay_out(&[
            placed(
                Some((0, 0)),
                Resolution::new(1920, 1080),
                Resolution::new(3840, 2160),
            ),
            placed(Some((1920, 0)), FHD, FHD),
        ]);

        assert_eq!(layout.origins, [(0, 0), (3840, 0)]);
        assert_eq!(layout.canvas, Resolution::new(5760, 2160));
    }

    #[test]
    fn without_every_position_displays_go_left_to_right_top_aligned() {
        let layout = lay_out(&[
            placed(Some((0, 0)), QHD, QHD),
            placed(None, FHD, FHD),
            placed(
                None,
                Resolution::new(1281, 1023),
                Resolution::new(1281, 1023),
            ),
        ]);

        assert_eq!(layout.origins, [(0, 0), (2560, 0), (4480, 0)]);
        assert_eq!(layout.canvas, Resolution::new(5762, 1440));
    }

    #[test]
    fn an_odd_canvas_is_rounded_up_to_even() {
        let layout = lay_out(&[
            placed(Some((0, 0)), Resolution::new(5, 3), Resolution::new(5, 3)),
            placed(Some((5, 0)), Resolution::new(2, 2), Resolution::new(2, 2)),
        ]);

        assert_eq!(layout.canvas, Resolution::new(8, 4));
    }

    #[test]
    fn active_displays_follow_the_selection() {
        assert_eq!(active(DisplaySelection::One(1), 3), [1]);
        assert_eq!(active(DisplaySelection::All, 3), [0, 1, 2]);
        assert_eq!(active(DisplaySelection::One(5), 2), [1]);
    }
}
