//! Which rooms changed (T354): one request that tells a client, for every room its person is in, whether asking for
//! that room again would bring anything new. Announced by `request::FEATURE_ROOM_STAMPS`.
//!
//! Without it a client has to `Sync` every room in turn to notice a change in any of them. With it, it asks once and
//! syncs only the rooms whose row differs from the one it saw when it last synced them.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `RoomStamps` (`request::ROOM_STAMPS`, tag 61): no fields, answered `Ok { cursor: n }` and then one
//!   stamps frame: `u8 tag (151) | u32 id | u16 n | n × (str room | u64 head | u64 stamp)`, rows strictly ordered by
//!   room, `n` at most `request::MAX_ROOMS`: the same rooms `ListRooms` lists.
//!
//! `head` is the room's event head, the cursor a `Sync` of it would be answered with. `stamp` covers what follows a
//! `Sync` for the asking person and can change while the head stays the same: their read position, their settings
//! for the room, guests waiting in its lobby, and its open call and who is in it. The stamp is the server's own
//! number: a client only compares it with the one it saw before, never reads a meaning into it, and treats a row it
//! has not seen as changed. It is the same for two connections of one person only by chance.

use crate::message::{CodecError, MAX_NAME};
use crate::request::MAX_ROOMS;

/// The first byte of a stamps frame.
pub const ROOM_STAMPS_TAG: u8 = 151;

/// One row of a stamps frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomStamp {
    pub room: String,
    /// The room's event head.
    pub head: u64,
    /// Changes when the asking person's own state for the room, or its open call, changes.
    pub stamp: u64,
}

/// Encode the stamps frame answering `RoomStamps` request `id`. `FieldLength` for more than `MAX_ROOMS` rows or a room
/// outside 1 to `MAX_NAME` bytes, `BadKind(ROOM_STAMPS_TAG)` for rows not strictly ordered by room.
pub fn encode_stamps(id: u32, rows: &[RoomStamp]) -> Result<Vec<u8>, CodecError> {
    if rows.len() > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    check_order(rows)?;
    let mut out = vec![ROOM_STAMPS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&(rows.len() as u16).to_be_bytes());
    for row in rows {
        let room = row.room.as_bytes();
        if room.is_empty() || room.len() > MAX_NAME {
            return Err(CodecError::FieldLength);
        }
        out.extend_from_slice(&(room.len() as u16).to_be_bytes());
        out.extend_from_slice(room);
        out.extend_from_slice(&row.head.to_be_bytes());
        out.extend_from_slice(&row.stamp.to_be_bytes());
    }
    Ok(out)
}

/// Decode exactly one stamps frame: its request id and rows. Errors in the order the bytes are read; rows out of
/// order are `BadKind(ROOM_STAMPS_TAG)`, so a client never takes two rows for one room.
pub fn decode_stamps(bytes: &[u8]) -> Result<(u32, Vec<RoomStamp>), CodecError> {
    let Some(&tag) = bytes.first() else {
        return Err(CodecError::Truncated);
    };
    if tag != ROOM_STAMPS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let mut pos = 1;
    let id = u32::from_be_bytes(take::<4>(bytes, &mut pos)?);
    let count = u16::from_be_bytes(take::<2>(bytes, &mut pos)?) as usize;
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut rows = Vec::with_capacity(count);
    for _ in 0..count {
        let len = u16::from_be_bytes(take::<2>(bytes, &mut pos)?) as usize;
        if len == 0 || len > MAX_NAME {
            return Err(CodecError::FieldLength);
        }
        let end = pos.checked_add(len).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
        let room = std::str::from_utf8(&bytes[pos..end]).map_err(|_| CodecError::BadUtf8)?.to_owned();
        pos = end;
        let head = u64::from_be_bytes(take::<8>(bytes, &mut pos)?);
        let stamp = u64::from_be_bytes(take::<8>(bytes, &mut pos)?);
        rows.push(RoomStamp { room, head, stamp });
    }
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    check_order(&rows)?;
    Ok((id, rows))
}

fn check_order(rows: &[RoomStamp]) -> Result<(), CodecError> {
    if rows.windows(2).any(|pair| pair[0].room >= pair[1].room) {
        return Err(CodecError::BadKind(ROOM_STAMPS_TAG));
    }
    Ok(())
}

fn take<const N: usize>(bytes: &[u8], pos: &mut usize) -> Result<[u8; N], CodecError> {
    let end = pos.checked_add(N).filter(|end| *end <= bytes.len()).ok_or(CodecError::Truncated)?;
    let mut array = [0u8; N];
    array.copy_from_slice(&bytes[*pos..end]);
    *pos = end;
    Ok(array)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};

    fn row(room: &str, head: u64, stamp: u64) -> RoomStamp {
        RoomStamp { room: room.to_owned(), head, stamp }
    }

    #[test]
    fn the_request_and_its_frame_come_back_as_they_were_sent() -> Result<(), CodecError> {
        assert_eq!(decode_request(&encode_request(7, &Request::RoomStamps)?)?, (7, Request::RoomStamps));
        let rows = vec![row("a", 0, u64::MAX), row("b", 12, 3)];
        assert_eq!(decode_stamps(&encode_stamps(7, &rows)?)?, (7, rows));
        assert_eq!(decode_stamps(&encode_stamps(1, &[])?)?, (1, Vec::new()));
        Ok(())
    }

    #[test]
    fn a_frame_that_names_a_room_twice_or_does_not_end_where_it_says_is_refused() -> Result<(), CodecError> {
        for rows in [[row("b", 1, 1), row("a", 1, 1)], [row("a", 1, 1), row("a", 2, 2)]] {
            assert_eq!(encode_stamps(1, &rows), Err(CodecError::BadKind(ROOM_STAMPS_TAG)));
        }
        let good = encode_stamps(1, &[row("a", 1, 1), row("b", 2, 2)])?;
        // The same two rows, the second renamed to the first's name.
        let mut twice = good.clone();
        let second = twice.len() - 17;
        twice[second] = b'a';
        assert_eq!(decode_stamps(&twice), Err(CodecError::BadKind(ROOM_STAMPS_TAG)));
        assert_eq!(decode_stamps(&good[..good.len() - 1]), Err(CodecError::Truncated));
        let mut longer = good.clone();
        longer.push(0);
        assert_eq!(decode_stamps(&longer), Err(CodecError::TrailingBytes));
        // One row more than a room list can hold.
        let mut many = vec![ROOM_STAMPS_TAG, 0, 0, 0, 1];
        many.extend_from_slice(&(MAX_ROOMS as u16 + 1).to_be_bytes());
        assert_eq!(decode_stamps(&many), Err(CodecError::FieldLength));
        assert_eq!(encode_stamps(1, &[row("", 1, 1)]), Err(CodecError::FieldLength));
        Ok(())
    }
}
