use rusplay_core::ChromaSubsampling;
use thiserror::Error;

use crate::{ProtocolVersion, StreamKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ProtocolError {
    #[error("buffer holds {available} bytes but {needed} are required")]
    BufferTooShort { needed: usize, available: usize },
    #[error("peer speaks protocol {found:?}, expected {expected:?}")]
    VersionMismatch {
        expected: ProtocolVersion,
        found: ProtocolVersion,
    },
    #[error("fragment index {index} is outside the fragment count {count}")]
    FragmentOutOfRange { index: u16, count: u16 },
    #[error(
        "fec geometry of {data_shards} data and {parity_shards} parity shards is invalid for parity index {parity_index}"
    )]
    InvalidFecGeometry {
        data_shards: u8,
        parity_shards: u8,
        parity_index: u8,
    },
    #[error("unknown control message tag {0}")]
    UnknownControlTag(u8),
    #[error("unknown adaptive trigger side {0}")]
    UnknownTriggerSide(u8),
    #[error("quality request flag {0} is neither 0 nor 1")]
    UnknownQualityRequest(u8),
    #[error("unknown quality unavailable reason {0}")]
    UnknownQualityUnavailableReason(u8),
    #[error("{extra} unexpected bytes follow the message")]
    TrailingBytes { extra: usize },
    #[error("datagram belongs to stream {found:?}, expected {expected:?}")]
    UnexpectedStream {
        expected: StreamKind,
        found: StreamKind,
    },
    #[error("unknown discovery message tag {0}")]
    UnknownDiscoveryTag(u8),
    #[error("discovery announce flags {0:#04x} carry unknown bits")]
    UnknownDiscoveryFlags(u8),
    #[error("host name of {len} bytes exceeds the limit of {max}")]
    DiscoveryNameTooLong { len: usize, max: usize },
    #[error("host name is not valid utf-8")]
    InvalidDiscoveryName,
    #[error("host name contains a control character")]
    DiscoveryNameControlCharacter,
    #[error("client name of {len} bytes exceeds the limit of {max}")]
    ClientNameTooLong { len: usize, max: usize },
    #[error("client name is not valid utf-8")]
    InvalidClientName,
    #[error("client name contains a control character")]
    ClientNameControlCharacter,
    #[error("unknown pairing message tag {0}")]
    UnknownPairingTag(u8),
    #[error("unknown pairing rejection reason {0}")]
    UnknownPairingRejection(u8),
    #[error("unknown reconnect message tag {0}")]
    UnknownReconnectTag(u8),
    #[error("unknown reconnect rejection reason {0}")]
    UnknownReconnectRejection(u8),
    #[error("unknown stream kind {0}")]
    UnknownStreamKind(u8),
    #[error("cursor flags {0:#04x} carry unknown bits")]
    UnknownCursorFlags(u8),
    #[error("cursor image holds {found} pixel bytes, its size needs {expected}")]
    CursorImageSizeMismatch { expected: usize, found: usize },
    #[error("input record of {len} bytes exceeds the limit of {max}")]
    InputRecordTooLong { len: usize, max: usize },
    #[error("input section of {len} bytes exceeds the 65535 byte limit")]
    InputSectionTooLong { len: usize },
    #[error("unknown codec tag {0}")]
    UnknownCodec(u8),
    #[error("unknown chroma subsampling tag {0}")]
    UnknownChroma(u8),
    #[error("unknown bit depth {0}")]
    UnknownBitDepth(u8),
    #[error("unknown colour primaries code {0}")]
    UnknownColorPrimaries(u8),
    #[error("chromaticity ({x}, {y}) in 0.00002 steps is out of range")]
    ChromaticityOutOfRange { x: u16, y: u16 },
    #[error("the custom primaries do not span a gamut containing their white point")]
    DegenerateGamut,
    #[error("unknown transfer characteristics code {0}")]
    UnknownTransferFunction(u8),
    #[error("unknown matrix coefficients code {0}")]
    UnknownMatrixCoefficients(u8),
    #[error("unknown colour range tag {0}")]
    UnknownColorRange(u8),
    #[error("unknown chroma siting tag {0}")]
    UnknownChromaSiting(u8),
    #[error("unknown chroma packing tag {0}")]
    UnknownChromaPacking(u8),
    #[error("packed chroma carries 4:4:4, not {0}")]
    PackedChromaNotFull(ChromaSubsampling),
    #[error("packed chroma limit {width}x{height} sets only one side")]
    HalfPackedChromaLimit { width: u16, height: u16 },
    #[error("hdr flags {0:#04x} carry unknown bits")]
    UnknownHdrFlags(u8),
    #[error("format set {0:#010x} carries unknown bits")]
    UnknownFormatBits(u32),
    #[error("luminance of {0} units of 0.0001 cd/m² exceeds 10000 cd/m²")]
    LuminanceOutOfRange(u32),
    #[error("stream resolution {width}x{height} is outside 1..={max} on an axis")]
    ResolutionOutOfRange { width: u32, height: u32, max: u32 },
    #[error("reference white of {0} nits is outside 1..=10000")]
    ReferenceWhiteOutOfRange(u32),
    #[error("peak luminance of {0} nits is outside 1..=10000")]
    PeakOutOfRange(u32),
    #[error(
        "mastering display minimum of {min_units} is not below its maximum of {max_units} units of 0.0001 cd/m²"
    )]
    MasteringLuminanceInverted { min_units: u32, max_units: u32 },
    #[error("display resolution {width}x{height} is outside 1..={max} on an axis")]
    DisplayResolutionOutOfRange { width: u32, height: u32, max: u32 },
    #[error("display refresh of {millihertz} mHz is outside {min}..={max}")]
    DisplayRefreshOutOfRange { millihertz: u32, min: u32, max: u32 },
    #[error(
        "display black level of {black_units} units of 0.0001 cd/m² is not below its reference white of {reference_white_nits} nits"
    )]
    DisplayBlackNotBelowWhite {
        black_units: u32,
        reference_white_nits: u32,
    },
    #[error("video frame flags {0:#04x} carry unknown bits")]
    UnknownVideoFrameFlags(u8),
    #[error("video frame names reference frame {0} without the recovery flag")]
    ReferenceWithoutRecovery(u32),
    #[error("video frame names a packed picture of {width}x{height} without the packed flag")]
    PictureWithoutPacking { width: u16, height: u16 },
    #[error("clipboard transfer declares {0} chunks, which is outside 1..=65535")]
    ClipboardChunkCount(u16),
    #[error("clipboard chunk {index} is outside the chunk count {count}")]
    ClipboardChunkIndex { index: u16, count: u16 },
    #[error("clipboard chunk {index} of {count} carries {len} bytes")]
    ClipboardChunkLength { len: usize, index: u16, count: u16 },
    #[error("clipboard text of {len} bytes exceeds the limit of {max}")]
    ClipboardTooLarge { len: usize, max: usize },
    #[error("clipboard text is not valid utf-8")]
    ClipboardNotUtf8,
    #[error("clipboard text is empty")]
    ClipboardTextEmpty,
    #[error("clipboard text of {len} bytes exceeds what the wire format can number ({max})")]
    ClipboardTextTooLong { len: usize, max: usize },
    #[error("display list of {count} displays is outside 1..={max}")]
    DisplayCountOutOfRange { count: usize, max: usize },
    #[error("display index {index} is outside the {max} displays")]
    DisplayIndexOutOfRange { index: u8, max: usize },
    #[error("display flags {0:#04x} carry unknown bits")]
    UnknownDisplayFlags(u8),
    #[error("display position ({x}, {y}) is set without its flag")]
    DisplayPositionWithoutFlag { x: i32, y: i32 },
    #[error("requested resolution {width}x{height} sets only one axis")]
    HalfResolution { width: u32, height: u32 },
    #[error("probe step {0} does not fit the 16-bit step counter")]
    ProbeStepOutOfRange(u32),
}
