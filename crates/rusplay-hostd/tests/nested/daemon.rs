use std::{
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, Read},
    net::SocketAddr,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::Arc,
    thread,
    time::{Duration, SystemTime},
};

use parking_lot::Mutex;
use rustix::process::{Pid, Signal, kill_process};

use super::stack::{Stack, wait_for};

const STOP_GRACE: Duration = Duration::from_secs(5);
const INTERVAL_PHASE: &str = r#""phase":"interval""#;
const FINAL_PHASE: &str = r#""phase":"final""#;

type Lines = Arc<Mutex<Vec<String>>>;

#[derive(Clone, Debug)]
pub struct HostRecord {
    pub at: SystemTime,
    line: String,
}

impl HostRecord {
    fn parse(line: &str) -> Self {
        let mut record = Self {
            at: SystemTime::UNIX_EPOCH,
            line: line.to_owned(),
        };

        record.at += Duration::from_millis(record.counter("unix_ms"));
        record
    }

    pub fn counter(&self, name: &str) -> u64 {
        self.line
            .split(&format!("\"{name}\":"))
            .nth(1)
            .and_then(|rest| rest.split([',', '}']).next())
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("no {name} in {:?}", self.line))
    }
}

pub struct Daemon {
    child: Child,
    lines: Lines,
    records: Lines,
    environment: Vec<(OsString, Option<OsString>)>,
    config: PathBuf,
}

pub struct DaemonOptions {
    pub codec: &'static str,
    pub backend: &'static str,
    pub extra: String,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            codec: "av1",
            backend: "svt-av1",
            extra: String::new(),
        }
    }
}

impl Daemon {
    pub fn config_path(stack: &Stack) -> PathBuf {
        stack.path("host.toml")
    }

    pub fn pin_path(stack: &Stack) -> PathBuf {
        stack.path("pin")
    }

    fn control_socket_in_a_directory_the_daemon_creates(stack: &Stack) -> PathBuf {
        stack.path("control").join("control.sock")
    }

    pub fn write_config(stack: &Stack, options: &DaemonOptions) -> PathBuf {
        let text = format!(
            r#"[video]
codec = "{codec}"
bitrate_kbps = 20000

[video.pixel_format]
chroma = "4:2:0"
depth = "eight"

[video.encoder]
backend = "{backend}"

[network]
bind_address = "127.0.0.1"
port = 0
discovery_port = 47811
stats_log_interval_ms = 1000
stats_json = true

[peers]
write_pin_file = true
pin_file = "{pin}"
host_file = "{peers}"
control_socket_path = "{control}"

[input]
accept_remote = false
gamepads = false

[capture]
source = "virtual"
restore_token_file = "{token}"

{extra}
"#,
            codec = options.codec,
            backend = options.backend,
            pin = Self::pin_path(stack).display(),
            peers = stack.path("peers-host.toml").display(),
            control = Self::control_socket_in_a_directory_the_daemon_creates(stack).display(),
            token = stack.path("restore-token").display(),
            extra = options.extra,
        );
        let path = Self::config_path(stack);

        std::fs::write(&path, text).unwrap();

        path
    }

    pub fn start(stack: &Stack, config: PathBuf) -> Self {
        let mut command = stack.command(env!("CARGO_BIN_EXE_rusplay-hostd"));

        let mut child = command
            .arg("--config")
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();

        let lines = follow(child.stderr.take().unwrap());
        let records = follow(child.stdout.take().unwrap());

        let environment = command
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.map(OsStr::to_owned)))
            .collect();

        Self {
            child,
            lines,
            records,
            environment,
            config,
        }
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().clone()
    }

    pub fn intervals(&self) -> Vec<HostRecord> {
        self.records_of(INTERVAL_PHASE)
    }

    pub fn final_record(&self, within: Duration) -> Option<HostRecord> {
        wait_for(within, || !self.records_of(FINAL_PHASE).is_empty());
        self.records_of(FINAL_PHASE).pop()
    }

    fn records_of(&self, phase: &str) -> Vec<HostRecord> {
        self.records
            .lock()
            .iter()
            .filter(|line| line.contains(phase))
            .map(|line| HostRecord::parse(line))
            .collect()
    }

    pub fn find(&self, needle: &str) -> Option<String> {
        self.lines
            .lock()
            .iter()
            .find(|line| line.contains(needle))
            .cloned()
    }

    pub fn count(&self, needle: &str) -> usize {
        self.lines
            .lock()
            .iter()
            .filter(|line| line.contains(needle))
            .count()
    }

    pub fn wait_for_line(&self, needle: &str, within: Duration) -> Option<String> {
        wait_for(within, || self.find(needle).is_some());
        self.find(needle)
    }

    pub fn address(&self, within: Duration) -> Option<SocketAddr> {
        let line = self.wait_for_line("listening on ", within)?;
        line.rsplit("listening on ").next()?.trim().parse().ok()
    }

    pub fn control(&self, arguments: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rusplay-hostd"));

        for (key, value) in &self.environment {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
        command
            .arg("--config")
            .arg(&self.config)
            .args(arguments)
            .output()
            .unwrap()
    }

    pub fn stop(&mut self) {
        if let Some(pid) = i32::try_from(self.child.id()).ok().and_then(Pid::from_raw) {
            kill_process(pid, Signal::TERM).ok();
        }

        if !wait_for(STOP_GRACE, || self.child.try_wait().unwrap().is_some()) {
            self.child.kill().ok();
        }

        self.child.wait().ok();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

fn follow(output: impl Read + Send + 'static) -> Lines {
    let lines = Lines::default();

    thread::spawn({
        let lines = Arc::clone(&lines);
        move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                lines.lock().push(line);
            }
        }
    });

    lines
}
