use alloc::vec::Vec;
use crdt_core::{ClientId, ItemId};

use crate::error::WireError;
use crate::varint::{read_uvarint_u32, write_uvarint_u32};

/// Per-frame dictionary mapping `ItemId::ROOT` (`0`) to `0` and unique [`ClientId`]s to `1..=N`.
///
/// Allows encoding 64-bit `ClientId`s in 1 byte per operation for frames with up to 127 authors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientDict {
    clients: Vec<ClientId>,
}

impl ClientDict {
    /// Creates an empty `ClientDict`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            clients: Vec::new(),
        }
    }

    /// Inserts `client` if absent and returns its 1-based dictionary index.
    pub fn intern(&mut self, client: ClientId) -> u32 {
        if let Some(pos) = self.clients.iter().position(|&c| c == client) {
            (pos + 1) as u32
        } else {
            self.clients.push(client);
            self.clients.len() as u32
        }
    }

    /// Resolves an `ItemId`'s client index (`0` for `ROOT`, `1..=N` for authors).
    pub fn intern_item_client(&mut self, id: ItemId) -> u32 {
        match id.client_id() {
            Some(c) => self.intern(c),
            None => 0,
        }
    }

    /// Resolves a 1-based dictionary index back to [`ClientId`].
    pub fn resolve_client(&self, dict_idx: u32) -> Result<ClientId, WireError> {
        if dict_idx == 0 {
            return Err(WireError::InvalidClientDictIndex(dict_idx));
        }
        self.clients
            .get((dict_idx - 1) as usize)
            .copied()
            .ok_or(WireError::InvalidClientDictIndex(dict_idx))
    }

    /// Resolves a `0..=N` dictionary index + `seq` into an [`ItemId`] (`0` -> `ItemId::ROOT`).
    pub fn resolve_item(&self, dict_idx: u32, seq: u32) -> Result<ItemId, WireError> {
        if dict_idx == 0 {
            if seq != 0 {
                return Err(WireError::InvalidClientDictIndex(0));
            }
            Ok(ItemId::ROOT)
        } else {
            let client = self.resolve_client(dict_idx)?;
            Ok(ItemId::new(client, seq))
        }
    }

    /// Encodes the dictionary table (`count: uvarint`, `[u64 LE; count]`).
    pub fn encode(&self, out: &mut Vec<u8>) {
        write_uvarint_u32(out, self.clients.len() as u32);
        for &c in &self.clients {
            out.extend_from_slice(&c.get().to_le_bytes());
        }
    }

    /// Decodes the dictionary table with strict bounds checking against remaining input bytes.
    pub fn decode(input: &mut &[u8]) -> Result<Self, WireError> {
        let count = read_uvarint_u32(input)? as usize;
        let needed = count.checked_mul(8).ok_or(WireError::FrameTooLarge { len: usize::MAX })?;
        if input.len() < needed {
            return Err(WireError::UnexpectedEof);
        }
        let mut clients = Vec::with_capacity(count);
        for _ in 0..count {
            let (chunk, rest) = input.split_at(8);
            *input = rest;
            let raw = u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            let cid = ClientId::new(raw).ok_or(WireError::ZeroClientId)?;
            clients.push(cid);
        }
        Ok(Self { clients })
    }
}
