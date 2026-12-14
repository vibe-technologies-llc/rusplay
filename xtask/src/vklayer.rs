use std::{
    env, fs,
    path::{Path, PathBuf},
};

use crate::{
    error::XtaskError,
    process::{at_root, root, run, step},
};

const LAYER_NAME: &str = "VK_LAYER_RUSPLAY_game_capture";
const LIBRARY_NAME: &str = "librusplay_vklayer.so";
const MANIFEST_NAME: &str = "rusplay_game_capture.json";
const ENABLE_VARIABLE: &str = "RUSPLAY_GAME_CAPTURE";
const DISABLE_VARIABLE: &str = "RUSPLAY_GAME_CAPTURE_DISABLE";

fn manifest(library: &Path) -> String {
    format!(
        r#"{{
    "file_format_version": "1.2.0",
    "layer": {{
        "name": "{LAYER_NAME}",
        "type": "GLOBAL",
        "library_path": "{library}",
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
        library = json_string(&library.to_string_lossy()),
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

pub fn install() -> Result<(), XtaskError> {
    step("build the game capture layer");
    run(at_root("cargo").args(["build", "--release", "-p", "rusplay-vklayer"]))?;

    let data = data_home()?;
    let library = data.join("rusplay").join(LIBRARY_NAME);
    let manifest_path = data.join("vulkan/implicit_layer.d").join(MANIFEST_NAME);

    step("install the layer");
    install_file(&root().join("target/release").join(LIBRARY_NAME), &library)?;

    let parent = manifest_path.parent().unwrap_or(&manifest_path);

    fs::create_dir_all(parent).map_err(|source| XtaskError::CreateDirectory {
        path: parent.to_path_buf(),
        source,
    })?;
    fs::write(&manifest_path, manifest(&library)).map_err(|source| XtaskError::Write {
        path: manifest_path.clone(),
        source,
    })?;

    println!("{}", library.display());
    println!("{}", manifest_path.display());
    println!("launch a game with {ENABLE_VARIABLE}=1 to capture it");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGED_LIBRARY: &str = "/usr/lib/rusplay/librusplay_vklayer.so";
    const PACKAGED_MANIFEST: &str = "dist/vulkan/rusplay_game_capture.json";

    #[test]
    fn the_packaged_manifest_is_the_one_install_writes() {
        let packaged = fs::read_to_string(root().join(PACKAGED_MANIFEST)).unwrap();

        assert_eq!(packaged, manifest(Path::new(PACKAGED_LIBRARY)));
    }

    #[test]
    fn library_paths_are_escaped_for_json() {
        let written = manifest(Path::new(r#"/home/a "b"\c/librusplay_vklayer.so"#));

        assert!(written.contains(r#""library_path": "/home/a \"b\"\\c/librusplay_vklayer.so","#));
        assert!(written.contains(r#""RUSPLAY_GAME_CAPTURE": "1""#));
        assert!(written.contains(LAYER_NAME));
    }
}
