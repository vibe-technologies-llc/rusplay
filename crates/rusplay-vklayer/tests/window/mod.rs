use std::{ffi::c_void, os::unix::net::UnixStream};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
    protocol::{
        wl_compositor::WlCompositor,
        wl_output::{self, WlOutput},
        wl_registry::{self, WlRegistry},
        wl_surface::{self, WlSurface},
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};

#[derive(Default)]
struct State {
    compositor: Option<WlCompositor>,
    base: Option<XdgWmBase>,
    outputs: Vec<(WlOutput, (i32, i32))>,
    configured: bool,
    foreign_outputs: usize,
}

pub struct Window {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    surface: WlSurface,
    toplevel: XdgToplevel,
}

impl Window {
    pub fn open(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue();
        let mut state = State::default();
        let handle = queue.handle();

        connection.display().get_registry(&handle, ());
        queue.roundtrip(&mut state).unwrap();
        queue.roundtrip(&mut state).unwrap();

        let surface = state
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&handle, ());
        let shell = state
            .base
            .as_ref()
            .unwrap()
            .get_xdg_surface(&surface, &handle, ());
        let toplevel = shell.get_toplevel(&handle, ());

        Self {
            connection,
            queue,
            state,
            surface,
            toplevel,
        }
    }

    pub fn output_positions(&self) -> Vec<(i32, i32)> {
        self.state
            .outputs
            .iter()
            .map(|(_, position)| *position)
            .collect()
    }

    pub fn fullscreen_on(&mut self, output: usize) {
        self.toplevel.unset_fullscreen();
        self.settle();
        self.state.configured = false;
        self.toplevel
            .set_fullscreen(Some(&self.state.outputs[output].0));
        self.surface.commit();

        while !self.state.configured {
            self.queue.blocking_dispatch(&mut self.state).unwrap();
        }
    }

    pub fn settle(&mut self) {
        self.queue.roundtrip(&mut self.state).unwrap();
    }

    pub fn foreign_outputs(&self) -> usize {
        self.state.foreign_outputs
    }

    pub fn display_ptr(&self) -> *mut c_void {
        self.connection.backend().display_ptr().cast()
    }

    pub fn surface_ptr(&self) -> *mut c_void {
        self.surface.id().as_ptr().cast()
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };

        match interface.as_str() {
            "wl_compositor" => state.compositor = Some(registry.bind(name, 4, queue, ())),
            "xdg_wm_base" => state.base = Some(registry.bind(name, 1, queue, ())),

            "wl_output" => state
                .outputs
                .push((registry.bind(name, 3, queue, ()), (0, 0))),

            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Geometry { x, y, .. } = event
            && let Some(known) = state
                .outputs
                .iter_mut()
                .find(|(candidate, _)| candidate == output)
        {
            known.1 = (x, y);
        }
    }
}

impl Dispatch<WlSurface, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlSurface,
        event: wl_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::Enter { output } = event
            && !state
                .outputs
                .iter()
                .any(|(candidate, _)| *candidate == output)
        {
            state.foreign_outputs += 1;
        }
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: ignore XdgToplevel);
