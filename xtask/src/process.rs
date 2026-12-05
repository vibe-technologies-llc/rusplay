use std::{
    io,
    path::Path,
    process::{Command, Output},
};

use crate::error::XtaskError;

pub fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
}

pub fn at_root(program: &str) -> Command {
    let mut command = Command::new(program);

    command.current_dir(root());
    command
}

pub fn run(command: &mut Command) -> Result<(), XtaskError> {
    let status = command
        .status()
        .map_err(|source| spawn_failed(command, source))?;

    if status.success() {
        Ok(())
    } else {
        Err(XtaskError::CommandFailed {
            program: program_name(command),
            status,
        })
    }
}

pub fn capture(command: &mut Command) -> Result<Output, XtaskError> {
    let output = command
        .output()
        .map_err(|source| spawn_failed(command, source))?;

    if output.status.success() {
        Ok(output)
    } else {
        Err(XtaskError::CommandFailed {
            program: program_name(command),
            status: output.status,
        })
    }
}

pub fn step(name: &str) {
    eprintln!("==> {name}");
}

fn spawn_failed(command: &Command, source: io::Error) -> XtaskError {
    XtaskError::Spawn {
        program: program_name(command),
        source,
    }
}

fn program_name(command: &Command) -> String {
    command.get_program().to_string_lossy().into_owned()
}
