#![cfg(target_os = "linux")]

#[path = "../src/hardware.rs"]
mod hardware;
mod kwin;
mod vulkan;
mod window;

use std::{
    ffi::OsStr,
    time::{Duration, Instant},
};

use ash::{khr, vk};
use kwin::Kwin;
use rusplay_capture::{
    DRM_FORMAT_MOD_LINEAR, DrmFourcc, FormatModifiers, GameCapture, GameOptions, GameSocketAddress,
    PassThroughColor,
};
use rusplay_core::HdrLevels;
use rusplay_scale::DmaBufFormat;
use vulkan::{Presenter, layer_library, load_layer};
use window::Window;

const EXTENT: vk::Extent2D = vk::Extent2D {
    width: 1280,
    height: 720,
};
const DEADLINE: Duration = Duration::from_secs(10);
const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

fn open_wayland(window: &Window) -> Option<Presenter> {
    let info = vk::WaylandSurfaceCreateInfoKHR::default()
        .display(window.display_ptr())
        .surface(window.surface_ptr());

    unsafe {
        Presenter::open(
            khr::wayland_surface::NAME,
            |entry, instance| {
                khr::wayland_surface::Instance::new(entry, instance)
                    .create_wayland_surface(&info, None)
            },
            vk::SurfaceFormatKHR {
                format: vk::Format::B8G8R8A8_UNORM,
                color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR,
            },
            EXTENT,
        )
    }
    .ok()
}

fn present_until_on(
    presenter: &Presenter,
    mut pumped: Option<&mut Window>,
    capture: &mut GameCapture,
    wanted: Option<(i32, i32)>,
) -> Vec<Option<(i32, i32)>> {
    let started = Instant::now();
    let mut seen = Vec::new();

    while seen.last() != Some(&wanted) && started.elapsed() < DEADLINE {
        unsafe { presenter.present(GREEN) };

        if let Some(window) = &mut pumped {
            window.settle();
        }

        if let Some(game) = capture
            .next_frame_timeout(Duration::from_millis(20))
            .unwrap()
            && seen.last() != Some(&game.output)
        {
            seen.push(game.output);
        }
    }

    seen
}

#[test]
fn a_fullscreen_window_is_captured_with_the_output_kwin_shows_it_on() {
    let Some(library) = layer_library() else {
        hardware::missing("the built layer library");
        return;
    };
    let Some(kwin) = hardware::require(
        Kwin::start(2, EXTENT.width, EXTENT.height),
        "a nested kwin_wayland",
    ) else {
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let socket = format!("@rusplay-vklayer-placement-{}", std::process::id());

    load_layer(directory.path(), &library, &socket);

    let mut capture = GameCapture::listen(GameOptions {
        socket: GameSocketAddress::from_setting(OsStr::new(&socket)),
        hdr: HdrLevels::default(),
        fence_timeout: Duration::from_secs(1),
        formats: vec![FormatModifiers::new(
            DrmFourcc(DmaBufFormat::Xrgb8888.fourcc()),
            vec![DRM_FORMAT_MOD_LINEAR],
        )],
        pass_through: PassThroughColor::Wine,
    })
    .unwrap();

    let mut window = Window::open(kwin.connect());

    let positions = window.output_positions();

    assert_eq!(positions.len(), 2);
    assert_ne!(positions[0], positions[1]);

    for (first, second) in [(0, 1), (1, 0)] {
        window.fullscreen_on(first);

        let Some(presenter) = open_wayland(&window) else {
            hardware::missing("a Vulkan GPU that presents to Wayland");
            return;
        };

        let opened = present_until_on(&presenter, None, &mut capture, Some(positions[first]));

        window.fullscreen_on(second);

        let moved = present_until_on(
            &presenter,
            Some(&mut window),
            &mut capture,
            Some(positions[second]),
        );

        drop(presenter);
        window.settle();

        assert_eq!(opened, [Some(positions[first])]);
        assert_eq!(moved, [Some(positions[first]), Some(positions[second])]);
        assert_eq!(window.foreign_outputs(), 0);
    }
}
