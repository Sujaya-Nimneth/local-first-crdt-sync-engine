use alloc::vec::Vec;

use crate::error::WireError;

/// Outer protocol magic bytes (`"CF"`).
pub const FRAME_MAGIC: [u8; 2] = *b"CF";

/// Protocol version `1`.
pub const FRAME_VERSION: u8 = 1;

/// Maximum permitted binary payload size (`16 MiB`).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Header byte length (`2B magic + 1B version + 1B type + 4B LE payload_len`).
pub const FRAME_HEADER_BYTES: usize = 8;

/// Trailing IEEE CRC-32 checksum length.
pub const FRAME_CRC_BYTES: usize = 4;

/// Wire frame type discriminants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    SyncStep1 = 0x01,
    SyncStep2 = 0x02,
    DeltaBatch = 0x03,
    Snapshot = 0x04,
    AwarenessUpdate = 0x05,
    Heartbeat = 0x06,
    ErrorFrame = 0x7F,
}

impl TryFrom<u8> for FrameType {
    type Error = WireError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::SyncStep1),
            0x02 => Ok(Self::SyncStep2),
            0x03 => Ok(Self::DeltaBatch),
            0x04 => Ok(Self::Snapshot),
            0x05 => Ok(Self::AwarenessUpdate),
            0x06 => Ok(Self::Heartbeat),
            0x7F => Ok(Self::ErrorFrame),
            other => Err(WireError::UnknownFrameType(other)),
        }
    }
}

/// Wraps `payload` in a self-validating `CF` v1 envelope with a trailing IEEE CRC-32.
pub fn encode_frame(frame_type: FrameType, payload: &[u8]) -> Result<Vec<u8>, WireError> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge { len: payload.len() });
    }
    let mut out = Vec::with_capacity(FRAME_HEADER_BYTES + payload.len() + FRAME_CRC_BYTES);
    out.extend_from_slice(&FRAME_MAGIC);
    out.push(FRAME_VERSION);
    out.push(frame_type as u8);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    let crc = crc32fast::hash(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// Validates magic, version, length cap, exact frame size, and IEEE CRC-32 checksum.
///
/// Returns `(frame_type, payload_slice)`.
pub fn decode_frame(bytes: &[u8]) -> Result<(FrameType, &[u8]), WireError> {
    if bytes.len() < FRAME_HEADER_BYTES + FRAME_CRC_BYTES {
        return Err(WireError::UnexpectedEof);
    }
    if bytes[0..2] != FRAME_MAGIC {
        return Err(WireError::BadMagic);
    }
    let version = bytes[2];
    if version != FRAME_VERSION {
        return Err(WireError::UnsupportedVersion(version));
    }
    let frame_type = FrameType::try_from(bytes[3])?;
    let payload_len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if payload_len > MAX_FRAME_BYTES {
        return Err(WireError::FrameTooLarge { len: payload_len });
    }
    let expected_total = FRAME_HEADER_BYTES + payload_len + FRAME_CRC_BYTES;
    if bytes.len() < expected_total {
        return Err(WireError::UnexpectedEof);
    }
    if bytes.len() > expected_total {
        return Err(WireError::TrailingBytes);
    }

    let body_end = FRAME_HEADER_BYTES + payload_len;
    let expected_crc = u32::from_le_bytes([
        bytes[body_end],
        bytes[body_end + 1],
        bytes[body_end + 2],
        bytes[body_end + 3],
    ]);
    let actual_crc = crc32fast::hash(&bytes[..body_end]);
    if actual_crc != expected_crc {
        return Err(WireError::CrcMismatch {
            expected: expected_crc,
            actual: actual_crc,
        });
    }

    Ok((frame_type, &bytes[FRAME_HEADER_BYTES..body_end]))
}
