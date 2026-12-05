#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

/// Binary wire codec crate (placeholder scaffold for Phase 0).
#[must_use]
pub const fn wire_protocol_version() -> u8 {
    1
}
