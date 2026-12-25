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
const APP_OUTPUT_DIRECTORY: &str = "crates/rusplay-app/assets/fonts";
const APP_FAMILY: &str = "Rusplay UI";
const APP_WEIGHTS: [(&str, u16); 3] = [("Regular", 400), ("Medium", 500), ("SemiBold", 600)];
const APP_UNICODES: &str = "--unicodes=U+0020-007E,U+00A0-024F,U+0300-036F,U+0370-03FF,\
     U+0400-052F,U+1E00-1EFF,U+2010-2027,U+2030-203A,U+20AC,U+2190-2193,U+2212,U+2264,U+2265,\
     U+25B4,U+25B8,U+25BE";
const RENAME_SCRIPT: &str = "\
import sys
from fontTools.ttLib import TTFont
source, target, family, style = sys.argv[1:]
font = TTFont(source)
names = font['name']
for record in (16, 17, 21, 22, 25):
    names.removeNames(nameID=record)
values = {1: family, 2: style, 4: f'{family} {style}', 6: f'{family}-{style}'.replace(' ', '')}
for record, value in values.items():
    names.removeNames(nameID=record)
    names.setName(value, record, 3, 1, 0x409)
font.save(target)
";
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

pub fn app_fonts() -> Result<(), XtaskError> {
    let output = root().join(APP_OUTPUT_DIRECTORY);
    let work = TempDir::new().map_err(XtaskError::ScratchFile)?;

    create_directory(&output)?;

    for (style, weight) in APP_WEIGHTS {
        let instanced = work.path().join(format!("{style}.ttf"));
        let subset = work.path().join(format!("{style}-subset.ttf"));
        let mut subset_argument = OsString::from("--output-file=");

        subset_argument.push(&subset);

        fonttools([
            "varLib.instancer".into(),
            INTER.path().into(),
            format!("wght={weight}").into(),
            "opsz=14".into(),
            "-o".into(),
            instanced.clone().into(),
        ])?;

        fonttools([
            "subset".into(),
            instanced.into(),
            APP_UNICODES.into(),
            "--layout-features=kern,tnum,ccmp,mark,mkmk,locl".into(),
            "--no-hinting".into(),
            "--desubroutinize".into(),
            "--name-IDs=*".into(),
            subset_argument,
        ])?;

        run(at_root("python3")
            .args(["-c", RENAME_SCRIPT])
            .arg(&subset)
            .arg(output.join(format!("RusplayUI-{style}.ttf")))
            .args([APP_FAMILY, style]))?;
    }

    copy(&INTER_LICENSE.path(), &output.join("Inter-OFL.txt"))
}

pub fn overlay_fonts() -> Result<(), XtaskError> {
    let output = root().join(OUTPUT_DIRECTORY);
    let work = TempDir::new().map_err(XtaskError::ScratchFile)?;
    let instanced = work.path().join("inter.ttf");

    create_directory(&output)?;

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

fn create_directory(path: &Path) -> Result<(), XtaskError> {
    fs::create_dir_all(path).map_err(|source| XtaskError::CreateDirectory {
        path: path.to_path_buf(),
        source,
    })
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
