use core::fmt;
use core::num::NonZeroU64;
use serde::{Deserialize, Serialize};

/// Unique, non-zero identifier for a replica/session.
///
/// Value `0` is reserved exclusively for [`ItemId::ROOT`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct ClientId(pub NonZeroU64);

impl ClientId {
    /// Constructs a `ClientId` from a raw `u64`, returning `None` if `0`.
    #[must_use]
    pub const fn new(raw: u64) -> Option<Self> {
        match NonZeroU64::new(raw) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    /// Returns the underlying non-zero `u64` value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

impl fmt::Debug for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "C({})", self.0.get())
    }
}

impl fmt::Display for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.get())
    }
}

/// Immutable causal identifier for a single Unicode scalar (`char`) or operation tick.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ItemId {
    /// Author `ClientId` raw value (`0` exclusively denotes [`ItemId::ROOT`]).
    pub client: u64,
    /// Per-client monotonic causal sequence counter.
    pub seq: u32,
}

impl ItemId {
    /// Virtual left sentinel node of the `FugueMax` tree.
    pub const ROOT: Self = Self { client: 0, seq: 0 };

    /// Creates an `ItemId` authored by `client` at `seq`.
    #[must_use]
    pub const fn new(client: ClientId, seq: u32) -> Self {
        Self {
            client: client.get(),
            seq,
        }
    }

    /// Returns `true` if this is the virtual `ROOT` sentinel.
    #[must_use]
    pub const fn is_root(self) -> bool {
        self.client == 0
    }

    /// Returns the authoring `ClientId`, or `None` if this is `ROOT`.
    #[must_use]
    pub const fn client_id(self) -> Option<ClientId> {
        ClientId::new(self.client)
    }

    /// Returns a new `ItemId` offset forward by `delta` sequence ticks.
    #[must_use]
    pub const fn offset(self, delta: u32) -> Option<Self> {
        match self.seq.checked_add(delta) {
            Some(seq) => Some(Self {
                client: self.client,
                seq,
            }),
            None => None,
        }
    }
}

impl fmt::Debug for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_root() {
            f.write_str("ROOT")
        } else {
            write!(f, "({:#x}:{})", self.client, self.seq)
        }
    }
}

/// Arena index into the `FugueMax` `SpanNode` vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct SpanIdx(pub u32);

impl SpanIdx {
    /// Sentinel value representing no span.
    pub const NONE: Self = Self(u32::MAX);

    /// Returns `true` if this index is [`SpanIdx::NONE`].
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.0 == u32::MAX
    }

    /// Converts to `usize` for slice indexing.
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Cursor affinity relative to an anchor `ItemId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Affinity {
    /// Cursor sits immediately before the anchored character.
    Before,
    /// Cursor sits immediately after the anchored character (or at document start if `ROOT`).
    After,
}

/// Logical CRDT cursor / selection anchor immune to concurrent edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RelativePosition {
    /// Anchored `ItemId` (`ItemId::ROOT` with `Affinity::After` represents index 0).
    pub item: ItemId,
    /// Placement relative to `item`.
    pub affinity: Affinity,
}

impl RelativePosition {
    /// Document start anchor (`ROOT`, `After`).
    pub const START: Self = Self {
        item: ItemId::ROOT,
        affinity: Affinity::After,
    };
}
