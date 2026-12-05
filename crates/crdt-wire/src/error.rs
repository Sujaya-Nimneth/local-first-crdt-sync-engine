use crdt_core::CrdtError;
use thiserror::Error;

/// Errors produced during binary `CF` v1 wire encoding, decoding, or validation.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum WireError {
    #[error("invalid frame magic header (expected 'CF')")]
    BadMagic,

    #[error("unsupported wire protocol version: {0}")]
    UnsupportedVersion(u8),

    #[error("unknown frame type tag: 0x{0:02x}")]
    UnknownFrameType(u8),

    #[error("frame payload length {len} exceeds 16 MiB cap")]
    FrameTooLarge { len: usize },

    #[error("CRC-32 checksum mismatch (expected 0x{expected:08x}, actual 0x{actual:08x})")]
    CrcMismatch { expected: u32, actual: u32 },

    #[error("unexpected end of wire buffer")]
    UnexpectedEof,

    #[error("LEB128 varint overflow")]
    VarintOverflow,

    #[error("invalid client dictionary index: {0}")]
    InvalidClientDictIndex(u32),

    #[error("client dictionary contains reserved zero ClientId")]
    ZeroClientId,

    #[error("invalid UTF-8 sequence in wire text block")]
    InvalidUtf8,

    #[error("wire operation slice split a multi-byte UTF-8 codepoint boundary")]
    InvalidUtf8SpanBoundary,

    #[error("trailing unread bytes in wire payload")]
    TrailingBytes,

    #[error("invalid operation header byte: 0x{0:02x}")]
    InvalidOpHeader(u8),

    #[error("CRDT application error: {0}")]
    Crdt(#[from] CrdtError),
}
