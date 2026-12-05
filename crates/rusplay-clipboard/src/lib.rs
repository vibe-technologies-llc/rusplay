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

#[cfg(all(feature = "portal", target_os = "linux"))]
pub use ashpd::desktop::clipboard::Clipboard;

#[cfg(all(feature = "wayland", target_os = "linux"))]
pub use crate::data_control::{DataControl, DataControlOptions, probe as probe_data_control};
#[cfg(all(feature = "portal", target_os = "linux"))]
pub use crate::portal::{PortalClipboard, PortalStep, request_clipboard};
pub use crate::{
    backend::{BackendKind, ClipboardBackend, ClipboardState},
    error::ClipboardError,
    focus::{FocusClipboard, FocusClipboardHandle, Offer},
    link::ClipboardLink,
    memory::MemoryClipboard,
    sync::{ClipboardPolicy, ClipboardSync, Disposition},
};
