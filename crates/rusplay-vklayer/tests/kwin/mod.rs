use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, Signal, kill_process_group};
use tempfile::TempDir;

const SOCKET: &str = "rusplay-placement";
const STARTUP: Duration = Duration::from_secs(20);
const TERMINATION: Duration = Duration::from_millis(200);

pub struct Kwin {
    directory: TempDir,
    session: Child,
}

impl Kwin {
    pub fn start(outputs: u32, width: u32, height: u32) -> Option<Self> {
        let directory = tempfile::Builder::new().prefix("rpk").tempdir().unwrap();
        let mut command = Command::new("dbus-run-session");

        for (variable, name) in [
            ("XDG_RUNTIME_DIR", "run"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
        ] {
            let path = directory.path().join(name);

            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            command.env(variable, path);
        }

        for variable in [
            "DBUS_SESSION_BUS_ADDRESS",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "WAYLAND_SOCKET",
        ] {
            command.env_remove(variable);
        }

        let spawned = command
            .args(["--", "kwin_wayland", "--virtual", "--socket", SOCKET])
            .args(["--output-count", &outputs.to_string()])
            .args(["--width", &width.to_string()])
            .args(["--height", &height.to_string()])
            .args([
                "--no-lockscreen",
                "--no-global-shortcuts",
                "--no-kactivities",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
        let mut kwin = Self {
            directory,
            session: spawned.ok()?,
        };
        let deadline = Instant::now() + STARTUP;

        while UnixStream::connect(kwin.socket()).is_err() {
            if Instant::now() >= deadline || !matches!(kwin.session.try_wait(), Ok(None)) {
                return None;
            }

            thread::sleep(Duration::from_millis(50));
        }

        Some(kwin)
    }

    fn socket(&self) -> std::path::PathBuf {
        self.directory.path().join("run").join(SOCKET)
    }

    pub fn connect(&self) -> UnixStream {
        UnixStream::connect(self.socket()).unwrap()
    }
}

impl Drop for Kwin {
    fn drop(&mut self) {
        if let Some(group) = i32::try_from(self.session.id())
            .ok()
            .and_then(Pid::from_raw)
        {
            kill_process_group(group, Signal::TERM).ok();
            thread::sleep(TERMINATION);
            kill_process_group(group, Signal::KILL).ok();
        }

        self.session.wait().ok();
    }
}
