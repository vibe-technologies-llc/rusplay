#![recursion_limit = "256"]

mod announce;
mod audio;
mod bitrate;
mod clipboard;
mod clock;
mod color;
mod cursor;
mod decode;
mod display;
mod error;
mod formats;
#[cfg(test)]
mod hardware;
mod host_book;
mod host_displays;
mod input;
mod link_test;
mod live;
mod microphone;
mod name;
mod packet_dump;
mod present;
mod quality;
mod receive;
mod resize;
mod session;
mod sink;
mod slot;
mod stats;
mod stats_json;
#[cfg(test)]
mod testing;
#[cfg(feature = "window")]
mod window;

pub use rusplay_audio::{AudioInput, AudioOutput, AudioOutputStats};
pub use rusplay_clipboard::{
    BackendKind, ClipboardBackend, ClipboardError, ClipboardPolicy, ClipboardState, FocusClipboard,
    FocusClipboardHandle, MemoryClipboard,
};
#[cfg(all(feature = "window", target_os = "linux"))]
pub use rusplay_clipboard::{DataControl, DataControlOptions};
#[cfg(all(feature = "window", windows))]
pub use rusplay_clipboard::{Win32Clipboard, Win32ClipboardOptions};
pub use rusplay_core::{StatsPhase, StatsSchedule, unix_millis_now};
#[cfg(feature = "window")]
pub use rusplay_input::capture::{ActivePointer, ClientAction, EscapeHold, HoldEffect};
pub use rusplay_net::{
    DiscoveredHost, DiscoveryBrowser, DiscoveryOptions, MAX_PEER_NAME_BYTES, PeerRecord,
    PeerSecret, Pin,
};
pub use rusplay_protocol::{
    ClientDisplay, CursorImage, DisplaySelection, HostDisplay, HostDisplays, HostId,
    QualityDecibels, QualityPlanes, QualityReport, QualityUnavailableReason, StreamDescription,
};
pub use rusplay_scale::{ColorVolume, OutputLight};

#[cfg(target_os = "linux")]
pub use crate::display::{OutputDisplay, query_display, query_outputs, query_target};
#[cfg(feature = "window")]
pub use crate::window::{
    HoldIndicator, HoldLabel, LogicalArea, OverlayText, PresentationFlags, PresentationStats,
    StreamWindow, WindowLayout, WindowSink, WindowTarget,
};
pub use crate::{
    announce::announced_display,
    audio::default_audio_output,
    clipboard::ClipboardOpener,
    color::FrameColor,
    cursor::{CursorState, LatestCursor},
    display::{DisplayImage, LuminanceRange, Luminances, current_display, resolve_target},
    error::{ClientError, Stage},
    formats::{decoder_formats, resolve_decoder},
    host_book::{HostBook, SavedHost},
    input::InputHandle,
    link_test::{
        LinkTest, LinkTestOutcome, LinkTestPhase, LinkTestPlan, LinkTestProgress, LinkTestResult,
        LinkTestStepResult, LinkTestVerdict, ProbeSample,
    },
    microphone::default_microphone,
    quality::QualityState,
    session::{ClientSession, ClientStream, Credentials, Gpu},
    sink::{FrameSink, LatestFrame, PresentedFrame},
    stats::ClientStats,
    stats_json::stats_json_line,
};
