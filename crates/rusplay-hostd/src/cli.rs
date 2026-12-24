use std::{ffi::OsString, path::PathBuf};

use lexopt::{Arg, Parser, ValueExt};
use thiserror::Error;

use crate::control::Request;

pub const HELP: &str = "\
Headless Rusplay host

Usage: rusplay-hostd [OPTIONS]
       rusplay-hostd [OPTIONS] peers list
       rusplay-hostd [OPTIONS] peers forget <ID|NAME>
       rusplay-hostd [OPTIONS] pin
       rusplay-hostd [OPTIONS] status
       rusplay-hostd [OPTIONS] new-pin
       rusplay-hostd [OPTIONS] forget <ID|NAME>
       rusplay-hostd config default
       rusplay-hostd [OPTIONS] config check [PATH]

Commands:
  peers list           Print the paired clients, one `<id> <name>` per line
  peers forget <ID|NAME>
                       Revoke a paired client by its id (or an unambiguous prefix of at
                       least 4 characters) or by its exact name. A running daemon notices on
                       the next pairing or reconnect attempt; a client already streaming
                       stays until it leaves.
  pin                  Print the pairing PIN of the running daemon's open window, read from
                       the PIN file (peers.write_pin_file); exits 1 when no window is open
  status               Ask the running daemon for its address, state and paired client count
                       over its control socket
  new-pin              Ask the running daemon to close the open pairing window and open a new
                       one, and print the new PIN; refused while a client is streaming
  forget <ID|NAME>     Like `peers forget`, but through the running daemon's control socket,
                       which edits the daemon's own peer list
  config default       Print the built-in default configuration as TOML
  config check [PATH]  Load and validate PATH (or the --config path, or the discovered file)
                       and print the first problem with its causes; exits 1 when invalid

Options:
  -c, --config <PATH>  Read the configuration from PATH
  -h, --help           Print this help
  -V, --version        Print the version

The control socket is $XDG_RUNTIME_DIR/rusplay/control.sock unless peers.control_socket_path
is set; the daemon creates it unless peers.control_socket is off.

Without --config the first of these that exists is used, otherwise the built-in defaults:
  $XDG_CONFIG_HOME/rusplay/host.toml
  ~/.config/rusplay/host.toml
";

#[cfg(windows)]
pub const WINDOWS_HELP: &str = "\
Start at logon (this user only, no administrator rights):
  rusplay-hostd [--config PATH] autostart install
                       Start the daemon at every logon, with this executable and config file.
                       It runs without a console window and writes its output to
                       %LOCALAPPDATA%\\rusplay\\hostd.log; `new-pin` prints a pairing PIN.
                       Running it again replaces the entry.
  rusplay-hostd autostart status
                       Print whether the entry exists, its command line and the log path
  rusplay-hostd autostart remove
                       Delete the entry and the log. A running daemon keeps running.
  rusplay-hostd [--config PATH] --background
                       What the entry runs: serve without the console, logging to the file
";

pub const VERSION: &str = concat!("rusplay-hostd ", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Error)]
pub enum CliError {
    #[error(transparent)]
    Parse(#[from] lexopt::Error),
    #[error("--config was given more than once")]
    ConfigRepeated,
    #[error("unknown command {0:?}")]
    UnknownCommand(String),
    #[error("peers needs an action, list or forget")]
    PeersActionMissing,
    #[error("unknown peers action {0:?}")]
    UnknownPeersAction(String),
    #[error("forget needs an id or a name")]
    ForgetTargetMissing,
    #[error("config needs an action, default or check")]
    ConfigActionMissing,
    #[error("unknown config action {0:?}")]
    UnknownConfigAction(String),
    #[error("unexpected argument {0:?}")]
    UnexpectedArgument(String),
    #[cfg(windows)]
    #[error("autostart needs an action, install, remove or status")]
    AutostartActionMissing,
    #[cfg(windows)]
    #[error("unknown autostart action {0:?}")]
    UnknownAutostartAction(String),
    #[cfg(windows)]
    #[error("--background takes no command")]
    BackgroundWithCommand,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutostartAction {
    Install,
    Remove,
    Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeersAction {
    List,
    Forget { target: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigAction {
    Default,
    Check,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Run {
        config: Option<PathBuf>,
    },
    Peers {
        config: Option<PathBuf>,
        action: PeersAction,
    },
    Config {
        config: Option<PathBuf>,
        action: ConfigAction,
    },
    Pin {
        config: Option<PathBuf>,
    },
    Control {
        config: Option<PathBuf>,
        request: Request,
    },
    #[cfg(windows)]
    Autostart {
        config: Option<PathBuf>,
        action: AutostartAction,
    },
    #[cfg(windows)]
    Background {
        config: Option<PathBuf>,
    },
    Help,
    Version,
}

pub fn parse<I>(args: I) -> Result<Command, CliError>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    let mut parser = Parser::from_args(args);
    let mut config = None;
    let mut words = Vec::new();
    #[cfg(windows)]
    let mut background = false;

    while let Some(arg) = parser.next()? {
        match arg {
            Arg::Short('h') | Arg::Long("help") => return Ok(Command::Help),
            Arg::Short('V') | Arg::Long("version") => return Ok(Command::Version),

            Arg::Short('c') | Arg::Long("config") => {
                if config.is_some() {
                    return Err(CliError::ConfigRepeated);
                }

                config = Some(PathBuf::from(parser.value()?));
            }

            #[cfg(windows)]
            Arg::Long("background") => background = true,

            Arg::Value(word) => words.push(word.string()?),
            other => return Err(other.unexpected().into()),
        }
    }

    #[cfg(windows)]
    if background {
        return if words.is_empty() {
            Ok(Command::Background { config })
        } else {
            Err(CliError::BackgroundWithCommand)
        };
    }

    let mut words = words.into_iter();

    let Some(command) = words.next() else {
        return Ok(Command::Run { config });
    };

    if command == "config" {
        return parse_config(config, words);
    }

    #[cfg(windows)]
    if command == "autostart" {
        return parse_autostart(config, words);
    }

    if command == "pin" {
        return match words.next() {
            Some(extra) => Err(CliError::UnexpectedArgument(extra)),
            None => Ok(Command::Pin { config }),
        };
    }

    if let Some(request) = control_request(&command, &mut words)? {
        return Ok(Command::Control { config, request });
    }

    if command != "peers" {
        return Err(CliError::UnknownCommand(command));
    }

    let action = match words.next().as_deref() {
        None => return Err(CliError::PeersActionMissing),
        Some("list") => PeersAction::List,
        Some("forget") => PeersAction::Forget {
            target: words.next().ok_or(CliError::ForgetTargetMissing)?,
        },
        Some(other) => return Err(CliError::UnknownPeersAction(other.to_owned())),
    };

    if let Some(extra) = words.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }

    Ok(Command::Peers { config, action })
}

#[cfg(windows)]
fn parse_autostart(
    config: Option<PathBuf>,
    mut words: impl Iterator<Item = String>,
) -> Result<Command, CliError> {
    let action = match words.next().as_deref() {
        None => return Err(CliError::AutostartActionMissing),
        Some("install") => AutostartAction::Install,
        Some("remove") => AutostartAction::Remove,
        Some("status") => AutostartAction::Status,
        Some(other) => return Err(CliError::UnknownAutostartAction(other.to_owned())),
    };

    if let Some(extra) = words.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }

    Ok(Command::Autostart { config, action })
}

fn control_request(
    command: &str,
    words: &mut impl Iterator<Item = String>,
) -> Result<Option<Request>, CliError> {
    let request = match command {
        "status" => Request::Status,
        "new-pin" => Request::NewPin,
        "forget" => Request::Forget {
            target: words.next().ok_or(CliError::ForgetTargetMissing)?,
        },
        _ => return Ok(None),
    };

    if let Some(extra) = words.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }

    Ok(Some(request))
}

fn parse_config(
    config: Option<PathBuf>,
    mut words: impl Iterator<Item = String>,
) -> Result<Command, CliError> {
    let action = match words.next().as_deref() {
        None => return Err(CliError::ConfigActionMissing),
        Some("default") => ConfigAction::Default,
        Some("check") => ConfigAction::Check,
        Some(other) => return Err(CliError::UnknownConfigAction(other.to_owned())),
    };
    let positional = match action {
        ConfigAction::Check => words.next().map(PathBuf::from),
        ConfigAction::Default => None,
    };

    if let Some(extra) = words.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }

    if config.is_some() && positional.is_some() {
        return Err(CliError::ConfigRepeated);
    }

    Ok(Command::Config {
        config: positional.or(config),
        action,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Command, CliError> {
        parse(args.iter().copied())
    }

    #[test]
    fn pin_takes_no_arguments_but_the_config_option() {
        assert_eq!(
            parse_strs(&["-c", "a.toml", "pin"]).unwrap(),
            Command::Pin {
                config: Some(PathBuf::from("a.toml"))
            }
        );
        assert!(matches!(
            parse_strs(&["pin", "now"]),
            Err(CliError::UnexpectedArgument(_))
        ));
    }

    #[test]
    fn status_new_pin_and_forget_become_control_requests() {
        assert_eq!(
            parse_strs(&["status"]).unwrap(),
            Command::Control {
                config: None,
                request: Request::Status
            }
        );
        assert_eq!(
            parse_strs(&["new-pin", "-c", "a.toml"]).unwrap(),
            Command::Control {
                config: Some(PathBuf::from("a.toml")),
                request: Request::NewPin
            }
        );
        assert_eq!(
            parse_strs(&["forget", "desk pc"]).unwrap(),
            Command::Control {
                config: None,
                request: Request::Forget {
                    target: "desk pc".to_owned()
                }
            }
        );
    }

    #[test]
    fn incomplete_control_requests_are_errors() {
        assert!(matches!(
            parse_strs(&["forget"]),
            Err(CliError::ForgetTargetMissing)
        ));
        assert!(matches!(
            parse_strs(&["status", "now"]),
            Err(CliError::UnexpectedArgument(word)) if word == "now"
        ));
        assert!(matches!(
            parse_strs(&["forget", "a", "b"]),
            Err(CliError::UnexpectedArgument(word)) if word == "b"
        ));
    }

    #[test]
    fn no_arguments_run_with_discovery() {
        let command = parse_strs(&[]).unwrap();

        assert_eq!(command, Command::Run { config: None });
    }

    #[test]
    fn config_takes_a_path_in_every_spelling() {
        for args in [
            &["--config", "a.toml"][..],
            &["--config=a.toml"],
            &["-c", "a.toml"],
            &["-ca.toml"],
        ] {
            let command = parse_strs(args).unwrap();

            assert_eq!(
                command,
                Command::Run {
                    config: Some(PathBuf::from("a.toml"))
                }
            );
        }
    }

    #[test]
    fn help_and_version_short_circuit() {
        assert_eq!(parse_strs(&["--help"]).unwrap(), Command::Help);
        assert_eq!(parse_strs(&["-h"]).unwrap(), Command::Help);
        assert_eq!(parse_strs(&["--version"]).unwrap(), Command::Version);
        assert_eq!(parse_strs(&["-V"]).unwrap(), Command::Version);
        assert_eq!(
            parse_strs(&["--config", "a.toml", "--help"]).unwrap(),
            Command::Help
        );
    }

    #[test]
    fn missing_config_value_is_an_error() {
        let error = parse_strs(&["--config"]).unwrap_err();

        assert!(matches!(
            error,
            CliError::Parse(lexopt::Error::MissingValue { .. })
        ));
    }

    #[test]
    fn unknown_option_is_an_error() {
        let error = parse_strs(&["--frobnicate"]).unwrap_err();

        assert!(matches!(
            error,
            CliError::Parse(lexopt::Error::UnexpectedOption(_))
        ));
    }

    #[test]
    fn unknown_command_is_an_error() {
        let error = parse_strs(&["host.toml"]).unwrap_err();

        assert!(matches!(error, CliError::UnknownCommand(word) if word == "host.toml"));
    }

    #[test]
    fn peers_list_and_forget_parse_with_or_without_a_config() {
        assert_eq!(
            parse_strs(&["peers", "list"]).unwrap(),
            Command::Peers {
                config: None,
                action: PeersAction::List
            }
        );
        assert_eq!(
            parse_strs(&["-c", "a.toml", "peers", "forget", "desk pc"]).unwrap(),
            Command::Peers {
                config: Some(PathBuf::from("a.toml")),
                action: PeersAction::Forget {
                    target: "desk pc".to_owned()
                }
            }
        );
        assert_eq!(
            parse_strs(&["peers", "forget", "ab12", "--config", "a.toml"]).unwrap(),
            Command::Peers {
                config: Some(PathBuf::from("a.toml")),
                action: PeersAction::Forget {
                    target: "ab12".to_owned()
                }
            }
        );
    }

    #[test]
    fn incomplete_or_unknown_peers_commands_are_errors() {
        assert!(matches!(
            parse_strs(&["peers"]),
            Err(CliError::PeersActionMissing)
        ));
        assert!(matches!(
            parse_strs(&["peers", "forget"]),
            Err(CliError::ForgetTargetMissing)
        ));
        assert!(matches!(
            parse_strs(&["peers", "rename"]),
            Err(CliError::UnknownPeersAction(word)) if word == "rename"
        ));
        assert!(matches!(
            parse_strs(&["peers", "list", "extra"]),
            Err(CliError::UnexpectedArgument(word)) if word == "extra"
        ));
    }

    #[test]
    fn config_default_and_check_parse_with_a_path_either_way() {
        assert_eq!(
            parse_strs(&["config", "default"]).unwrap(),
            Command::Config {
                config: None,
                action: ConfigAction::Default
            }
        );
        assert_eq!(
            parse_strs(&["config", "check"]).unwrap(),
            Command::Config {
                config: None,
                action: ConfigAction::Check
            }
        );
        assert_eq!(
            parse_strs(&["config", "check", "a.toml"]).unwrap(),
            Command::Config {
                config: Some(PathBuf::from("a.toml")),
                action: ConfigAction::Check
            }
        );
        assert_eq!(
            parse_strs(&["-c", "a.toml", "config", "check"]).unwrap(),
            Command::Config {
                config: Some(PathBuf::from("a.toml")),
                action: ConfigAction::Check
            }
        );
    }

    #[test]
    fn incomplete_or_ambiguous_config_commands_are_errors() {
        assert!(matches!(
            parse_strs(&["config"]),
            Err(CliError::ConfigActionMissing)
        ));
        assert!(matches!(
            parse_strs(&["config", "show"]),
            Err(CliError::UnknownConfigAction(word)) if word == "show"
        ));
        assert!(matches!(
            parse_strs(&["config", "default", "a.toml"]),
            Err(CliError::UnexpectedArgument(word)) if word == "a.toml"
        ));
        assert!(matches!(
            parse_strs(&["config", "check", "a.toml", "b.toml"]),
            Err(CliError::UnexpectedArgument(word)) if word == "b.toml"
        ));
        assert!(matches!(
            parse_strs(&["-c", "a.toml", "config", "check", "b.toml"]),
            Err(CliError::ConfigRepeated)
        ));
    }

    #[test]
    fn repeated_config_is_an_error() {
        let error = parse_strs(&["-c", "a.toml", "-c", "b.toml"]).unwrap_err();

        assert!(matches!(error, CliError::ConfigRepeated));
    }

    #[cfg(windows)]
    #[test]
    fn autostart_actions_and_the_background_flag_parse() {
        assert_eq!(
            parse_strs(&["-c", "a.toml", "autostart", "install"]).unwrap(),
            Command::Autostart {
                config: Some(PathBuf::from("a.toml")),
                action: AutostartAction::Install
            }
        );
        assert_eq!(
            parse_strs(&["autostart", "remove"]).unwrap(),
            Command::Autostart {
                config: None,
                action: AutostartAction::Remove
            }
        );
        assert_eq!(
            parse_strs(&["--background", "--config", "a.toml"]).unwrap(),
            Command::Background {
                config: Some(PathBuf::from("a.toml"))
            }
        );
        assert!(matches!(
            parse_strs(&["autostart"]),
            Err(CliError::AutostartActionMissing)
        ));
        assert!(matches!(
            parse_strs(&["autostart", "on"]),
            Err(CliError::UnknownAutostartAction(word)) if word == "on"
        ));
        assert!(matches!(
            parse_strs(&["--background", "status"]),
            Err(CliError::BackgroundWithCommand)
        ));
    }

    #[test]
    fn version_names_the_binary() {
        assert!(VERSION.starts_with("rusplay-hostd "));
    }
}
