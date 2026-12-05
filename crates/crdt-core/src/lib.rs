#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod clock;
pub mod doc;
pub mod error;
pub mod fugue;
pub mod holdback;
pub mod id;
pub mod lww_map;
pub mod span;
pub mod sum_tree;
pub mod text_slab;
pub mod undo;

pub use clock::{LamportClock, StateVector};
pub use doc::{Document, DocumentSnapshotData, SyncDelta};
pub use error::CrdtError;
pub use fugue::{DeleteRun, FugueTree, InsertRun, SpanSnapshot, TextDelta};
pub use holdback::{CausalHoldbackQueue, CrdtOp, LwwOp, LwwValue, OpReadiness};
pub use id::{Affinity, ClientId, ItemId, RelativePosition, SpanIdx};
pub use lww_map::{LwwEntry, LwwMap};
pub use span::{MAX_SPAN_CHARS, Side, SpanFlags, SpanNode, SubtreeMetrics};
pub use sum_tree::SumTree;
pub use text_slab::{TextSlab, TextSlice};
pub use undo::UndoManager;

/// Returns the crate version string.
#[must_use]
pub const fn engine_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
