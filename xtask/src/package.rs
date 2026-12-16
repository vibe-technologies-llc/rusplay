use std::{
    fs::{self, File},
    io::{self, BufWriter},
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub source: PathBuf,
}

pub fn package_windows() -> Result<(), XtaskError> {
    step("windows release build");
    run(at_root("cargo").args(build_args(cfg!(windows))))?;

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
