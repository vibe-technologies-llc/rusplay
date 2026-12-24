mod address;
#[cfg(target_os = "linux")]
mod channel;
mod color;
mod error;
#[cfg(target_os = "linux")]
mod fence;
mod message;
mod wire;

pub use crate::{
    address::SocketAddress,
    color::{HdrMetadata, SurfaceColor},
    error::{DecodeError, GamecapError},
    message::{
        BufferInfo, FrameReady, Hello, HostMessage, LayerMessage, OutputPosition, PlaneLayout,
        SwapchainInfo,
    },
};
#[cfg(target_os = "linux")]
pub use crate::{
    channel::{Channel, Listener, Received, default_socket_address, wait_any},
    fence::attach_write_fence,
};

pub const PROTOCOL_VERSION: u16 = 2;
pub const OLDEST_PROTOCOL_VERSION: u16 = 1;
pub const OUTPUT_PROTOCOL_VERSION: u16 = 2;
pub const MAX_MESSAGE_LEN: usize = 1024;
pub const MAX_PLANES: usize = 4;
pub const MAX_SLOTS: u8 = 8;
pub const MAX_MODIFIERS: usize = 64;
pub const MAX_NAME_LEN: usize = 64;
pub const SOCKET_ENV: &str = "RUSPLAY_GAME_CAPTURE_SOCKET";
pub const SOCKET_NAME_PREFIX: &str = "rusplay-game-capture-";
pub const ABSTRACT_PREFIX: &str = "@";
