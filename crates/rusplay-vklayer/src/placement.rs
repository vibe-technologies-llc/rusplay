use std::{
    ffi::c_void,
    time::{Duration, Instant},
};

use ash::vk;
use parking_lot::Mutex;
use rusplay_gamecap::{OutputPosition, wait_any};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    protocol::{
        wl_compositor::WlCompositor,
        wl_registry::{self, WlRegistry},
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::{self, WlSurface},
    },
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

const LOCATE_WAIT: Duration = Duration::from_millis(500);
const SINGLE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Location {
    Locating,
    Unknown,
    On(OutputPosition),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
    NotOnOneOutput,
    PositionPending,
    On(OutputPosition),
}

#[derive(Clone, Copy, Debug, Default)]
struct Search {
    began: Option<Instant>,
    settled: bool,
    last: Option<OutputPosition>,
}

impl Search {
    fn conclude(&mut self, now: Instant, reading: Reading) -> Location {
        let began = *self.began.get_or_insert(now);

        self.last = match reading {
            Reading::NotOnOneOutput => None,
            Reading::PositionPending => self.last,
            Reading::On(position) => Some(position),
        };
        self.settled |= self.last.is_some() || now.saturating_duration_since(began) >= LOCATE_WAIT;

        match self.last {
            Some(position) => Location::On(position),
            None if self.settled => Location::Unknown,
            None => Location::Locating,
        }
    }
}

struct WatchedSurface {
    handle: vk::SurfaceKHR,
    display: usize,
    surface: usize,
    search: Search,
}

struct Watched {
    surfaces: Vec<WatchedSurface>,
    displays: Vec<DisplayWatch>,
}

static WATCHED: Mutex<Watched> = Mutex::new(Watched {
    surfaces: Vec::new(),
    displays: Vec::new(),
});

pub(crate) fn watch(handle: vk::SurfaceKHR, display: *mut c_void, surface: *mut c_void) {
    if display.is_null() || surface.is_null() {
        return;
    }

    WATCHED.lock().surfaces.push(WatchedSurface {
        handle,
        display: display.addr(),
        surface: surface.addr(),
        search: Search::default(),
    });
}

pub(crate) fn locate(handle: vk::SurfaceKHR) -> Location {
    let mut watched = WATCHED.lock();

    let Watched { surfaces, displays } = &mut *watched;

    let Some(found) = surfaces
        .iter_mut()
        .find(|candidate| candidate.handle == handle)
    else {
        return Location::Unknown;
    };

    let index = displays
        .iter()
        .position(|watch| watch.display == found.display)
        .or_else(|| {
            displays.push(unsafe { DisplayWatch::open(found.display) }?);
            displays.len().checked_sub(1)
        });

    let Some(watch) = index.and_then(|index| displays.get_mut(index)) else {
        return Location::Unknown;
    };

    if !found.search.settled {
        watch.read_what_arrived();
    }

    let reading = watch.read_position(handle, found.surface);
    let location = found.search.conclude(Instant::now(), reading);

    if location == Location::Locating {
        let _ = watch.connection.flush();
    }

    location
}

pub(crate) fn forget(handle: vk::SurfaceKHR) {
    let mut watched = WATCHED.lock();

    let Some(index) = watched
        .surfaces
        .iter()
        .position(|candidate| candidate.handle == handle)
    else {
        return;
    };
    let display = watched.surfaces.swap_remove(index).display;

    let last = !watched
        .surfaces
        .iter()
        .any(|candidate| candidate.display == display);

    if let Some(watch) = watched
        .displays
        .iter_mut()
        .find(|watch| watch.display == display)
    {
        watch.state.withdraw(handle);

        let _ = watch.connection.flush();
    }

    if last {
        watched.displays.retain(|watch| watch.display != display);
    }
}

struct DisplayWatch {
    display: usize,
    state: OutputState,
    queue: EventQueue<OutputState>,
    connection: Connection,
}

impl DisplayWatch {
    unsafe fn open(display: usize) -> Option<Self> {
        if !wayland_sys::client::is_lib_available() {
            return None;
        }

        let backend = unsafe { Backend::from_foreign_display(display as *mut _) };
        let connection = Connection::from_backend(backend);
        let queue = connection.new_event_queue();

        connection.display().get_registry(&queue.handle(), ());

        Some(Self {
            display,
            state: OutputState::default(),
            queue,
            connection,
        })
    }

    fn read_what_arrived(&self) {
        let Some(reading) = self.connection.prepare_read() else {
            return;
        };

        if wait_any(&[reading.connection_fd()], Duration::ZERO).is_ok_and(|ready| ready[0]) {
            let _ = reading.read();
        }
    }

    fn read_position(&mut self, handle: vk::SurfaceKHR, surface: usize) -> Reading {
        let _ = self.queue.dispatch_pending(&mut self.state);

        if !self.state.has_probe(handle) {
            self.probe(handle, surface);
        }

        self.state.reading(handle)
    }

    fn probe(&mut self, handle: vk::SurfaceKHR, surface: usize) -> Option<()> {
        self.state.places.as_ref()?;

        let compositor = self.state.compositor.as_ref()?;
        let subcompositor = self.state.subcompositor.as_ref()?;
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface as *mut _) }.ok()?;
        let parent = WlSurface::from_id(&self.connection, id).ok()?;

        let queue = self.queue.handle();
        let child = compositor.create_surface(&queue, handle);

        let role = subcompositor.get_subsurface(&child, &parent, &queue, ());

        self.state.probes.push(Probe {
            handle,
            child,
            role,
            entered: Vec::new(),
        });
        Some(())
    }
}

struct Entered {
    output: ObjectId,
    place: ZxdgOutputV1,
    position: Option<OutputPosition>,
}

impl Entered {
    fn dismiss(&self) {
        if self.position.is_some() {
            self.place.destroy();
        }
    }
}

struct Probe {
    handle: vk::SurfaceKHR,
    child: WlSurface,
    role: WlSubsurface,
    entered: Vec<Entered>,
}

impl Probe {
    fn leave(&mut self, output: &ObjectId) {
        for left in self
            .entered
            .extract_if(.., |entered| output.is_null() || entered.output == *output)
        {
            left.dismiss();
        }
    }
}

#[derive(Default)]
struct OutputState {
    compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    places: Option<ZxdgOutputManagerV1>,
    probes: Vec<Probe>,
}

impl OutputState {
    fn has_probe(&self, handle: vk::SurfaceKHR) -> bool {
        self.probes.iter().any(|probe| probe.handle == handle)
    }

    fn reading(&self, handle: vk::SurfaceKHR) -> Reading {
        self.probes
            .iter()
            .find(|probe| probe.handle == handle)
            .map_or(Reading::NotOnOneOutput, |probe| {
                read_entered(probe.entered.iter().map(|entered| entered.position))
            })
    }

    fn withdraw(&mut self, handle: vk::SurfaceKHR) {
        for probe in self.probes.extract_if(.., |probe| probe.handle == handle) {
            for entered in &probe.entered {
                entered.dismiss();
            }

            probe.role.destroy();
            probe.child.destroy();
        }
    }
}

fn read_entered(entered: impl IntoIterator<Item = Option<OutputPosition>>) -> Reading {
    entered
        .into_iter()
        .map(|position| position.map_or(Reading::PositionPending, Reading::On))
        .reduce(|first, second| match (first, second) {
            (Reading::PositionPending, _) | (_, Reading::PositionPending) => {
                Reading::PositionPending
            }

            _ if first == second => first,
            _ => Reading::NotOnOneOutput,
        })
        .unwrap_or(Reading::NotOnOneOutput)
}

impl Dispatch<WlRegistry, ()> for OutputState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _connection: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };

        match interface.as_str() {
            "wl_compositor" => {
                state.compositor = Some(registry.bind(name, SINGLE_VERSION, queue, ()));
            }

            "wl_subcompositor" => {
                state.subcompositor = Some(registry.bind(name, SINGLE_VERSION, queue, ()));
            }

            "zxdg_output_manager_v1" => {
                state.places = Some(registry.bind(name, SINGLE_VERSION, queue, ()));
            }

            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, ()> for OutputState {
    fn event(
        state: &mut Self,
        place: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        (): &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        if let zxdg_output_v1::Event::LogicalPosition { x, y } = event
            && let Some(entered) = state
                .probes
                .iter_mut()
                .flat_map(|probe| &mut probe.entered)
                .find(|entered| entered.place == *place)
        {
            entered.position = Some(OutputPosition { x, y });
        }
    }
}

impl Dispatch<WlSurface, vk::SurfaceKHR> for OutputState {
    fn event(
        state: &mut Self,
        _surface: &WlSurface,
        event: wl_surface::Event,
        handle: &vk::SurfaceKHR,
        _connection: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let Some(places) = &state.places else {
            return;
        };
        let Some(probe) = state
            .probes
            .iter_mut()
            .find(|probe| probe.handle == *handle)
        else {
            return;
        };

        match event {
            wl_surface::Event::Enter { output } if output.id().is_null() => {}

            wl_surface::Event::Enter { output } => {
                let place = places.get_xdg_output(&output, queue, ());

                probe.leave(&output.id());
                probe.entered.push(Entered {
                    output: output.id(),
                    place,
                    position: None,
                });
            }

            wl_surface::Event::Leave { output } => probe.leave(&output.id()),
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(OutputState: ignore WlCompositor);
wayland_client::delegate_noop!(OutputState: ignore WlSubcompositor);
wayland_client::delegate_noop!(OutputState: ignore WlSubsurface);
wayland_client::delegate_noop!(OutputState: ignore ZxdgOutputManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: OutputPosition = OutputPosition { x: 0, y: 0 };
    const RIGHT: OutputPosition = OutputPosition { x: 2560, y: 180 };

    #[test]
    fn a_surface_is_on_an_output_only_when_it_is_on_no_other() {
        assert_eq!(read_entered([Some(RIGHT)]), Reading::On(RIGHT));
        assert_eq!(
            read_entered([Some(LEFT), Some(RIGHT)]),
            Reading::NotOnOneOutput
        );
        assert_eq!(read_entered([]), Reading::NotOnOneOutput);
    }

    #[test]
    fn an_output_the_game_bound_twice_is_still_one_output() {
        assert_eq!(read_entered([Some(RIGHT), Some(RIGHT)]), Reading::On(RIGHT));
    }

    #[test]
    fn a_position_on_its_way_is_waited_for() {
        assert_eq!(read_entered([None]), Reading::PositionPending);
        assert_eq!(read_entered([Some(LEFT), None]), Reading::PositionPending);
    }

    #[test]
    fn a_search_gives_up_after_its_wait_and_never_waits_again() {
        let start = Instant::now();
        let mut search = Search::default();

        let first = search.conclude(start, Reading::NotOnOneOutput);
        let still = search.conclude(start + LOCATE_WAIT / 2, Reading::PositionPending);
        let given_up = search.conclude(start + LOCATE_WAIT, Reading::NotOnOneOutput);
        let found_late = search.conclude(start + LOCATE_WAIT * 2, Reading::On(LEFT));

        assert_eq!(first, Location::Locating);
        assert_eq!(still, Location::Locating);
        assert_eq!(given_up, Location::Unknown);
        assert_eq!(found_late, Location::On(LEFT));
    }

    #[test]
    fn a_located_surface_that_spans_outputs_is_unknown_without_a_new_wait() {
        let start = Instant::now();
        let mut search = Search::default();

        let found = search.conclude(start, Reading::On(RIGHT));
        let spanning = search.conclude(start, Reading::NotOnOneOutput);

        assert_eq!(found, Location::On(RIGHT));
        assert_eq!(spanning, Location::Unknown);
    }

    #[test]
    fn a_moving_surface_keeps_its_output_until_the_new_one_is_known() {
        let start = Instant::now();
        let mut search = Search::default();

        search.conclude(start, Reading::On(LEFT));

        let moving = search.conclude(start, Reading::PositionPending);
        let moved = search.conclude(start, Reading::On(RIGHT));

        assert_eq!(moving, Location::On(LEFT));
        assert_eq!(moved, Location::On(RIGHT));
    }

    #[test]
    fn a_surface_that_was_never_watched_is_unknown() {
        assert_eq!(locate(vk::SurfaceKHR::null()), Location::Unknown);
    }
}
