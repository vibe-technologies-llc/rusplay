#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use self::unix::{FILE_NAME, Listener, Stream, connect};
#[cfg(windows)]
pub use self::windows::{FILE_NAME, Listener, Stream, connect};
