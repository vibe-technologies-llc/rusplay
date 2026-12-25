use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;

use crate::{
    comments,
    error::XtaskError,
    platform::Platform,
    process::{at_root, root, run, step},
};

const GALLERY_DIRECTORY: &str = "target/gallery";
const RELEASE_ARITHMETIC_FUZZ_PREFIX: &str = "decode_";

pub fn check() -> Result<(), XtaskError> {
    step("format");
    format(false)?;

    step("format check");
    format(true)?;

    step("comment scan");
    comments(&[])?;

    step("clippy");
    lint()?;

    step("tests");
    test(false, &[])
}

pub fn format(check: bool) -> Result<(), XtaskError> {
    let mut command = at_root("rust-formatter");

    if check {
        command.arg("--check");
    }
    run(&mut command)
}

pub fn comments(files: &[PathBuf]) -> Result<(), XtaskError> {
    let findings = if files.is_empty() {
        comments::scan_tree(root())?
    } else {
        comments::scan_files(files)?
    };

    for finding in &findings {
        println!(
            "{}:{}: {}",
            finding.path.display(),
            finding.line,
            finding.text
        );
    }

    if findings.is_empty() {
        Ok(())
    } else {
        Err(XtaskError::CommentsFound {
            count: findings.len(),
        })
    }
}

pub fn lint() -> Result<(), XtaskError> {
    run(at_root("cargo")
        .arg("clippy")
        .args(Platform::current().workspace_args())
        .args(["--all-targets", "--", "-D", "warnings"]))
}

pub fn test(require_hardware: bool, nextest: &[OsString]) -> Result<(), XtaskError> {
    let args: Vec<OsString> = if nextest.is_empty() {
        Platform::current()
            .workspace_args()
            .into_iter()
            .map(OsString::from)
            .collect()
    } else {
        nextest.to_vec()
    };

    nextest_run(&args, require_hardware)
}

pub fn nested() -> Result<(), XtaskError> {
    let args = [
        "-p",
        "rusplay-hostd",
        "--features",
        "pipewire,svt-av1",
        "--test",
        "nested",
        "--run-ignored",
        "only",
    ]
    .map(OsString::from);

    nextest_run(&args, false)
}

pub fn gallery(directory: Option<&Path>) -> Result<(), XtaskError> {
    let directory = match directory {
        Some(directory) => env::current_dir()
            .map_err(XtaskError::WorkingDirectory)?
            .join(directory),
        None => root().join(GALLERY_DIRECTORY),
    };

    run(at_root("cargo")
        .args(["nextest", "run", "-p", "rusplay-app"])
        .args(["--run-ignored", "only", "gallery::capture_every_scene"])
        .env("RUSPLAY_GALLERY_DIR", &directory)
        .env_remove("WAYLAND_DISPLAY"))?;

    println!("{}", directory.display());
    Ok(())
}

pub fn fuzz(target: &str, fuzzer: &[OsString]) -> Result<(), XtaskError> {
    let mut command = at_root("cargo");

    command
        .current_dir(root().join("fuzz"))
        .args(["+nightly", "fuzz", "run", target]);

    if target.starts_with(RELEASE_ARITHMETIC_FUZZ_PREFIX) {
        command.arg("-O");
    }

    if !fuzzer.is_empty() {
        command.arg("--").args(fuzzer);
    }

    run(&mut command)
}

fn nextest_run(args: &[OsString], require_hardware: bool) -> Result<(), XtaskError> {
    let skip_log = NamedTempFile::new().map_err(XtaskError::ScratchFile)?;

    let mut command = at_root("cargo");

    command
        .args(["nextest", "run"])
        .args(args)
        .env("RUSPLAY_SKIP_LOG", skip_log.path());

    if require_hardware {
        command.env("RUSPLAY_REQUIRE_HW", "1");
    }

    let outcome = run(&mut command);

    report_skips(&skip_log)?;
    outcome
}

fn report_skips(skip_log: &NamedTempFile) -> Result<(), XtaskError> {
    let text = fs::read_to_string(skip_log.path()).map_err(|source| XtaskError::Read {
        path: skip_log.path().to_path_buf(),
        source,
    })?;

    let mut skips: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();

    if skips.is_empty() {
        return Ok(());
    }

    skips.sort_unstable();

    eprintln!("\nskipped at run time ({}):", skips.len());

    for skip in skips {
        eprintln!("{skip}");
    }

    Ok(())
}
