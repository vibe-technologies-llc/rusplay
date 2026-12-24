use std::{
    fs::{self, File, OpenOptions},
    io,
    os::windows::io::IntoRawHandle,
    path::{Path, PathBuf},
};

use windows_sys::Win32::System::Console::{
    FreeConsole, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};

use super::AutostartError;
use crate::pin_file;

const LOG_FILE_NAME: &str = "hostd.log";

pub fn log_path() -> Result<PathBuf, AutostartError> {
    pin_file::runtime_dir_from_process()
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("rusplay").join(LOG_FILE_NAME))
        .ok_or(AutostartError::NoRuntimeDirectory)
}

pub fn detach() -> Result<(), AutostartError> {
    let path = log_path()?;
    let log = open_log(&path).map_err(|source| AutostartError::LogOpen { path, source })?;
    let errors = log.try_clone().map_err(AutostartError::Redirect)?;

    redirect(STD_OUTPUT_HANDLE, log)?;
    redirect(STD_ERROR_HANDLE, errors)?;

    unsafe { FreeConsole() };

    Ok(())
}

fn open_log(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    File::create(path)?;
    OpenOptions::new().append(true).open(path)
}

fn redirect(stream: u32, file: File) -> Result<(), AutostartError> {
    let set = unsafe { SetStdHandle(stream, file.into_raw_handle()) };

    if set == 0 {
        return Err(AutostartError::Redirect(io::Error::last_os_error()));
    }

    Ok(())
}
