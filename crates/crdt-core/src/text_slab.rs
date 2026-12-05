use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::error::CrdtError;

/// Metadata describing a slice inside [`TextSlab`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSlice {
    /// Byte offset into `TextSlab::buf`.
    pub offset: u32,
    /// Length in UTF-8 bytes.
    pub byte_len: u16,
    /// Length in Unicode scalar values (`char`).
    pub char_len: u16,
    /// Length in UTF-16 code units.
    pub utf16_len: u16,
    /// True when every byte is `< 0x80` (`byte_len == char_len == utf16_len`).
    pub is_ascii: bool,
}

/// Append-only UTF-8 arena enabling zero-copy mid-span RLE splitting.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TextSlab {
    buf: Vec<u8>,
}

impl TextSlab {
    /// Creates an empty `TextSlab`.
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Pre-allocates capacity in bytes.
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    /// Total bytes stored in the slab.
    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.buf.len()
    }

    /// Appends a UTF-8 string slice and computes its exact byte, scalar, and UTF-16 lengths.
    ///
    /// # Panics
    /// Never panics on inputs up to `u16::MAX` bytes (`MAX_SPAN_CHARS = 128` keeps this bounded at <= 512 bytes).
    pub fn append(&mut self, text: &str) -> Result<TextSlice, CrdtError> {
        let byte_len = u16::try_from(text.len())
            .map_err(|_| CrdtError::InvalidOp("span byte length exceeds u16::MAX"))?;
        let offset = u32::try_from(self.buf.len())
            .map_err(|_| CrdtError::InvalidOp("text slab exceeds u32::MAX bytes"))?;
        let (char_len, utf16_len, is_ascii) = measure_str(text)?;
        self.buf.extend_from_slice(text.as_bytes());
        Ok(TextSlice {
            offset,
            byte_len,
            char_len,
            utf16_len,
            is_ascii,
        })
    }

    /// Attempts to extend an existing `TextSlice` with `extra` bytes.
    ///
    /// If `slice` sits at the tail of the slab, extends in-place with zero copying; otherwise
    /// copies the small existing slice + `extra` to the tail when `existing_chars + extra_chars`
    /// remains small.
    pub fn extend_slice(&mut self, slice: TextSlice, extra: &str) -> Result<TextSlice, CrdtError> {
        let extra_bytes = u16::try_from(extra.len())
            .map_err(|_| CrdtError::InvalidOp("extra text exceeds u16::MAX"))?;
        let new_byte_len = slice
            .byte_len
            .checked_add(extra_bytes)
            .ok_or(CrdtError::InvalidOp("coalesced span byte length exceeds u16::MAX"))?;
        let (extra_chars, extra_utf16, extra_ascii) = measure_str(extra)?;
        let new_char_len = slice
            .char_len
            .checked_add(extra_chars)
            .ok_or(CrdtError::InvalidOp("coalesced span char length exceeds u16::MAX"))?;
        let new_utf16_len = slice
            .utf16_len
            .checked_add(extra_utf16)
            .ok_or(CrdtError::InvalidOp("coalesced span utf16 length exceeds u16::MAX"))?;

        let end = slice.offset as usize + slice.byte_len as usize;
        if end == self.buf.len() {
            self.buf.extend_from_slice(extra.as_bytes());
            return Ok(TextSlice {
                offset: slice.offset,
                byte_len: new_byte_len,
                char_len: new_char_len,
                utf16_len: new_utf16_len,
                is_ascii: slice.is_ascii && extra_ascii,
            });
        }

        // Copy-to-tail fallback when an intervening span appended between keystrokes.
        let new_offset = u32::try_from(self.buf.len())
            .map_err(|_| CrdtError::InvalidOp("text slab exceeds u32::MAX bytes"))?;
        let start = slice.offset as usize;
        self.buf.reserve(slice.byte_len as usize + extra.len());
        self.buf.extend_from_within(start..end);
        self.buf.extend_from_slice(extra.as_bytes());
        Ok(TextSlice {
            offset: new_offset,
            byte_len: new_byte_len,
            char_len: new_char_len,
            utf16_len: new_utf16_len,
            is_ascii: slice.is_ascii && extra_ascii,
        })
    }

    /// Returns the `&str` view for a valid `TextSlice`.
    #[must_use]
    pub fn slice_str(&self, offset: u32, byte_len: u16) -> &str {
        if byte_len == 0 {
            return "";
        }
        let start = offset as usize;
        let end = start + byte_len as usize;
        let bytes = &self.buf[start..end];
        // Safety invariant: every appended slice is valid UTF-8 and split only on char boundaries.
        core::str::from_utf8(bytes).unwrap_or("")
    }

    /// Zero-copy splits `(offset, byte_len, char_len, utf16_len, is_ascii)` at scalar index `split_char`.
    #[must_use]
    pub fn split_metrics(
        &self,
        offset: u32,
        byte_len: u16,
        char_len: u16,
        utf16_len: u16,
        is_ascii: bool,
        split_char: u16,
    ) -> (TextSlice, TextSlice) {
        if is_ascii {
            let left = TextSlice {
                offset,
                byte_len: split_char,
                char_len: split_char,
                utf16_len: split_char,
                is_ascii: true,
            };
            let rem = char_len - split_char;
            let right = TextSlice {
                offset: offset + u32::from(split_char),
                byte_len: rem,
                char_len: rem,
                utf16_len: rem,
                is_ascii: true,
            };
            return (left, right);
        }

        let s = self.slice_str(offset, byte_len);
        let mut left_bytes = 0u16;
        let mut left_utf16 = 0u16;
        for (idx, ch) in s.chars().enumerate() {
            if idx == split_char as usize {
                break;
            }
            left_bytes += ch.len_utf8() as u16;
            left_utf16 += ch.len_utf16() as u16;
        }

        let left = TextSlice {
            offset,
            byte_len: left_bytes,
            char_len: split_char,
            utf16_len: left_utf16,
            is_ascii: false,
        };
        let right = TextSlice {
            offset: offset + u32::from(left_bytes),
            byte_len: byte_len - left_bytes,
            char_len: char_len - split_char,
            utf16_len: utf16_len - left_utf16,
            is_ascii: false,
        };
        (left, right)
    }

    /// Maps an intra-span UTF-16 offset (`0..=utf16_len`) to its exact scalar `char` index.
    pub fn utf16_to_char_idx(
        &self,
        offset: u32,
        byte_len: u16,
        is_ascii: bool,
        utf16_offset: u16,
        global_utf16_base: usize,
    ) -> Result<u16, CrdtError> {
        if is_ascii {
            return Ok(utf16_offset);
        }
        let s = self.slice_str(offset, byte_len);
        let mut seen_utf16 = 0u16;
        for (char_idx, ch) in s.chars().enumerate() {
            if seen_utf16 == utf16_offset {
                return Ok(char_idx as u16);
            }
            let next_utf16 = seen_utf16 + ch.len_utf16() as u16;
            if utf16_offset < next_utf16 {
                return Err(CrdtError::MidSurrogateOffset {
                    offset: global_utf16_base + usize::from(utf16_offset),
                });
            }
            seen_utf16 = next_utf16;
        }
        if seen_utf16 == utf16_offset {
            Ok(s.chars().count() as u16)
        } else {
            Err(CrdtError::Utf16OutOfBounds {
                offset: global_utf16_base + usize::from(utf16_offset),
                len: global_utf16_base + usize::from(seen_utf16),
            })
        }
    }

    /// Maps an intra-span scalar `char` index (`0..=char_len`) to `(byte_offset, utf16_offset)`.
    #[must_use]
    pub fn char_idx_to_offsets(
        &self,
        offset: u32,
        byte_len: u16,
        is_ascii: bool,
        target_char: u16,
    ) -> (u16, u16) {
        if is_ascii {
            return (target_char, target_char);
        }
        let s = self.slice_str(offset, byte_len);
        let mut bytes = 0u16;
        let mut utf16 = 0u16;
        for (idx, ch) in s.chars().enumerate() {
            if idx == target_char as usize {
                break;
            }
            bytes += ch.len_utf8() as u16;
            utf16 += ch.len_utf16() as u16;
        }
        (bytes, utf16)
    }

    /// Maps an intra-span UTF-8 byte offset (`0..=byte_len`) to its exact scalar `char` index.
    pub fn utf8_to_char_idx(
        &self,
        offset: u32,
        byte_len: u16,
        is_ascii: bool,
        utf8_offset: u16,
        global_utf8_base: usize,
    ) -> Result<u16, CrdtError> {
        if is_ascii {
            return Ok(utf8_offset);
        }
        let s = self.slice_str(offset, byte_len);
        let target = usize::from(utf8_offset);
        if !s.is_char_boundary(target) {
            return Err(CrdtError::InvalidUtf8Offset {
                offset: global_utf8_base + target,
                len: global_utf8_base + usize::from(byte_len),
            });
        }
        Ok(s[..target].chars().count() as u16)
    }
}

/// Computes `(char_len, utf16_len, is_ascii)` for a `&str`.
pub fn measure_str(s: &str) -> Result<(u16, u16, bool), CrdtError> {
    if s.is_ascii() {
        let len = u16::try_from(s.len())
            .map_err(|_| CrdtError::InvalidOp("span length exceeds u16::MAX"))?;
        return Ok((len, len, true));
    }
    let mut chars = 0u16;
    let mut utf16 = 0u16;
    for ch in s.chars() {
        chars = chars
            .checked_add(1)
            .ok_or(CrdtError::InvalidOp("span char count exceeds u16::MAX"))?;
        utf16 = utf16
            .checked_add(ch.len_utf16() as u16)
            .ok_or(CrdtError::InvalidOp("span utf16 count exceeds u16::MAX"))?;
    }
    Ok((chars, utf16, false))
}
