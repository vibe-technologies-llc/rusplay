#![recursion_limit = "256"]

mod app;
mod chrome;
mod cli;
mod clipboard;
#[cfg(all(test, target_os = "linux"))]
mod gallery;
#[cfg(any(target_os = "linux", windows))]
mod host_page;
#[cfg(any(target_os = "linux", windows))]
mod hosting;
mod hosts;
mod notice;
mod session;
mod settings;
mod stats;
mod stream;
mod theme;
mod units;
mod widgets;

use std::{env, process::ExitCode};

use gpui::{App, Bounds, WindowBounds, WindowDecorations, WindowOptions, prelude::*, px, size};
use gpui_platform::application;
use rusplay_config::ConfigEnvironment;

use crate::{
    app::RusplayApp,
    cli::{CliError, Command, HELP, Launch, VERSION},
};

const WINDOW_WIDTH: f32 = 1100.0;
const WINDOW_HEIGHT: f32 = 760.0;
const WINDOW_MIN_WIDTH: f32 = 820.0;
const WINDOW_MIN_HEIGHT: f32 = 560.0;
const WINDOW_TITLE: &str = "Rusplay";

const USAGE_EXIT_CODE: u8 = 2;

#[cfg(target_os = "linux")]
const WINDOW_DECORATIONS: WindowDecorations = WindowDecorations::Client;
#[cfg(not(target_os = "linux"))]
const WINDOW_DECORATIONS: WindowDecorations = WindowDecorations::Server;

#[cfg(windows)]
const GPUI_DIRECT_COMPOSITION_SWITCH: &str = "GPUI_DISABLE_DIRECT_COMPOSITION";

fn main() -> ExitCode {
    match cli::parse(env::args_os().skip(1)) {
        Ok(Command::Run(launch)) => {
            run(launch);
            ExitCode::SUCCESS
        }

        Ok(Command::Help) => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }

        Ok(Command::Version) => {
            println!("{VERSION}");
            ExitCode::SUCCESS
        }

        Err(error) => {
            report(&error);
            ExitCode::from(USAGE_EXIT_CODE)
        }
    }
}

fn report(error: &CliError) {
    eprintln!("rusplay: {error}");
    eprintln!("try rusplay --help");
}

#[cfg(windows)]
fn let_child_windows_draw_above_gpui() {
    if env::var_os(GPUI_DIRECT_COMPOSITION_SWITCH).is_none() {
        unsafe { env::set_var(GPUI_DIRECT_COMPOSITION_SWITCH, "1") };
    }
}

fn run(launch: Launch) {
    #[cfg(windows)]
    let_child_windows_draw_above_gpui();

    application().run(move |cx: &mut App| {
        theme::load_fonts(cx);
        app::bind_keys(cx);
        widgets::text_field::bind_keys(cx);

        let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(WINDOW_TITLE.into()),
                ..gpui::TitlebarOptions::default()
            }),
            window_min_size: Some(size(px(WINDOW_MIN_WIDTH), px(WINDOW_MIN_HEIGHT))),
            app_id: Some("rusplay".to_owned()),
            window_decorations: Some(WINDOW_DECORATIONS),
            ..WindowOptions::default()
        };

        let opening = cx.open_window(options, |window, cx| {
            let view =
                cx.new(|cx| RusplayApp::new(ConfigEnvironment::from_process(), launch, window, cx));

            window.focus(&gpui::Focusable::focus_handle(&view, cx), cx);
            view
        });

        cx.spawn(async move |cx| match opening.await {
            Ok(_) => cx.update(|cx| cx.activate(true)),

            Err(error) => {
                eprintln!("rusplay: could not open the window: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
