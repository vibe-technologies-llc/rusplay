use std::{
    env, fmt, fs,
    path::{Path, PathBuf},
};

use crate::{
    error::XtaskError,
    process::{at_root, capture, root, run, step},
};

const LIBRARY_NAME: &str = "librusplay_vklayer.so";
const ENABLE_VARIABLE: &str = "RUSPLAY_GAME_CAPTURE";
const DISABLE_VARIABLE: &str = "RUSPLAY_GAME_CAPTURE_DISABLE";
const X86_TARGET: &str = "i686-unknown-linux-gnu";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GameProcess {
    SixtyFourBit,
    ThirtyTwoBit,
}

impl GameProcess {
    const fn layer_name(self) -> &'static str {
        match self {
            Self::SixtyFourBit => "VK_LAYER_RUSPLAY_game_capture",
            Self::ThirtyTwoBit => "VK_LAYER_RUSPLAY_game_capture_x86",
        }
    }

    const fn library_arch(self) -> &'static str {
        match self {
            Self::SixtyFourBit => "64",
            Self::ThirtyTwoBit => "32",
        }
    }

    const fn manifest_name(self) -> &'static str {
        match self {
            Self::SixtyFourBit => "rusplay_game_capture.json",
            Self::ThirtyTwoBit => "rusplay_game_capture.x86.json",
        }
    }

    const fn library_directory(self) -> &'static str {
        match self {
            Self::SixtyFourBit => "rusplay",
            Self::ThirtyTwoBit => "rusplay/lib32",
        }
    }

    const fn build_directory(self) -> &'static str {
        match self {
            Self::SixtyFourBit => "target/release",
            Self::ThirtyTwoBit => "target/i686-unknown-linux-gnu/release",
        }
    }

    const fn build_target(self) -> &'static [&'static str] {
        match self {
            Self::SixtyFourBit => &[],
            Self::ThirtyTwoBit => &["--target", X86_TARGET],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum X86Gap {
    StandardLibrary,
    Linker,
}

impl fmt::Display for X86Gap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::StandardLibrary => {
                "Rust has no i686-unknown-linux-gnu standard library here \
                 (`rustup target add i686-unknown-linux-gnu`, or lib32-rust-libs on Arch)"
            }

            Self::Linker => {
                "the C toolchain cannot link a 32-bit library \
                 (on Arch, lib32-glibc and lib32-gcc-libs from multilib)"
            }
        })
    }
}

fn manifest(process: GameProcess, library: &Path) -> String {
    format!(
        r#"{{
    "file_format_version": "1.2.1",
    "layer": {{
        "name": "{name}",
        "type": "GLOBAL",
        "library_path": "{library}",
        "library_arch": "{arch}",
        "api_version": "1.3.0",
        "implementation_version": "1",
        "description": "Rusplay game capture: hands presented swapchain images to the Rusplay host",
        "enable_environment": {{
            "{ENABLE_VARIABLE}": "1"
        }},
        "disable_environment": {{
            "{DISABLE_VARIABLE}": "1"
        }}
    }}
}}
"#,
        name = process.layer_name(),
        library = json_string(&library.to_string_lossy()),
        arch = process.library_arch(),
    )
}

fn json_string(text: &str) -> String {
    text.chars()
        .flat_map(|character| match character {
            '"' => vec!['\\', '"'],
            '\\' => vec!['\\', '\\'],
            other => vec![other],
        })
        .collect()
}

fn data_home() -> Result<PathBuf, XtaskError> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local/share"))
        })
        .ok_or(XtaskError::DataHomeMissing)
}

fn install_file(from: &Path, to: &Path) -> Result<(), XtaskError> {
    let parent = to.parent().unwrap_or(to);

    fs::create_dir_all(parent).map_err(|source| XtaskError::CreateDirectory {
        path: parent.to_path_buf(),
        source,
    })?;

    let staged = to.with_extension("staged");

    fs::copy(from, &staged).map_err(|source| XtaskError::Copy {
        from: from.to_path_buf(),
        to: staged.clone(),
        source,
    })?;
    fs::rename(&staged, to).map_err(|source| XtaskError::Copy {
        from: staged,
        to: to.to_path_buf(),
        source,
    })
}

fn x86_gap() -> Result<Option<X86Gap>, XtaskError> {
    let located =
        capture(at_root("rustc").args(["--print", "target-libdir", "--target", X86_TARGET]))?;
    let libraries = String::from_utf8_lossy(&located.stdout);

    if !Path::new(libraries.trim()).is_dir() {
        return Ok(Some(X86Gap::StandardLibrary));
    }

    let scratch = tempfile::tempdir().map_err(XtaskError::ScratchFile)?;
    let source = scratch.path().join("probe.rs");

    fs::write(&source, "").map_err(XtaskError::ScratchFile)?;

    let linked = capture(
        at_root("rustc")
            .args([
                "--crate-type",
                "cdylib",
                "--target",
                X86_TARGET,
                "--out-dir",
            ])
            .arg(scratch.path())
            .arg(&source),
    );

    match linked {
        Ok(_) => Ok(None),
        Err(XtaskError::CommandFailed { .. }) => Ok(Some(X86Gap::Linker)),
        Err(error) => Err(error),
    }
}

fn install_for(process: GameProcess, data: &Path) -> Result<(), XtaskError> {
    let library = data.join(process.library_directory()).join(LIBRARY_NAME);
    let manifest_path = data
        .join("vulkan/implicit_layer.d")
        .join(process.manifest_name());

    step(&format!(
        "build the {}-bit game capture layer",
        process.library_arch()
    ));
    run(at_root("cargo")
        .args(["build", "--release", "-p", "rusplay-vklayer"])
        .args(process.build_target()))?;

    step(&format!("install the {}-bit layer", process.library_arch()));
    install_file(
        &root().join(process.build_directory()).join(LIBRARY_NAME),
        &library,
    )?;

    let parent = manifest_path.parent().unwrap_or(&manifest_path);

    fs::create_dir_all(parent).map_err(|source| XtaskError::CreateDirectory {
        path: parent.to_path_buf(),
        source,
    })?;
    fs::write(&manifest_path, manifest(process, &library)).map_err(|source| XtaskError::Write {
        path: manifest_path.clone(),
        source,
    })?;

    println!("{}", library.display());
    println!("{}", manifest_path.display());
    Ok(())
}

pub fn install() -> Result<(), XtaskError> {
    let data = data_home()?;

    install_for(GameProcess::SixtyFourBit, &data)?;

    match x86_gap()? {
        None => install_for(GameProcess::ThirtyTwoBit, &data)?,

        Some(gap) => {
            println!("skipped the 32-bit layer, so 32-bit games are not captured: {gap}");
        }
    }

    println!("launch a game with {ENABLE_VARIABLE}=1 to capture it");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGED: [(GameProcess, &str, &str); 2] = [
        (
            GameProcess::SixtyFourBit,
            "/usr/lib/rusplay/librusplay_vklayer.so",
            "dist/vulkan/rusplay_game_capture.json",
        ),
        (
            GameProcess::ThirtyTwoBit,
            "/usr/lib32/rusplay/librusplay_vklayer.so",
            "dist/vulkan/rusplay_game_capture.x86.json",
        ),
    ];

    #[test]
    fn the_packaged_manifests_are_the_ones_install_writes() {
        for (process, library, path) in PACKAGED {
            let packaged = fs::read_to_string(root().join(path)).unwrap();

            assert_eq!(packaged, manifest(process, Path::new(library)));
            assert!(path.ends_with(process.manifest_name()));
        }
    }

    #[test]
    fn each_manifest_names_its_own_layer_and_architecture() {
        let library = Path::new(LIBRARY_NAME);

        let wide = manifest(GameProcess::SixtyFourBit, library);
        let narrow = manifest(GameProcess::ThirtyTwoBit, library);

        assert!(wide.contains(r#""library_arch": "64","#));
        assert!(wide.contains(r#""name": "VK_LAYER_RUSPLAY_game_capture","#));
        assert!(narrow.contains(r#""library_arch": "32","#));
        assert!(narrow.contains(r#""name": "VK_LAYER_RUSPLAY_game_capture_x86","#));
    }

    #[test]
    fn the_thirty_two_bit_build_lands_where_install_looks() {
        let process = GameProcess::ThirtyTwoBit;

        assert_eq!(process.build_target(), ["--target", X86_TARGET]);
        assert!(process.build_directory().contains(X86_TARGET));
    }

    #[test]
    fn library_paths_are_escaped_for_json() {
        let written = manifest(
            GameProcess::SixtyFourBit,
            Path::new(r#"/home/a "b"\c/librusplay_vklayer.so"#),
        );

        assert!(written.contains(r#""library_path": "/home/a \"b\"\\c/librusplay_vklayer.so","#));
        assert!(written.contains(r#""RUSPLAY_GAME_CAPTURE": "1""#));
    }
}
