mod cursor;
mod desktop;
#[cfg(windows)]
mod dxgi;
mod error;
#[cfg(target_os = "linux")]
mod game;
mod handoff;
#[cfg(all(test, windows))]
mod hardware;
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
#[cfg(any(windows, test))]
mod window;

#[cfg(target_os = "linux")]
pub use rusplay_config::PassThroughColor;
pub use rusplay_core::{BufferLease, DrmFourcc, Frame, FrameBuffer, Plane, ShmBytes};
#[cfg(target_os = "linux")]
pub use rusplay_gamecap::SocketAddress as GameSocketAddress;

#[cfg(all(feature = "pipewire", target_os = "linux"))]
pub use crate::pipewire::{PipeWireCapture, StreamOptions, StreamTarget, default_formats};
pub use crate::{
    cursor::{
        CursorBitmap, CursorObservation, CursorPixelOrder, CursorPixels, CursorShape,
        CursorTracker, CursorUpdate,
    },
    desktop::{
        DESKTOP_FOURCC, OutputColor, PointerKind, PointerShape, SCRGB_FOURCC, UNORM16_FOURCC,
        bytes_per_pixel,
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
#[cfg(windows)]
pub use crate::{
    dxgi::{DxgiCapture, DxgiOptions, DxgiOutput, WindowOptions, check_source, desktop_outputs},
    window::{DesktopArea, SourceArea},
};
#[cfg(target_os = "linux")]
pub use crate::{
    game::{
        GAME_FORMATS, GameCapture, GameFrame, GameOptions, GameStats,
        describe as describe_game_color, interpret_pass_through,
    },
    portal::{PortalSession, PortalStream, SharedScreencast, portal_resolution},
    token::{RestoreTokenStore, default_path as default_restore_token_path},
};

pub trait CaptureSource {
    fn next_frame(&mut self) -> Result<Frame, CaptureError>;

    fn cursor_feed(&self) -> Option<Subscriber<CursorUpdate>> {
        None
    }
}
