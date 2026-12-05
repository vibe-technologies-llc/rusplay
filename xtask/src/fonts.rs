use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use tempfile::TempDir;

use crate::{
    error::XtaskError,
    process::{at_root, root, run},
};

const OUTPUT_DIRECTORY: &str = "crates/rusplay-client/assets/fonts";
const UNICODES: &str =
    "--unicodes=U+0020-007E,U+00A0-00FF,U+2010-2027,U+2030-203A,U+2190-2193,U+2212,U+2264,U+2265";

struct Source {
    variable: &'static str,
    default: &'static str,
}

impl Source {
    fn path(&self) -> PathBuf {
        env::var_os(self.variable).map_or_else(|| PathBuf::from(self.default), PathBuf::from)
    }
}

const INTER: Source = Source {
    variable: "INTER_VARIABLE",
    default: "/usr/share/fonts/inter/InterVariable.ttf",
};
const JETBRAINS_MONO: Source = Source {
    variable: "JETBRAINS_MONO",
    default: "/usr/share/fonts/TTF/JetBrainsMono-Medium.ttf",
};
const INTER_LICENSE: Source = Source {
    variable: "INTER_LICENSE",
    default: "/usr/share/licenses/inter-font/LICENSE.txt",
};
const JETBRAINS_MONO_LICENSE: Source = Source {
    variable: "JETBRAINS_MONO_LICENSE",
    default: "/usr/share/licenses/ttf-jetbrains-mono/LICENSE",
};

pub fn overlay_fonts() -> Result<(), XtaskError> {
    let output = root().join(OUTPUT_DIRECTORY);
    let work = TempDir::new().map_err(XtaskError::ScratchFile)?;
    let instanced = work.path().join("inter.ttf");

    fs::create_dir_all(&output).map_err(|source| XtaskError::CreateDirectory {
        path: output.clone(),
        source,
    })?;

    fonttools([
        "varLib.instancer".into(),
        INTER.path().into(),
        "wght=600".into(),
        "opsz=14".into(),
        "-o".into(),
        instanced.clone().into(),
    ])?;

    fonttools([
        "subset".into(),
        instanced.into(),
        UNICODES.into(),
        "--layout-features=kern".into(),
        "--no-hinting".into(),
        "--desubroutinize".into(),
        "--name-IDs=*".into(),
        output_file(&output, "Inter-SemiBold.ttf"),
    ])?;

    fonttools([
        "subset".into(),
        JETBRAINS_MONO.path().into(),
        UNICODES.into(),
        "--layout-features=".into(),
        "--name-IDs=*".into(),
        output_file(&output, "JetBrainsMono-Medium.ttf"),
    ])?;

    copy(&INTER_LICENSE.path(), &output.join("Inter-OFL.txt"))?;
    copy(
        &JETBRAINS_MONO_LICENSE.path(),
        &output.join("JetBrainsMono-OFL.txt"),
    )
}

fn fonttools<const N: usize>(args: [OsString; N]) -> Result<(), XtaskError> {
    run(at_root("fonttools").args(args))
}

fn output_file(directory: &Path, name: &str) -> OsString {
    let mut argument = OsString::from("--output-file=");

    argument.push(directory.join(name));
    argument
}

fn copy(from: &Path, to: &Path) -> Result<(), XtaskError> {
    fs::copy(from, to)
        .map(drop)
        .map_err(|source| XtaskError::Copy {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            source,
        })
}
