use std::{io, path::PathBuf};

use crate::SocketAddress;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("message ends before its fields")]
    Truncated,
    #[error("unknown message tag {0}")]
    UnknownTag(u8),
    #[error("{0} bytes follow the message")]
    TrailingBytes(usize),
    #[error("{0} planes is more than a buffer may have")]
    TooManyPlanes(u8),
    #[error("{0} modifiers is more than a format may list")]
    TooManyModifiers(u16),
    #[error("slot {0} is out of range")]
    SlotOutOfRange(u8),
    #[error("{0} slots is more than a swapchain may have")]
    TooManySlots(u8),
    #[error("application name is not utf-8")]
    NameNotUtf8,
    #[error("application name of {0} bytes is too long")]
    NameTooLong(usize),
}

#[derive(Debug, thiserror::Error)]
pub enum GamecapError {
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("encoded message of {0} bytes exceeds the limit")]
    MessageTooLong(usize),
    #[error("cannot create socket directory {path}")]
    CreateDirectory {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("socket address {address} is too long")]
    AddressTooLong {
        address: SocketAddress,
        #[source]
        source: io::Error,
    },
    #[error("another host already listens on {address}")]
    SocketInUse { address: SocketAddress },
    #[error("cannot remove stale socket {path}")]
    StaleSocket {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot create socket")]
    Socket(#[source] io::Error),
    #[error("cannot bind {address}")]
    Bind {
        address: SocketAddress,
        #[source]
        source: io::Error,
    },
    #[error("cannot listen on {address}")]
    Listen {
        address: SocketAddress,
        #[source]
        source: io::Error,
    },
    #[error("cannot connect to {address}")]
    Connect {
        address: SocketAddress,
        #[source]
        source: io::Error,
    },
    #[error("cannot accept a connection")]
    Accept(#[source] io::Error),
    #[error("cannot read peer credentials")]
    Credentials(#[source] io::Error),
    #[error("peer runs as uid {found}, not {expected}")]
    ForeignPeer { expected: u32, found: u32 },
    #[error("peer socket is full")]
    ChannelFull,
    #[error("cannot send")]
    Send(#[source] io::Error),
    #[error("cannot receive")]
    Receive(#[source] io::Error),
    #[error("received message was truncated")]
    MessageTruncated,
    #[error("received file descriptors were truncated")]
    DescriptorsTruncated,
    #[error("cannot poll")]
    Poll(#[source] io::Error),
    #[error("cannot attach the frame's fence to its dma-buf")]
    FenceImport(#[source] io::Error),
}
