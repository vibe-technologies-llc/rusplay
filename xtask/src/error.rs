use std::{io, path::PathBuf, process::ExitStatus};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum XtaskError {
    #[error(transparent)]
    Arguments(#[from] lexopt::Error),
    #[error("no command given, run `cargo xtask help` for the list")]
    CommandMissing,
    #[error("unknown command {0:?}")]
    UnknownCommand(String),
    #[error("unexpected argument {0:?}")]
    UnexpectedArgument(String),
    #[error("fuzz needs a target")]
    FuzzTargetMissing,
    #[error("xpsnr-reference needs a fixture directory")]
    FixtureDirectoryMissing,
    #[error("could not start {program}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("{program} failed with {status}")]
    CommandFailed { program: String, status: ExitStatus },
    #[error("could not read {}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not list {}", path.display())]
    ListDirectory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not create {}", path.display())]
    CreateDirectory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not copy {} to {}", from.display(), to.display())]
    Copy {
        from: PathBuf,
        to: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write {}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not build the archive {}", path.display())]
    Archive {
        path: PathBuf,
        #[source]
        source: zip::result::ZipError,
    },
    #[error(
        "building the app for Windows off Windows needs GPUI_SHADERS_DIR, a directory with gpui's \
         compiled .cso shaders: build rusplay-app in release on Windows and copy them from the \
         gpui_renderer_d3d11 out directory under target (the release-windows skill), or run \
         package-windows on Windows"
    )]
    ShaderDirectoryUnset,
    #[error("GPUI_SHADERS_DIR names {}, which is not a directory", path.display())]
    ShaderDirectoryMissing { path: PathBuf },
    #[error(
        "{} is missing: GPUI_SHADERS_DIR needs every .cso of gpui_renderer_d3d11's out directory",
        path.display()
    )]
    ShaderMissing { path: PathBuf },
    #[error(
        "{} is not a compiled shader, copy it from a release build made on Windows",
        path.display()
    )]
    ShaderNotCompiled { path: PathBuf },
    #[error("neither XDG_DATA_HOME nor HOME names an absolute directory to install the layer in")]
    DataHomeMissing,
    #[error("the working directory is not readable")]
    WorkingDirectory(#[source] io::Error),
    #[error("could not create a scratch file")]
    ScratchFile(#[source] io::Error),
    #[error("{count} comment(s) found, and comments are banned (.claude/rules/style.md)")]
    CommentsFound { count: usize },
    #[error("line {line} of {} is not `<name> <size> <format> <fps>`", path.display())]
    MalformedCase { path: PathBuf, line: usize },
    #[error("ffmpeg reported no xpsnr scores for case {name}")]
    ScoresMissing { name: String },
}

impl XtaskError {
    pub const COMMENTS_FOUND_EXIT_CODE: u8 = 1;
    pub const FAILURE_EXIT_CODE: u8 = 2;

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::CommentsFound { .. } => Self::COMMENTS_FOUND_EXIT_CODE,
            _ => Self::FAILURE_EXIT_CODE,
        }
    }
}
