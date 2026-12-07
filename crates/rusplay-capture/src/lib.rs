mod cursor;
mod error;
mod handoff;
mod lease;
mod modifier;
mod output;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
mod pipewire;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
mod pool;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
mod token;

pub use rusplay_core::{BufferLease, DrmFourcc, Frame, FrameBuffer, Plane, ShmBytes};

#[cfg(all(feature = "pipewire", target_os = "linux"))]
pub use crate::pipewire::{PipeWireCapture, StreamOptions, StreamTarget, default_formats};
pub use crate::{
    cursor::{
        CursorBitmap, CursorObservation, CursorPixelOrder, CursorPixels, CursorShape,
        CursorTracker, CursorUpdate,
    },
    error::CaptureError,
    handoff::{Publisher, Received, Signal, Subscriber, latest},
    lease::ShmFallback,
    modifier::{
        DEFAULT_MODIFIERS, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, FormatModifiers,
        choose_modifier, modifiers_for,
    },
    output::{OutputOffer, OutputRequest, SourceRefresh},
};
#[cfg(target_os = "linux")]
pub use crate::{
    portal::{PortalSession, PortalStream, SharedScreencast, portal_resolution},
    token::{RestoreTokenStore, default_path as default_restore_token_path},
};

pub trait CaptureSource {
    fn next_frame(&mut self) -> Result<Frame, CaptureError>;

    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        None
    }
}
