mod cli;
mod comments;
mod error;
mod fonts;
mod package;
mod platform;
mod process;
mod tasks;
mod vklayer;
mod xpsnr;

use std::{env, error::Error, process::ExitCode};

use crate::{
    cli::{Command, HELP},
    error::XtaskError,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,

        Err(error) => {
            report(&error);
            ExitCode::from(error.exit_code())
        }
    }
}

fn run() -> Result<(), XtaskError> {
    match cli::parse(env::args_os().skip(1))? {
        Command::Help => {
            print!("{HELP}");
            Ok(())
        }

        Command::Check => tasks::check(),
        Command::Format { check } => tasks::format(check),
        Command::Comments { files } => tasks::comments(&files),
        Command::Lint => tasks::lint(),
        Command::Test {
            require_hardware,
            nextest,
        } => tasks::test(require_hardware, &nextest),
        Command::Nested => tasks::nested(),
        Command::Fuzz { target, fuzzer } => tasks::fuzz(&target, &fuzzer),
        Command::XpsnrReference { directory } => xpsnr::reference(&directory),
        Command::Gallery { directory } => tasks::gallery(directory.as_deref()),
        Command::AppFonts => fonts::app_fonts(),
        Command::OverlayFonts => fonts::overlay_fonts(),
        Command::PackageWindows => package::package_windows(),
        Command::InstallVkLayer => vklayer::install(),
    }
}

fn report(error: &XtaskError) {
    eprint!("error: {error}");

    let mut cause = error.source();

    while let Some(source) = cause {
        eprint!(": {source}");
        cause = source.source();
    }

    eprintln!();
}
