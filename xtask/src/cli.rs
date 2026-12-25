use std::{ffi::OsString, path::PathBuf};

use lexopt::{Arg, Parser, ValueExt};

use crate::error::XtaskError;

pub const HELP: &str = "\
Rusplay's repository tasks, run from the repository root as `cargo xtask <COMMAND>`

Commands:
  check                  Format, then run every check CI runs: format check, comment scan,
                         clippy and the tests
  fmt [--check]          Format Rust and TOML with rust-formatter, or only report what differs
  comments [FILE...]     Scan the given files, or every .rs, .wgsl and .toml outside target/,
                         vendor/ and the Arch build directories, for comments; exits 1 on any
  lint                   cargo clippy over the workspace, all targets and features, warnings denied
  test [--require-hw] [-- NEXTEST_ARGS...]
                         cargo nextest run (with `--workspace --all-features` when no
                         arguments are given), then list the tests that skipped for missing
                         hardware; --require-hw sets RUSPLAY_REQUIRE_HW=1 so they fail instead
  nested                 The nested KWin tests of rusplay-hostd
  fuzz <TARGET> [-- LIBFUZZER_ARGS...]
                         cargo +nightly fuzz run in fuzz/, with -O for the decode_* targets
  xpsnr-reference <DIR>  Write the XPSNR reference sequences to DIR and print FFmpeg's scores
  gallery [DIR]          Draw every page and state of the app offscreen and write one PNG per scene
                         to DIR (target/gallery by default)
  app-fonts              Regenerate the app's bundled UI font from Inter with fontTools
  overlay-fonts          Regenerate the stream overlay's font subsets with fontTools
  package-windows        Build rusplay.exe and rusplay-hostd.exe for x86_64-pc-windows-msvc
                         (through cargo-xwin off Windows, which needs GPUI_SHADERS_DIR) and
                         zip them with the licences into target/package/
  install-vk-layer       Build the game capture Vulkan layer in release and install it with its
                         implicit layer manifest under $XDG_DATA_HOME (~/.local/share), and the
                         32-bit one where the i686 target can be built and linked
  help                   Print this help
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Check,
    Format {
        check: bool,
    },
    Comments {
        files: Vec<PathBuf>,
    },
    Lint,
    Test {
        require_hardware: bool,
        nextest: Vec<OsString>,
    },
    Nested,
    Fuzz {
        target: String,
        fuzzer: Vec<OsString>,
    },
    XpsnrReference {
        directory: PathBuf,
    },
    Gallery {
        directory: Option<PathBuf>,
    },
    AppFonts,
    OverlayFonts,
    PackageWindows,
    InstallVkLayer,
    Help,
}

pub fn parse<I>(args: I) -> Result<Command, XtaskError>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    let mut parser = Parser::from_args(args);

    let name = match parser.next()? {
        None => return Err(XtaskError::CommandMissing),
        Some(Arg::Long("help") | Arg::Short('h')) => return Ok(Command::Help),
        Some(Arg::Value(name)) => name.string()?,
        Some(other) => return Err(other.unexpected().into()),
    };

    let command = match name.as_str() {
        "help" => Command::Help,
        "check" => Command::Check,
        "lint" => Command::Lint,
        "nested" => Command::Nested,
        "app-fonts" => Command::AppFonts,
        "overlay-fonts" => Command::OverlayFonts,
        "package-windows" => Command::PackageWindows,
        "install-vk-layer" => Command::InstallVkLayer,
        "fmt" => parse_format(&mut parser)?,
        "comments" => Command::Comments {
            files: values(&mut parser)?
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        },
        "test" => parse_test(&mut parser)?,
        "fuzz" => parse_fuzz(&mut parser)?,
        "gallery" => Command::Gallery {
            directory: at_most_one(&mut parser)?.map(PathBuf::from),
        },
        "xpsnr-reference" => parse_xpsnr_reference(&mut parser)?,
        _ => return Err(XtaskError::UnknownCommand(name)),
    };

    if matches!(
        command,
        Command::Help
            | Command::Check
            | Command::Lint
            | Command::Nested
            | Command::AppFonts
            | Command::OverlayFonts
            | Command::PackageWindows
            | Command::InstallVkLayer
    ) {
        reject_rest(&mut parser)?;
    }

    Ok(command)
}

fn parse_format(parser: &mut Parser) -> Result<Command, XtaskError> {
    let mut check = false;

    while let Some(arg) = parser.next()? {
        match arg {
            Arg::Long("check") => check = true,
            other => return Err(other.unexpected().into()),
        }
    }

    Ok(Command::Format { check })
}

fn parse_test(parser: &mut Parser) -> Result<Command, XtaskError> {
    let mut require_hardware = false;
    let mut nextest = Vec::new();

    while let Some(arg) = parser.next()? {
        match arg {
            Arg::Long("require-hw") => require_hardware = true,
            Arg::Value(value) => nextest.push(value),
            other => return Err(other.unexpected().into()),
        }
    }

    Ok(Command::Test {
        require_hardware,
        nextest,
    })
}

fn parse_fuzz(parser: &mut Parser) -> Result<Command, XtaskError> {
    let mut values = values(parser)?.into_iter();

    let target = values
        .next()
        .ok_or(XtaskError::FuzzTargetMissing)?
        .string()?;
    let fuzzer = values.collect();

    Ok(Command::Fuzz { target, fuzzer })
}

fn parse_xpsnr_reference(parser: &mut Parser) -> Result<Command, XtaskError> {
    let directory = at_most_one(parser)?.ok_or(XtaskError::FixtureDirectoryMissing)?;

    Ok(Command::XpsnrReference {
        directory: directory.into(),
    })
}

fn at_most_one(parser: &mut Parser) -> Result<Option<OsString>, XtaskError> {
    let mut values = values(parser)?.into_iter();

    let first = values.next();

    match values.next() {
        None => Ok(first),

        Some(extra) => Err(XtaskError::UnexpectedArgument(
            extra.to_string_lossy().into_owned(),
        )),
    }
}

fn values(parser: &mut Parser) -> Result<Vec<OsString>, XtaskError> {
    let mut values = Vec::new();

    while let Some(arg) = parser.next()? {
        match arg {
            Arg::Value(value) => values.push(value),
            other => return Err(other.unexpected().into()),
        }
    }

    Ok(values)
}

fn reject_rest(parser: &mut Parser) -> Result<(), XtaskError> {
    match parser.next()? {
        None => Ok(()),
        Some(arg) => Err(arg.unexpected().into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Command, XtaskError> {
        parse(args.iter().copied())
    }

    #[test]
    fn plain_commands_parse() {
        assert_eq!(parsed(&["check"]).unwrap(), Command::Check);
        assert_eq!(parsed(&["lint"]).unwrap(), Command::Lint);
        assert_eq!(
            parsed(&["install-vk-layer"]).unwrap(),
            Command::InstallVkLayer
        );
        assert_eq!(parsed(&["--help"]).unwrap(), Command::Help);
        assert_eq!(
            parsed(&["fmt", "--check"]).unwrap(),
            Command::Format { check: true }
        );
    }

    #[test]
    fn test_forwards_everything_after_the_separator() {
        let command = parsed(&["test", "--require-hw", "--", "-p", "rusplay-core"]).unwrap();

        assert_eq!(
            command,
            Command::Test {
                require_hardware: true,
                nextest: vec!["-p".into(), "rusplay-core".into()],
            }
        );
    }

    #[test]
    fn fuzz_takes_a_target_and_fuzzer_arguments() {
        let command = parsed(&["fuzz", "decode_av1", "--", "-max_total_time=60"]).unwrap();

        assert_eq!(
            command,
            Command::Fuzz {
                target: "decode_av1".into(),
                fuzzer: vec!["-max_total_time=60".into()],
            }
        );
    }

    #[test]
    fn gallery_takes_an_optional_directory() {
        assert_eq!(
            parsed(&["gallery"]).unwrap(),
            Command::Gallery { directory: None }
        );
        assert_eq!(
            parsed(&["gallery", "shots"]).unwrap(),
            Command::Gallery {
                directory: Some("shots".into())
            }
        );
        assert!(matches!(
            parsed(&["gallery", "a", "b"]),
            Err(XtaskError::UnexpectedArgument(extra)) if extra == "b"
        ));
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(matches!(parsed(&[]), Err(XtaskError::CommandMissing)));
        assert!(matches!(
            parsed(&["deploy"]),
            Err(XtaskError::UnknownCommand(name)) if name == "deploy"
        ));
        assert!(matches!(
            parsed(&["fuzz"]),
            Err(XtaskError::FuzzTargetMissing)
        ));
        assert!(matches!(
            parsed(&["xpsnr-reference", "a", "b"]),
            Err(XtaskError::UnexpectedArgument(extra)) if extra == "b"
        ));
        assert!(matches!(
            parsed(&["lint", "extra"]),
            Err(XtaskError::Arguments(_))
        ));
        assert!(matches!(
            parsed(&["fmt", "-p"]),
            Err(XtaskError::Arguments(_))
        ));
    }
}
