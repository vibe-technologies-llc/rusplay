#[cfg(windows)]
mod background;
#[cfg(windows)]
mod registry;

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::{env, fs, io};

use thiserror::Error;

#[cfg(windows)]
pub use self::background::detach;
#[cfg(windows)]
use self::registry::Value;
#[cfg(windows)]
use crate::cli::AutostartAction;

#[cfg(windows)]
const RUN: Value = Value {
    key: r"Software\Microsoft\Windows\CurrentVersion\Run",
    name: "rusplay-hostd",
};
#[cfg(windows)]
const STARTUP_APPROVED: Value = Value {
    key: r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
    name: "rusplay-hostd",
};

pub const BACKGROUND_FLAG: &str = "--background";
const CONFIG_FLAG: &str = "--config";
const MAX_COMMAND_UNITS: usize = 260;

#[derive(Debug, Error)]
pub enum AutostartError {
    #[error("{} is not valid unicode", .0.display())]
    PathNotUnicode(PathBuf),
    #[error(
        "the logon command is {units} characters long and Windows runs at most {MAX_COMMAND_UNITS}"
    )]
    CommandTooLong { units: usize },
    #[cfg(windows)]
    #[error("could not find the path of this executable")]
    Executable(#[source] io::Error),
    #[cfg(windows)]
    #[error("could not make {} absolute", path.display())]
    ConfigPath {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[cfg(windows)]
    #[error("could not read the registry")]
    RegistryRead(#[source] io::Error),
    #[cfg(windows)]
    #[error("could not write the registry")]
    RegistryWrite(#[source] io::Error),
    #[cfg(windows)]
    #[error("could not delete from the registry")]
    RegistryDelete(#[source] io::Error),
    #[cfg(windows)]
    #[error("no absolute runtime directory for the log, LOCALAPPDATA is unset")]
    NoRuntimeDirectory,
    #[cfg(windows)]
    #[error("could not open the log {}", path.display())]
    LogOpen {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[cfg(windows)]
    #[error("could not delete the log {}", path.display())]
    LogRemove {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[cfg(windows)]
    #[error("could not send the output to the log")]
    Redirect(#[source] io::Error),
}

pub fn command_line(executable: &Path, config: Option<&Path>) -> Result<String, AutostartError> {
    let mut line = quote(unicode(executable)?);

    line.push(' ');
    line.push_str(BACKGROUND_FLAG);

    if let Some(config) = config {
        line.push(' ');
        line.push_str(CONFIG_FLAG);
        line.push(' ');
        line.push_str(&quote(unicode(config)?));
    }

    let units = line.encode_utf16().count();

    if units > MAX_COMMAND_UNITS {
        return Err(AutostartError::CommandTooLong { units });
    }

    Ok(line)
}

fn unicode(path: &Path) -> Result<&str, AutostartError> {
    path.to_str()
        .ok_or_else(|| AutostartError::PathNotUnicode(path.to_owned()))
}

fn quote(argument: &str) -> String {
    let mut quoted = String::from('"');
    let mut backslashes = 0;

    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,

            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes + 1));
                backslashes = 0;
            }

            _ => backslashes = 0,
        }

        quoted.push(character);
    }

    quoted.extend(std::iter::repeat_n('\\', backslashes));
    quoted.push('"');
    quoted
}

#[cfg(windows)]
pub fn run(action: AutostartAction, config: Option<&Path>) -> Result<(), AutostartError> {
    match action {
        AutostartAction::Install => install(config),
        AutostartAction::Remove => remove(),
        AutostartAction::Status => status(),
    }
}

#[cfg(windows)]
pub fn absolute(config: &Path) -> Result<PathBuf, AutostartError> {
    std::path::absolute(config).map_err(|source| AutostartError::ConfigPath {
        path: config.to_owned(),
        source,
    })
}

#[cfg(windows)]
fn install(config: Option<&Path>) -> Result<(), AutostartError> {
    let executable = env::current_exe().map_err(AutostartError::Executable)?;
    let command = command_line(&executable, config)?;
    let log = background::log_path()?;

    RUN.write(&command)?;

    println!("autostart: on, starting at the next logon");
    println!("command: {command}");
    println!("log: {}", log.display());

    Ok(())
}

#[cfg(windows)]
fn remove() -> Result<(), AutostartError> {
    let log = background::log_path()?;

    RUN.delete()?;
    STARTUP_APPROVED.delete()?;

    match fs::remove_file(&log) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => {
            return Err(AutostartError::LogRemove { path: log, source });
        }

        _ => {}
    }

    println!("autostart: off");

    Ok(())
}

#[cfg(windows)]
fn status() -> Result<(), AutostartError> {
    let Some(command) = RUN.read()? else {
        println!("autostart: off");
        return Ok(());
    };
    let log = background::log_path()?;

    println!("autostart: on");
    println!("command: {command}");
    println!("log: {}", log.display());

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_with_spaces_are_quoted_in_the_logon_command() {
        let line = command_line(
            Path::new(r"C:\Program Files\Rusplay\rusplay-hostd.exe"),
            Some(Path::new(r"C:\Users\A User\host.toml")),
        )
        .unwrap();

        assert_eq!(
            line,
            r#""C:\Program Files\Rusplay\rusplay-hostd.exe" --background --config "C:\Users\A User\host.toml""#
        );
    }

    #[test]
    fn without_a_config_the_command_carries_only_the_background_flag() {
        let line = command_line(Path::new(r"C:\r\rusplay-hostd.exe"), None).unwrap();

        assert_eq!(line, r#""C:\r\rusplay-hostd.exe" --background"#);
    }

    #[test]
    fn backslashes_are_doubled_only_before_a_quote() {
        assert_eq!(quote(r"a\b"), r#""a\b""#);
        assert_eq!(quote(r"C:\dir\"), r#""C:\dir\\""#);
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(quote(""), r#""""#);
    }

    #[test]
    fn a_command_windows_would_not_run_is_refused() {
        let long = "x".repeat(MAX_COMMAND_UNITS);

        let error = command_line(Path::new(&long), None).unwrap_err();

        assert!(matches!(
            error,
            AutostartError::CommandTooLong { units } if units == MAX_COMMAND_UNITS + 15
        ));
    }
}
