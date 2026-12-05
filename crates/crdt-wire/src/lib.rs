#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod awareness;
pub mod codec;
pub mod dict;
pub mod error;
pub mod frame;
pub mod inspect;
pub mod sync;
pub mod varint;

pub use awareness::{
    AwarenessUpdate, PeerAwareness, decode_awareness_frame, decode_awareness_payload,
    encode_awareness_frame,
};
pub use codec::{
    decode_ops_payload, decode_snapshot_payload, decode_state_vector_payload, encode_ops_payload,
    encode_snapshot_payload, encode_state_vector_payload,
};
pub use error::WireError;
pub use frame::{
    FRAME_CRC_BYTES, FRAME_HEADER_BYTES, FRAME_MAGIC, FRAME_VERSION, FrameType, MAX_FRAME_BYTES,
    decode_frame, encode_frame,
};
pub use inspect::{FrameInspection, estimate_per_char_json_bytes, inspect_frame};
pub use sync::{
    AppliedFrame, apply_wire_frame, encode_delta_batch, encode_error_frame, encode_heartbeat,
    encode_snapshot, encode_sync_reply, encode_sync_step1,
};

/// Returns the wire protocol version (`1`).
#[must_use]
pub const fn wire_protocol_version() -> u8 {
    FRAME_VERSION
}
