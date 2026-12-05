#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

#[cfg(unix)]
const OWNER_ONLY_DIRECTORY: u32 = 0o700;
#[cfg(unix)]
const OWNER_ONLY_FILE: u32 = 0o600;

pub fn write_owner_only(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        owner_only_directory_builder().create(parent)?;
    }

    let staging = path.with_added_extension("new");

    match fs::remove_file(&staging) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => return Err(source),
        _ => {}
    }

    let mut options = OpenOptions::new();

    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(OWNER_ONLY_FILE);

    let mut file = options.open(&staging)?;

    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&staging, path)
}

fn owner_only_directory_builder() -> fs::DirBuilder {
    let mut builder = fs::DirBuilder::new();

    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(OWNER_ONLY_DIRECTORY);
    builder
}

pub fn read_regular(path: &Path) -> io::Result<String> {
    let mut options = OpenOptions::new();

    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);

    let mut file = options.open(path)?;

    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }

    let mut text = String::new();

    file.read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn planted_staging_files_and_symlinks_cannot_change_the_mode_or_target() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("token.txt");
        let staging = path.with_added_extension("new");

        fs::write(&staging, "public").unwrap();
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o666)).unwrap();
        write_owner_only(&path, "secret").unwrap();

        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            OWNER_ONLY_FILE
        );

        symlink(&path, &staging).unwrap();
        write_owner_only(&path, "replacement").unwrap();

        assert_eq!(read_regular(&path).unwrap(), "replacement");
    }

    #[cfg(unix)]
    #[test]
    fn reading_a_symlink_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("secret");
        let link = directory.path().join("link");

        write_owner_only(&path, "secret").unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();

        assert!(read_regular(&link).is_err());
    }

    #[test]
    fn a_planted_staging_file_is_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("token.txt");

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path.with_added_extension("new"), "public").unwrap();
        write_owner_only(&path, "secret").unwrap();

        assert_eq!(read_regular(&path).unwrap(), "secret");
    }

    #[test]
    fn reading_a_directory_is_rejected() {
        let directory = tempfile::tempdir().unwrap();

        assert!(read_regular(directory.path()).is_err());
    }
}
