mod backend;
#[cfg(all(feature = "wayland", target_os = "linux"))]
mod data_control;
mod error;
mod focus;
mod link;
mod memory;
#[cfg(all(feature = "portal", target_os = "linux"))]
mod portal;
mod sync;
#[cfg(all(any(feature = "wayland", feature = "portal"), target_os = "linux"))]
mod transfer;
#[cfg(all(feature = "win32", windows))]
mod win32;
#[cfg(any(all(feature = "win32", windows), all(test, feature = "win32")))]
mod win32_text;

#[cfg(all(feature = "portal", target_os = "linux"))]
pub use ashpd::desktop::clipboard::Clipboard;

#[cfg(all(feature = "wayland", target_os = "linux"))]
pub use crate::data_control::{DataControl, DataControlOptions, probe as probe_data_control};
#[cfg(all(feature = "portal", target_os = "linux"))]
pub use crate::portal::{PortalClipboard, PortalStep, request_clipboard};
#[cfg(all(feature = "win32", windows))]
pub use crate::win32::{Win32Clipboard, Win32ClipboardOptions};
pub use crate::{
    backend::{BackendKind, ClipboardBackend, ClipboardState},
    error::ClipboardError,
    focus::{FocusClipboard, FocusClipboardHandle, Offer},
    link::ClipboardLink,
    memory::MemoryClipboard,
    sync::{ClipboardPolicy, ClipboardSync, Disposition},
};
