#![recursion_limit = "256"]

mod accept;
mod audio;
mod canvas;
mod capture;
mod clipboard;
mod clock;
mod control;
mod cover;
mod cursor;
mod datagrams;
mod desktop;
#[cfg(target_os = "linux")]
mod display;
mod displays;
mod encode;
mod error;
mod formats;
#[cfg(all(feature = "pipewire", target_os = "linux"))]
mod game;
mod gpu;
mod handoff;
#[cfg(test)]
mod hardware;
mod input;
mod link;
mod mailbox;
mod microphone;
mod negotiate;
mod outbox;
mod picture;
mod pipeline;
#[cfg(target_os = "linux")]
mod portal;
mod probe;
mod quality;
mod responder;
mod route;
mod send;
mod service;
mod session;
mod shared;
mod source;
mod stats;
mod stats_json;
#[cfg(test)]
mod tests;
mod tuning;
mod upload;
mod virtual_output;
#[cfg(windows)]
mod windows;

pub use rusplay_capture::{DrmFourcc, Frame, FrameBuffer};
pub use rusplay_clipboard::{BackendKind, ClipboardError, ClipboardState};
pub use rusplay_core::{
    CodecFormat, FormatOffer, JsonLine, StatsPhase, StatsSchedule, unix_millis_now,
};
pub use rusplay_net::{
    DiscoveryResponder, NetError, PeerRecord, PeerStore, Pin, load_or_create_host_id,
};
pub use rusplay_protocol::{HostId, PeerId};

#[cfg(target_os = "linux")]
pub use crate::source::open_portal_capture;
#[cfg(windows)]
pub use crate::windows::open_desktop_capture;
pub use crate::{
    accept::{Admission, Client},
    audio::{AudioSource, AudioSourceFactory},
    clipboard::ClipboardOpener,
    cover::{Cover, DesktopCover},
    desktop::{DesktopHost, open_desktop},
    error::{HostError, Stage},
    formats::{encoder_formats, resolve_encoder},
    gpu::Gpu,
    input::{InputFeed, InputTarget},
    microphone::MicrophoneOutputFactory,
    negotiate::NegotiatedFormat,
    responder::Responder,
    service::{HostEvent, HostService, PinRenewer, StreamSnapshot},
    session::{HostSession, HostStream},
    source::{CaptureFeed, FrameSource},
    stats::HostStats,
    stats_json::host_stats_json_line,
};
