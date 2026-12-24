use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, BufWriter, Read},
    path::{Path, PathBuf},
};

use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::{
    error::XtaskError,
    process::{at_root, root, run, step},
};

pub const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";

pub const WINDOWS_FEATURES: [&str; 12] = [
    "rusplay-app/cpal",
    "rusplay-app/flac",
    "rusplay-app/input",
    "rusplay-app/mediafoundation",
    "rusplay-app/nvenc",
    "rusplay-app/software",
    "rusplay-app/wasapi",
    "rusplay-hostd/flac",
    "rusplay-hostd/input",
    "rusplay-hostd/mediafoundation",
    "rusplay-hostd/nvenc",
    "rusplay-hostd/wasapi",
];

const BINARIES: [&str; 2] = ["rusplay.exe", "rusplay-hostd.exe"];

const DOCUMENTS: [(&str, &str); 3] = [
    ("LICENSE", "LICENSE"),
    (
        "Inter-OFL.txt",
        "crates/rusplay-client/assets/fonts/Inter-OFL.txt",
    ),
    (
        "JetBrainsMono-OFL.txt",
        "crates/rusplay-client/assets/fonts/JetBrainsMono-OFL.txt",
    ),
];

const SHADERS_VARIABLE: &str = "GPUI_SHADERS_DIR";

const SHADER_MODULES: [&str; 8] = [
    "quad",
    "opaque_quad",
    "shadow",
    "path_tile",
    "underline",
    "monochrome_sprite",
    "subpixel_sprite",
    "polychrome_sprite",
];

const SHADER_STAGES: [&str; 2] = ["vs", "ps"];

const SHADER_MAGIC: &[u8; 4] = b"DXBC";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub source: PathBuf,
}

pub fn package_windows() -> Result<(), XtaskError> {
    let shaders = shader_directory(env::var_os(SHADERS_VARIABLE), cfg!(windows))?;
    let mut build = at_root("cargo");

    build.args(build_args(cfg!(windows)));

    if let Some(shaders) = shaders {
        build.env(SHADERS_VARIABLE, shaders);
    }

    step("windows release build");
    run(&mut build)?;

    let version = env!("CARGO_PKG_VERSION");
    let directory = root().join("target").join("package");

    let archive = directory.join(format!("{}.zip", folder_name(version)));

    step("windows archive");
    fs::create_dir_all(&directory).map_err(|source| XtaskError::CreateDirectory {
        path: directory.clone(),
        source,
    })?;
    write_archive(&archive, &entries(root(), version))?;

    println!("{}", archive.display());
    Ok(())
}

pub fn build_args(native: bool) -> Vec<String> {
    let mut args = Vec::new();

    if !native {
        args.push("xwin".to_owned());
    }

    args.extend(
        [
            "build",
            "--release",
            "--target",
            WINDOWS_TARGET,
            "-p",
            "rusplay-app",
            "-p",
            "rusplay-hostd",
            "--features",
        ]
        .map(str::to_owned),
    );
    args.push(WINDOWS_FEATURES.join(","));

    args
}

pub fn shader_directory(
    configured: Option<OsString>,
    native: bool,
) -> Result<Option<PathBuf>, XtaskError> {
    let Some(configured) = configured else {
        return if native {
            Ok(None)
        } else {
            Err(XtaskError::ShaderDirectoryUnset)
        };
    };
    let configured = PathBuf::from(configured);
    let directory = std::path::absolute(&configured).map_err(|source| XtaskError::Read {
        path: configured,
        source,
    })?;

    if !directory.is_dir() {
        return Err(XtaskError::ShaderDirectoryMissing { path: directory });
    }

    for name in shader_names() {
        check_shader(&directory.join(name))?;
    }

    Ok(Some(directory))
}

fn shader_names() -> impl Iterator<Item = String> {
    SHADER_MODULES.into_iter().flat_map(|module| {
        SHADER_STAGES
            .into_iter()
            .map(move |stage| format!("{module}_{stage}.cso"))
    })
}

fn check_shader(path: &Path) -> Result<(), XtaskError> {
    let mut magic = Vec::new();

    let read = File::open(path)
        .and_then(|file| file.take(SHADER_MAGIC.len() as u64).read_to_end(&mut magic));

    match read {
        Err(source) if source.kind() == io::ErrorKind::NotFound => Err(XtaskError::ShaderMissing {
            path: path.to_owned(),
        }),
        Err(source) => Err(XtaskError::Read {
            path: path.to_owned(),
            source,
        }),
        Ok(_) if magic != SHADER_MAGIC => Err(XtaskError::ShaderNotCompiled {
            path: path.to_owned(),
        }),
        Ok(_) => Ok(()),
    }
}

pub fn folder_name(version: &str) -> String {
    format!("rusplay-{version}-windows-x86_64")
}

pub fn entries(root: &Path, version: &str) -> Vec<Entry> {
    let folder = folder_name(version);
    let binaries = root.join("target").join(WINDOWS_TARGET).join("release");

    let built = BINARIES.into_iter().map(|name| Entry {
        name: format!("{folder}/{name}"),
        source: binaries.join(name),
    });
    let documents = DOCUMENTS.into_iter().map(|(name, path)| Entry {
        name: format!("{folder}/{name}"),
        source: root.join(path),
    });

    built.chain(documents).collect()
}

pub fn write_archive(path: &Path, entries: &[Entry]) -> Result<(), XtaskError> {
    let file = File::create(path).map_err(|source| XtaskError::Write {
        path: path.to_owned(),
        source,
    })?;
    let mut archive = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);

    for entry in entries {
        let mut source = File::open(&entry.source).map_err(|source| XtaskError::Read {
            path: entry.source.clone(),
            source,
        })?;

        archive
            .start_file(entry.name.as_str(), options)
            .map_err(|source| XtaskError::Archive {
                path: path.to_owned(),
                source,
            })?;
        io::copy(&mut source, &mut archive).map_err(|source| XtaskError::Write {
            path: path.to_owned(),
            source,
        })?;
    }

    archive.finish().map_err(|source| XtaskError::Archive {
        path: path.to_owned(),
        source,
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use zip::ZipArchive;

    use super::*;

    const SHADERS_GPUI_REVISION: &str = "1595841379ee08c06aa439d4351b5d327e0c0c1e";

    fn shader_fixture() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();

        for name in shader_names() {
            fs::write(directory.path().join(name), b"DXBC and the rest").unwrap();
        }

        directory
    }

    fn check(directory: &Path, native: bool) -> Result<Option<PathBuf>, XtaskError> {
        shader_directory(Some(directory.into()), native)
    }

    #[test]
    fn a_complete_shader_directory_is_passed_on_absolute() {
        let directory = shader_fixture();

        let checked = check(directory.path(), false).unwrap().unwrap();

        assert!(checked.is_absolute());
        assert_eq!(checked, directory.path());
        assert_eq!(shader_names().count(), 16);
    }

    #[test]
    fn only_a_cross_build_needs_the_shader_directory() {
        assert!(matches!(shader_directory(None, true), Ok(None)));
        assert!(matches!(
            shader_directory(None, false),
            Err(XtaskError::ShaderDirectoryUnset)
        ));
    }

    #[test]
    fn a_shader_directory_that_is_not_there_is_refused() {
        let directory = shader_fixture();
        let absent = directory.path().join("absent");

        let error = check(&absent, true).unwrap_err();

        assert!(matches!(
            error,
            XtaskError::ShaderDirectoryMissing { path } if path == absent
        ));
    }

    #[test]
    fn a_missing_shader_is_named() {
        let directory = shader_fixture();
        let shader = directory.path().join("shadow_ps.cso");

        fs::remove_file(&shader).unwrap();

        let error = check(directory.path(), false).unwrap_err();

        assert!(matches!(
            error,
            XtaskError::ShaderMissing { path } if path == shader
        ));
    }

    #[test]
    fn the_empty_placeholder_of_a_debug_cross_build_is_refused() {
        let directory = shader_fixture();
        let shader = directory.path().join("quad_vs.cso");

        fs::write(&shader, []).unwrap();

        let error = check(directory.path(), false).unwrap_err();

        assert!(matches!(
            error,
            XtaskError::ShaderNotCompiled { path } if path == shader
        ));
    }

    #[test]
    fn the_shader_list_belongs_to_the_pinned_gpui() {
        let manifest = fs::read_to_string(root().join("Cargo.toml")).unwrap();

        assert_eq!(
            manifest.matches(SHADERS_GPUI_REVISION).count(),
            2,
            "gpui moved: check the shader list against gpui_renderer_d3d11/build.rs"
        );
    }

    #[test]
    fn a_cross_build_goes_through_xwin_and_a_native_one_does_not() {
        let cross = build_args(false);
        let native = build_args(true);

        assert_eq!(cross[0], "xwin");
        assert_eq!(native[0], "build");
        assert_eq!(&cross[1..], &native[..]);
        assert!(
            native
                .windows(2)
                .any(|pair| pair == ["--target", WINDOWS_TARGET])
        );
    }

    #[test]
    fn the_features_cover_both_binaries_and_no_linux_backend() {
        for feature in WINDOWS_FEATURES {
            let (package, name) = feature.split_once('/').unwrap();

            assert!(
                ["rusplay-app", "rusplay-hostd"].contains(&package),
                "{feature}"
            );
            assert!(
                !["ffmpeg", "pipewire", "vaapi", "nvdec", "software-encoders"].contains(&name),
                "{feature}"
            );
        }
    }

    #[test]
    fn every_document_exists_in_the_repository() {
        for (_, path) in DOCUMENTS {
            assert!(root().join(path).is_file(), "{path}");
        }
    }

    #[test]
    fn the_archive_holds_every_entry_under_one_folder() {
        let directory = tempfile::tempdir().unwrap();

        let first = directory.path().join("first.txt");
        let second = directory.path().join("second.txt");
        let archive = directory.path().join("out.zip");

        fs::write(&first, "one").unwrap();
        fs::write(&second, "two").unwrap();

        let entries = [
            Entry {
                name: "rusplay-0.1.0-windows-x86_64/first.txt".to_owned(),
                source: first,
            },
            Entry {
                name: "rusplay-0.1.0-windows-x86_64/second.txt".to_owned(),
                source: second,
            },
        ];

        write_archive(&archive, &entries).unwrap();

        let mut read = ZipArchive::new(File::open(&archive).unwrap()).unwrap();
        let mut text = String::new();

        read.by_name("rusplay-0.1.0-windows-x86_64/second.txt")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();

        assert_eq!(read.len(), 2);
        assert_eq!(text, "two");
    }

    #[test]
    fn a_missing_source_is_a_read_error() {
        let directory = tempfile::tempdir().unwrap();

        let entries = [Entry {
            name: "missing".to_owned(),
            source: directory.path().join("missing"),
        }];

        let error = write_archive(&directory.path().join("out.zip"), &entries).unwrap_err();

        assert!(matches!(error, XtaskError::Read { .. }));
    }

    #[test]
    fn entries_name_the_binaries_and_the_licences() {
        let names: Vec<String> = entries(Path::new("/repo"), "1.2.3")
            .into_iter()
            .map(|entry| entry.name)
            .collect();

        assert_eq!(
            names,
            [
                "rusplay-1.2.3-windows-x86_64/rusplay.exe",
                "rusplay-1.2.3-windows-x86_64/rusplay-hostd.exe",
                "rusplay-1.2.3-windows-x86_64/LICENSE",
                "rusplay-1.2.3-windows-x86_64/Inter-OFL.txt",
                "rusplay-1.2.3-windows-x86_64/JetBrainsMono-OFL.txt",
            ]
        );
    }
}
