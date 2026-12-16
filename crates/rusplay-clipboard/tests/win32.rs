#![cfg(all(feature = "win32", windows))]

use std::{
    thread,
    time::{Duration, Instant},
};

use rusplay_clipboard::{BackendKind, ClipboardBackend, Win32Clipboard, Win32ClipboardOptions};

const WAIT: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(600);
const MAX_BYTES: usize = 64;

fn open(watch: bool) -> Win32Clipboard {
    Win32Clipboard::open(Win32ClipboardOptions {
        max_bytes: MAX_BYTES,
        watch,
    })
    .unwrap()
}

fn next_change(backend: &mut Win32Clipboard, within: Duration) -> Option<String> {
    let deadline = Instant::now() + within;

    while Instant::now() < deadline {
        if let Some(text) = backend.poll_change().unwrap() {
            return Some(text);
        }

        thread::sleep(Duration::from_millis(10));
    }

    None
}

#[test]
#[ignore = "writes the system clipboard"]
fn text_crosses_between_two_listeners_without_echo() {
    let mut writer = open(true);
    let mut watcher = open(true);

    assert_eq!(writer.kind(), BackendKind::Win32);

    writer.set_text("first line\nsecond ✓").unwrap();

    assert_eq!(
        next_change(&mut watcher, WAIT).as_deref(),
        Some("first line\nsecond ✓")
    );
    assert_eq!(next_change(&mut writer, QUIET), None);

    writer.set_text(&"x".repeat(MAX_BYTES + 1)).unwrap();

    assert_eq!(next_change(&mut watcher, QUIET), None);

    watcher.set_text("back").unwrap();

    assert_eq!(next_change(&mut writer, WAIT).as_deref(), Some("back"));
    assert_eq!(next_change(&mut watcher, QUIET), None);
}

#[test]
fn a_listener_that_does_not_watch_reports_nothing() {
    let mut quiet = open(false);

    assert_eq!(quiet.kind(), BackendKind::Win32);
    assert_eq!(next_change(&mut quiet, QUIET), None);
}
