#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

/// Core CRDT engine crate (placeholder scaffold for Phase 0).
#[must_use]
pub const fn engine_version() -> &'static str {
    "0.1.0"
}
