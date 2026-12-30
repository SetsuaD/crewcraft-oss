//! Who can write in a room (task T521): everyone, or only its admins and owners, with or without replies by everyone.
//! Announced by `more::POSTING`. Single members an admin lets post there all the same (task T540): `more::POSTERS`.
//!
//! Owns: the rule, its texts and codes, the frame that tells a person the rules of their rooms, and the one that says
//! who is let post. Used by the server's
//! `room_service` and `connection`, and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `DescribeRoom` with `what` 4 (`room_details::Detail::Posting`) and the rule's text: empty for everyone,
//!   `replies` or `admins`.
//! - posting frame: `u8 tag (174) | u32 id | u16 n | n × (str room | u8 rule (1 replies, 2 admins) | u8 free (0 or 1))`,
//!   after the archived-rooms frame, or the details frame where that is not sent, with the same id: the listed rooms that
//!   have a rule, strictly ordered. `free` says that the rule does not hold for the person who asks.
//! - posters frame: `u8 tag (176) | u32 id | u16 n | n × str address`, before the members frame that answers a
//!   `ListMembers`, with the same id: the members let post, and the services that may post and not only suggest
//!   messages (task T555), strictly ordered, at most `MAX_LISTED_MEMBERS`.

use crate::members::MAX_LISTED_MEMBERS;
use crate::message::{CodecError, MAX_NAME};
use crate::request::{MAX_AUTHOR, MAX_ROOMS, read_array, read_bool, read_string, read_u32, write_str};

/// The first byte of a posting frame.
pub const POSTING_TAG: u8 = 174;
/// The first byte of a posters frame.
pub const POSTERS_TAG: u8 = 176;

/// Who can write in a room.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Posting {
    #[default]
    Everyone,
    /// Admins and owners start posts; everyone replies to them, in their threads.
    Replies,
    /// Only admins and owners, replies included.
    Admins,
}

impl Posting {
    pub const ALL: [Self; 3] = [Self::Everyone, Self::Replies, Self::Admins];

    /// What stands for it in a `DescribeRoom`.
    pub fn text(self) -> &'static str {
        match self {
            Self::Everyone => "",
            Self::Replies => "replies",
            Self::Admins => "admins",
        }
    }

    pub fn from_text(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.text() == text)
    }
}

/// The rule of a room, for one person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rule {
    pub posting: Posting,
    /// It does not hold for the person: they are an admin or an owner, or one of them lets the person post.
    pub free: bool,
}

impl Rule {
    /// Whether the person can start a post.
    pub fn may_start(self) -> bool {
        self.free || self.posting == Posting::Everyone
    }

    /// Whether the person can reply in a thread.
    pub fn may_reply(self) -> bool {
        self.free || self.posting != Posting::Admins
    }
}

/// The posting frame answering `ListRooms` request `id`. `FieldLength` for more than `MAX_ROOMS` or a field outside its
/// length, `BadKind(POSTING_TAG)` for rooms not strictly ordered or without a rule.
pub fn encode_posting(id: u32, rooms: &[(String, Rule)]) -> Result<Vec<u8>, CodecError> {
    let count = u16::try_from(rooms.len()).ok().filter(|_| rooms.len() <= MAX_ROOMS).ok_or(CodecError::FieldLength)?;
    check_order(rooms)?;
    let mut out = vec![POSTING_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    for (room, rule) in rooms {
        write_str(&mut out, room, 1, MAX_NAME)?;
        out.push(match rule.posting {
            Posting::Everyone => return Err(CodecError::BadKind(POSTING_TAG)),
            Posting::Replies => 1,
            Posting::Admins => 2,
        });
        out.push(u8::from(rule.free));
    }
    Ok(out)
}

/// Read exactly one posting frame: its request id and the rooms.
pub fn decode_posting(bytes: &[u8]) -> Result<(u32, Vec<(String, Rule)>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != POSTING_TAG {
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
        let posting = match read_array::<1>(bytes, &mut pos)? {
            [1] => Posting::Replies,
            [2] => Posting::Admins,
            [other] => return Err(CodecError::BadKind(other)),
        };
        rooms.push((room, Rule { posting, free: read_bool(bytes, &mut pos)? }));
    }
    check_order(&rooms)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, rooms))
}

/// The posters frame of the `ListMembers` request `id`. `FieldLength` for more than `MAX_LISTED_MEMBERS` people or an
/// address outside its length, `BadKind(POSTERS_TAG)` for addresses not strictly ordered.
pub fn encode_posters(id: u32, people: &[String]) -> Result<Vec<u8>, CodecError> {
    let count = u16::try_from(people.len()).ok().filter(|_| people.len() <= MAX_LISTED_MEMBERS).ok_or(CodecError::FieldLength)?;
    check_people(people)?;
    let mut out = vec![POSTERS_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    for person in people {
        write_str(&mut out, person, 1, MAX_AUTHOR)?;
    }
    Ok(out)
}

/// Read exactly one posters frame: its request id and the addresses.
pub fn decode_posters(bytes: &[u8]) -> Result<(u32, Vec<String>), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != POSTERS_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let count = usize::from(u16::from_be_bytes(read_array(bytes, &mut pos)?));
    if count > MAX_LISTED_MEMBERS {
        return Err(CodecError::FieldLength);
    }
    let people = (0..count).map(|_| read_string(bytes, &mut pos, 1, MAX_AUTHOR)).collect::<Result<Vec<_>, _>>()?;
    check_people(&people)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, people))
}

fn check_people(people: &[String]) -> Result<(), CodecError> {
    if people.is_sorted_by(|a, b| a < b) { Ok(()) } else { Err(CodecError::BadKind(POSTERS_TAG)) }
}

fn check_order(rooms: &[(String, Rule)]) -> Result<(), CodecError> {
    if rooms.is_sorted_by(|(a, _), (b, _)| a < b) { Ok(()) } else { Err(CodecError::BadKind(POSTING_TAG)) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::request::{Request, decode_request, encode_request};
    use crate::room_details::Detail;

    #[test]
    fn the_rules_come_back_and_a_damaged_frame_is_refused() {
        let news = ("news".to_owned(), Rule { posting: Posting::Replies, free: false });
        let site = ("site".to_owned(), Rule { posting: Posting::Admins, free: true });
        let bytes = encode_posting(7, &[news.clone(), site.clone()]).unwrap();
        assert_eq!(decode_posting(&bytes).unwrap(), (7, vec![news.clone(), site.clone()]));
        assert!((0..bytes.len()).all(|end| decode_posting(&bytes[..end]).is_err()));
        assert_eq!(decode_posting(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        assert!(encode_posting(7, &[site.clone(), news.clone()]).is_err());
        assert!(encode_posting(7, &[news.clone(), news]).is_err());
        assert!(encode_posting(7, &[("open".to_owned(), Rule::default())]).is_err(), "a room without a rule is not listed");
        let mut unknown = bytes;
        *unknown.iter_mut().rev().nth(1).unwrap() = 3;
        assert_eq!(decode_posting(&unknown), Err(CodecError::BadKind(3)));
        for rule in Posting::ALL {
            assert_eq!(Posting::from_text(rule.text()), Some(rule));
            let request = Request::DescribeRoom { room: "news".into(), what: Detail::Posting, text: rule.text().into() };
            assert_eq!(decode_request(&encode_request(4, &request).unwrap()).unwrap(), (4, request));
        }
    }
}
