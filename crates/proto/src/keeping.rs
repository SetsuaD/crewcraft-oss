//! How long messages are kept (REQUIREMENTS 2.6, 2.12, task T639): what the people of a room are told about it, and what an
//! administrator of the server sees and sets (`administration::AdminAct::Kept` and `KeepFor`). Announced by `more::KEEPING`.
//!
//! Owns: `Keep`, `Kept`, their codec, and the frame that says which rooms do not keep their messages forever. Used by
//! `administration`, the server's `connection` and the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - a period: `u32`, 0 forever, 1 to `MAX_DAYS` days, `u32::MAX` as the whole server has it.
//! - kept-rooms frame: `u8 tag (199) | u32 id | u16 n | n x (str room | u32 days)`, after the posting frame that follows a room
//!   list, or where that would be, with the same id: the listed rooms whose messages go after some days, strictly ordered. It
//!   says what holds, and not whether it is the room's own period or the server's.

use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_ROOMS, read_array, read_string, read_u32, write_str};

/// The first byte of a kept-rooms frame.
pub const KEPT_ROOMS_TAG: u8 = 199;
/// The longest period, in days.
pub const MAX_DAYS: u32 = 36_500;

const AS_SERVER: u32 = u32::MAX;

/// How long messages are kept.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Keep {
    /// A room that has no period of its own.
    #[default]
    AsServer,
    Forever,
    /// From 1 to `MAX_DAYS`.
    Days(u32),
}

/// How it is, or would be, for the whole server or one room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    /// Never `AsServer`.
    pub server: Keep,
    /// `AsServer` when nobody asked about a room, too.
    pub room: Keep,
    /// How many messages are older than that, also those that stay all the same because they are pinned, for example.
    pub older: u32,
}

impl Kept {
    /// What holds in the room, or on the server when nobody asked about a room.
    pub fn period(&self) -> Keep {
        if self.room == Keep::AsServer { self.server } else { self.room }
    }
}

pub(crate) fn write_keep(out: &mut Vec<u8>, keep: Keep) -> Result<(), CodecError> {
    let days = match keep {
        Keep::AsServer => AS_SERVER,
        Keep::Forever => 0,
        Keep::Days(days @ 1..=MAX_DAYS) => days,
        Keep::Days(_) => return Err(CodecError::FieldLength),
    };
    out.extend_from_slice(&days.to_be_bytes());
    Ok(())
}

pub(crate) fn read_keep(bytes: &[u8], pos: &mut usize) -> Result<Keep, CodecError> {
    match read_u32(bytes, pos)? {
        AS_SERVER => Ok(Keep::AsServer),
        0 => Ok(Keep::Forever),
        days @ 1..=MAX_DAYS => Ok(Keep::Days(days)),
        _ => Err(CodecError::FieldLength),
    }
}

/// The kept-rooms frame of the `ListRooms` request `id`. `FieldLength` for more than `MAX_ROOMS` or a field outside its bounds,
/// `BadKind(KEPT_ROOMS_TAG)` for rooms not strictly ordered.
pub fn encode_kept_rooms(id: u32, rooms: &[(String, u32)]) -> Result<Vec<u8>, CodecError> {
    let count = u16::try_from(rooms.len()).ok().filter(|_| rooms.len() <= MAX_ROOMS).ok_or(CodecError::FieldLength)?;
    check_order(rooms)?;
    let mut out = vec![KEPT_ROOMS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    for (room, days) in rooms {
        write_str(&mut out, room, 1, MAX_NAME)?;
        if *days == 0 {
            return Err(CodecError::FieldLength);
        }
        write_keep(&mut out, Keep::Days(*days))?;
    }
    Ok(out)
}

/// Read exactly one kept-rooms frame: its request id and the rooms.
pub fn decode_kept_rooms(bytes: &[u8]) -> Result<(u32, Vec<(String, u32)>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != KEPT_ROOMS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_ROOMS {
        return Err(CodecError::FieldLength);
    }
    let mut rooms = Vec::new();
    for _ in 0..count {
        let room = read_string(bytes, &mut pos, 1, MAX_NAME)?;
        let Keep::Days(days) = read_keep(bytes, &mut pos)? else { return Err(CodecError::FieldLength) };
        rooms.push((room, days));
    }
    check_order(&rooms)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, rooms))
}

fn check_order(rooms: &[(String, u32)]) -> Result<(), CodecError> {
    if rooms.is_sorted_by(|a, b| a.0 < b.0) { Ok(()) } else { Err(CodecError::BadKind(KEPT_ROOMS_TAG)) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_rooms_survive_the_wire_and_nothing_else_is_read() {
        let rooms = [("gate".to_owned(), 1), ("yard".to_owned(), MAX_DAYS)];
        let frame = encode_kept_rooms(7, &rooms).unwrap();
        assert_eq!(decode_kept_rooms(&frame), Ok((7, rooms.to_vec())));
        for cut in 0..frame.len() {
            assert!(decode_kept_rooms(&frame[..cut]).is_err(), "{cut}");
        }
        assert_eq!(decode_kept_rooms(&[&frame[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        // The days of the last room are the last four bytes.
        for days in [0, MAX_DAYS + 1, AS_SERVER] {
            let mut wrong = frame.clone();
            wrong.truncate(frame.len() - 4);
            wrong.extend_from_slice(&days.to_be_bytes());
            assert_eq!(decode_kept_rooms(&wrong), Err(CodecError::FieldLength), "{days}");
            assert!(encode_kept_rooms(7, &[("gate".to_owned(), days)]).is_err(), "{days}");
        }
        assert!(encode_kept_rooms(7, &[rooms[1].clone(), rooms[0].clone()]).is_err());
    }
}
