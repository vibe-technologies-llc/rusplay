use std::{
    fs, io,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::Path,
};

use crate::control::ControlError;

pub const FILE_NAME: &str = "control.sock";
const DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;

pub type Stream = UnixStream;

#[derive(Debug)]
pub struct Listener {
    inner: UnixListener,
}

impl Listener {
    pub fn bind(path: &Path) -> Result<Self, ControlError> {
        if let Some(parent) = path.parent() {
            private_directory(parent)?;
        }

        remove_stale(path)?;

        let bind_error = |source| ControlError::Bind {
            path: path.to_owned(),
            source,
        };
        let inner = UnixListener::bind(path).map_err(bind_error)?;

        fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_MODE))
            .and_then(|()| inner.set_nonblocking(true))
            .map_err(bind_error)?;

        Ok(Self { inner })
    }

    pub fn accept(&self) -> io::Result<Stream> {
        self.inner.accept().map(|(stream, _)| stream)
    }

    #[allow(clippy::unused_self)]
    pub fn authorize(&self, stream: &Stream) -> io::Result<()> {
        let credentials = rustix::net::sockopt::socket_peercred(stream)?;

        if credentials.uid != rustix::process::geteuid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "control peer uid differs from the daemon",
            ));
        }

        Ok(())
    }
}

fn private_directory(directory: &Path) -> Result<(), ControlError> {
    let directory_error = |source| ControlError::CreateDirectory {
        path: directory.to_owned(),
        source,
    };

    fs::DirBuilder::new()
        .recursive(true)
        .mode(DIRECTORY_MODE)
        .create(directory)
        .map_err(directory_error)?;

    let metadata = fs::symlink_metadata(directory).map_err(directory_error)?;

    if !metadata.is_dir()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(directory_error(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "control directory must be owned by this user with mode 0700",
        )));
    }

    Ok(())
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    UnixStream::connect(path)
}

pub fn remove_stale(path: &Path) -> Result<(), ControlError> {
    let io_error = |source| ControlError::Io {
        path: path.to_owned(),
        source,
    };
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(io_error(source)),
    };

    if !metadata.file_type().is_socket() {
        return Err(ControlError::NotASocket {
            path: path.to_owned(),
        });
    }

    match UnixStream::connect(path) {
        Ok(_) => Err(ControlError::AlreadyRunning {
            path: path.to_owned(),
        }),

        Err(source) if source.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(path).map_err(io_error)
        }

        Err(source) => Err(io_error(source)),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn a_stale_socket_is_removed_and_a_live_one_or_a_file_is_refused() {
        let directory = TempDir::new().unwrap();
        let stale = directory.path().join("stale.sock");
        let live = directory.path().join("live.sock");
        let plain = directory.path().join("plain");

        drop(UnixListener::bind(&stale).unwrap());

        let _listener = UnixListener::bind(&live).unwrap();

        fs::write(&plain, "x").unwrap();

        assert!(stale.exists());

        remove_stale(&stale).unwrap();

        assert!(!stale.exists());
        assert!(matches!(
            remove_stale(&live),
            Err(ControlError::AlreadyRunning { .. })
        ));
        assert!(matches!(
            remove_stale(&plain),
            Err(ControlError::NotASocket { .. })
        ));
        assert!(remove_stale(&directory.path().join("absent")).is_ok());
    }
}
