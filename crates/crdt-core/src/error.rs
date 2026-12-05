use thiserror::Error;

/// Errors returned by `crdt-core` operations.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum CrdtError {
    /// UTF-16 offset exceeded document length.
    #[error("UTF-16 offset {offset} out of bounds (len={len})")]
    Utf16OutOfBounds { offset: usize, len: usize },

    /// UTF-16 offset landed inside a UTF-16 surrogate pair.
    #[error("UTF-16 offset {offset} splits an astral surrogate pair")]
    MidSurrogateOffset { offset: usize },

    /// UTF-8 byte offset exceeded document length or split a multi-byte codepoint.
    #[error("invalid UTF-8 offset {offset} (len={len})")]
    InvalidUtf8Offset { offset: usize, len: usize },

    /// Character offset exceeded document length.
    #[error("char offset {offset} out of bounds (len={len})")]
    CharOutOfBounds { offset: usize, len: usize },

    /// Sequence counter overflowed `u32::MAX`.
    #[error("sequence counter overflow for client {client}")]
    SeqOverflow { client: u64 },

    /// Operation range length was zero or invalid.
    #[error("invalid operation parameters: {0}")]
    InvalidOp(&'static str),
}
