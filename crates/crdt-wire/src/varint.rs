use alloc::vec::Vec;

use crate::error::WireError;

/// Writes an unsigned `u32` using LEB128 variable-length encoding.
pub fn write_uvarint_u32(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push(((v as u8) & 0x7F) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Writes an unsigned `u64` using LEB128 variable-length encoding.
pub fn write_uvarint_u64(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(((v as u8) & 0x7F) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Reads an unsigned `u32` encoded as LEB128, rejecting > 5-byte overflows.
pub fn read_uvarint_u32(input: &mut &[u8]) -> Result<u32, WireError> {
    let mut result = 0u32;
    let mut shift = 0u32;
    for byte_idx in 0..5 {
        let Some((&b, rest)) = input.split_first() else {
            return Err(WireError::UnexpectedEof);
        };
        *input = rest;
        if byte_idx == 4 && b > 0x0F {
            return Err(WireError::VarintOverflow);
        }
        result |= u32::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(WireError::VarintOverflow)
}

/// Reads an unsigned `u64` encoded as LEB128, rejecting > 10-byte overflows.
pub fn read_uvarint_u64(input: &mut &[u8]) -> Result<u64, WireError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for byte_idx in 0..10 {
        let Some((&b, rest)) = input.split_first() else {
            return Err(WireError::UnexpectedEof);
        };
        *input = rest;
        if byte_idx == 9 && b > 0x01 {
            return Err(WireError::VarintOverflow);
        }
        result |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(WireError::VarintOverflow)
}

/// `ZigZag` encodes a signed `i64` into an unsigned `u64`.
#[must_use]
#[allow(clippy::cast_sign_loss)]
pub const fn zigzag_encode(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

/// `ZigZag` decodes an unsigned `u64` back into a signed `i64`.
#[must_use]
#[allow(clippy::cast_possible_wrap)]
pub const fn zigzag_decode(v: u64) -> i64 {
    ((v >> 1) as i64) ^ (-((v & 1) as i64))
}
