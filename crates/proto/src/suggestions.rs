//! Messages a service account suggests to a person (task T553): the service writes the words, and only the person sends
//! them, in their own name, as they are or changed.
//!
//! Owns: a suggestion as the service hands it in, as the person reads it, what became of it, and the two frames that
//! answer. What the person does with one is `later::Act`, with its number: sent now or at a time, or taken back. Announced
//! by `more::SUGGESTIONS`; a service needs no feature.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8).
//! - Request `ServiceSuggest` (tag 112): `str person | str room | u64 quoted (0 none) | str key | str text | str note`,
//!   answered `Ok { cursor: its number }` and a posted frame (`service_post`), which says whether it was there already.
//! - Request `ServiceSuggestions` (tag 113): `u64 withdraw (0 none)`, answered `Ok { cursor: 0 }` and one frame: `u8 tag
//!   (185) | u32 id | u8 n | n × (u64 number | str person | str room | str key | u8 fate)`, the newest first.
//! - Request `Suggestions` (tag 114), a person's, with no fields: answered `Ok { cursor: 0 }` and one frame: `u8 tag (184) |
//!   u32 id | u8 n | n × (u64 number | str by | str room | u64 made_ms | str answers | str text | str note)`, the oldest
//!   first. `answers` is the message it answers, by whom and what, shortened; empty for none.

use crate::message::{CodecError, MAX_BODY, MAX_NAME};
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, read_u64, write_str};
use crate::service_post::MAX_KEY;

/// The first byte of the frame with a person's suggestions.
pub const SUGGESTIONS_TAG: u8 = 184;
/// The first byte of the frame with what became of a service's.
pub const FATES_TAG: u8 = 185;
/// The most suggestions that wait for one person.
pub const MAX_SUGGESTIONS: usize = 40;
/// The most of its suggestions a service is told of.
pub const MAX_FATES: usize = 100;
/// The longest note to the person, in bytes. It is never sent.
pub const MAX_NOTE: usize = 2048;
/// The longest `answers`, in bytes.
pub const MAX_ANSWERS: usize = 1024;

/// A message a service suggests. `Debug` never shows what it says.
#[derive(Clone, PartialEq, Eq)]
pub struct Suggest {
    /// Who is to send it.
    pub person: String,
    pub room: String,
    /// The message it answers.
    pub quoted: Option<u64>,
    pub key: String,
    pub text: String,
    /// For the person only.
    pub note: String,
}

impl std::fmt::Debug for Suggest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Suggest").field("person", &self.person).field("room", &self.room).field("key", &self.key).finish_non_exhaustive()
    }
}

/// A suggestion that waits for the person. `Debug` never shows what it says.
#[derive(Clone, PartialEq, Eq)]
pub struct Suggested {
    pub number: u64,
    /// The service's address.
    pub by: String,
    pub room: String,
    pub made_ms: u64,
    pub answers: String,
    pub text: String,
    pub note: String,
}

impl std::fmt::Debug for Suggested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Suggested").field("number", &self.number).field("by", &self.by).field("room", &self.room).finish_non_exhaustive()
    }
}

/// What became of a suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// The person has not decided.
    Waiting,
    /// The person will send it: its time has not come, or it could not be sent then.
    Later,
    /// The person sent it, perhaps changed.
    Sent,
    /// The person did not want it, or the service took it back.
    Dropped,
}

impl Fate {
    fn code(self) -> u8 {
        match self {
            Self::Waiting => 0,
            Self::Later => 1,
            Self::Sent => 2,
            Self::Dropped => 3,
        }
    }

    fn from_code(code: u8) -> Result<Self, CodecError> {
        match code {
            0 => Ok(Self::Waiting),
            1 => Ok(Self::Later),
            2 => Ok(Self::Sent),
            3 => Ok(Self::Dropped),
            other => Err(CodecError::BadKind(other)),
        }
    }
}

/// A suggestion as its service sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub number: u64,
    pub person: String,
    pub room: String,
    pub key: String,
    pub fate: Fate,
}

pub(crate) fn write_suggest(out: &mut Vec<u8>, suggest: &Suggest) -> Result<(), CodecError> {
    write_str(out, &suggest.person, 1, MAX_AUTHOR)?;
    write_str(out, &suggest.room, 1, MAX_NAME)?;
    out.extend_from_slice(&suggest.quoted.unwrap_or(0).to_be_bytes());
    write_str(out, &suggest.key, 1, MAX_KEY)?;
    write_str(out, &suggest.text, 0, MAX_BODY)?;
    write_str(out, &suggest.note, 0, MAX_NOTE)
}

pub(crate) fn read_suggest(bytes: &[u8], pos: &mut usize) -> Result<Suggest, CodecError> {
    Ok(Suggest {
        person: read_string(bytes, pos, 1, MAX_AUTHOR)?,
        room: read_string(bytes, pos, 1, MAX_NAME)?,
        quoted: Some(read_u64(bytes, pos)?).filter(|quoted| *quoted != 0),
        key: read_string(bytes, pos, 1, MAX_KEY)?,
        text: read_string(bytes, pos, 0, MAX_BODY)?,
        note: read_string(bytes, pos, 0, MAX_NOTE)?,
    })
}

fn start(tag: u8, id: u32, count: usize, most: usize) -> Result<Vec<u8>, CodecError> {
    let count = u8::try_from(count).ok().filter(|count| usize::from(*count) <= most).ok_or(CodecError::FieldLength)?;
    let mut out = vec![tag];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(count);
    Ok(out)
}

/// The rows of a frame `start` began, each read by `row`.
fn rows<T>(bytes: &[u8], tag: u8, most: usize, row: impl Fn(&[u8], &mut usize) -> Result<T, CodecError>) -> Result<(u32, Vec<T>), CodecError> {
    let mut pos = 0;
    let [first] = read_array::<1>(bytes, &mut pos)?;
    if first != tag {
        return Err(CodecError::BadKind(first));
    }
    let id = read_u32(bytes, &mut pos)?;
    let [count] = read_array::<1>(bytes, &mut pos)?;
    if usize::from(count) > most {
        return Err(CodecError::FieldLength);
    }
    let rows = (0..count).map(|_| row(bytes, &mut pos)).collect::<Result<_, _>>()?;
    if pos == bytes.len() { Ok((id, rows)) } else { Err(CodecError::TrailingBytes) }
}

/// The frame answering `Suggestions` request `id`.
pub fn encode_suggestions(id: u32, suggestions: &[Suggested]) -> Result<Vec<u8>, CodecError> {
    let mut out = start(SUGGESTIONS_TAG, id, suggestions.len(), MAX_SUGGESTIONS)?;
    for one in suggestions {
        out.extend_from_slice(&one.number.to_be_bytes());
        write_str(&mut out, &one.by, 1, MAX_AUTHOR)?;
        write_str(&mut out, &one.room, 1, MAX_NAME)?;
        out.extend_from_slice(&one.made_ms.to_be_bytes());
        write_str(&mut out, &one.answers, 0, MAX_ANSWERS)?;
        write_str(&mut out, &one.text, 0, MAX_BODY)?;
        write_str(&mut out, &one.note, 0, MAX_NOTE)?;
    }
    Ok(out)
}

pub fn decode_suggestions(bytes: &[u8]) -> Result<(u32, Vec<Suggested>), CodecError> {
    rows(bytes, SUGGESTIONS_TAG, MAX_SUGGESTIONS, |bytes, pos| {
        Ok(Suggested {
            number: read_u64(bytes, pos)?,
            by: read_string(bytes, pos, 1, MAX_AUTHOR)?,
            room: read_string(bytes, pos, 1, MAX_NAME)?,
            made_ms: read_u64(bytes, pos)?,
            answers: read_string(bytes, pos, 0, MAX_ANSWERS)?,
            text: read_string(bytes, pos, 0, MAX_BODY)?,
            note: read_string(bytes, pos, 0, MAX_NOTE)?,
        })
    })
}

/// The frame answering `ServiceSuggestions` request `id`.
pub fn encode_fates(id: u32, told: &[Told]) -> Result<Vec<u8>, CodecError> {
    let mut out = start(FATES_TAG, id, told.len(), MAX_FATES)?;
    for one in told {
        out.extend_from_slice(&one.number.to_be_bytes());
        write_str(&mut out, &one.person, 1, MAX_AUTHOR)?;
        write_str(&mut out, &one.room, 1, MAX_NAME)?;
        write_str(&mut out, &one.key, 1, MAX_KEY)?;
        out.push(one.fate.code());
    }
    Ok(out)
}

pub fn decode_fates(bytes: &[u8]) -> Result<(u32, Vec<Told>), CodecError> {
    rows(bytes, FATES_TAG, MAX_FATES, |bytes, pos| {
        let number = read_u64(bytes, pos)?;
        let person = read_string(bytes, pos, 1, MAX_AUTHOR)?;
        let room = read_string(bytes, pos, 1, MAX_NAME)?;
        let key = read_string(bytes, pos, 1, MAX_KEY)?;
        let [fate] = read_array::<1>(bytes, pos)?;
        Ok(Told { number, person, room, key, fate: Fate::from_code(fate)? })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::MAX_FRAME;
    use crate::request::{Request, decode_request, encode_request};

    fn longest() -> Suggested {
        let (by, room) = ("b".repeat(MAX_AUTHOR), "r".repeat(MAX_NAME));
        let (answers, text, note) = ("a".repeat(MAX_ANSWERS), "t".repeat(MAX_BODY), "n".repeat(MAX_NOTE));
        Suggested { number: 1, by, room, made_ms: 5, answers, text, note }
    }

    fn told(number: u64) -> Told {
        let fate = [Fate::Waiting, Fate::Later, Fate::Sent, Fate::Dropped][number as usize % 4];
        Told { number, person: "p".repeat(MAX_AUTHOR), room: "r".repeat(MAX_NAME), key: "k".repeat(MAX_KEY), fate }
    }

    #[test]
    fn the_requests_come_back_as_they_were_sent() -> Result<(), CodecError> {
        let suggest = Suggest { person: "p".into(), room: "r".into(), quoted: Some(3), key: "k".into(), text: "Words".into(), note: "Why".into() };
        assert!(!format!("{suggest:?}{:?}", longest()).contains("ttt") && !format!("{suggest:?}").contains("Words"));
        let bare = Suggest { quoted: None, note: String::new(), ..suggest.clone() };
        let requests = [
            Request::ServiceSuggest(suggest),
            Request::ServiceSuggest(bare),
            Request::ServiceSuggestions { withdraw: None },
            Request::ServiceSuggestions { withdraw: Some(7) },
            Request::Suggestions,
        ];
        for request in requests {
            let bytes = encode_request(9, &request)?;
            assert_eq!(decode_request(&bytes)?, (9, request));
            assert!((0..bytes.len()).all(|end| decode_request(&bytes[..end]).is_err()));
        }
        Ok(())
    }

    #[test]
    fn full_frames_fit_and_come_back_and_longer_or_damaged_ones_do_not() -> Result<(), CodecError> {
        let mut most = vec![longest(); MAX_SUGGESTIONS];
        let mut frame = encode_suggestions(9, &most)?;
        assert!(frame.len() <= MAX_FRAME);
        assert_eq!(decode_suggestions(&frame)?, (9, most.clone()));
        frame.push(0);
        assert_eq!(decode_suggestions(&frame), Err(CodecError::TrailingBytes));
        most.push(longest());
        assert_eq!(encode_suggestions(9, &most), Err(CodecError::FieldLength));

        let mut most: Vec<Told> = (1..=MAX_FATES as u64).map(told).collect();
        let mut frame = encode_fates(9, &most)?;
        assert!(frame.len() <= MAX_FRAME);
        assert_eq!(decode_fates(&frame)?, (9, most.clone()));
        most.push(told(0));
        assert_eq!(encode_fates(9, &most), Err(CodecError::FieldLength));
        // One more, whoever sent it: the count is the sixth byte.
        frame[5] += 1;
        frame.extend_from_slice(&encode_fates(9, &[told(0)])?[6..]);
        assert_eq!(decode_fates(&frame), Err(CodecError::FieldLength));
        let small = encode_fates(9, &[told(1), told(2)])?;
        assert!((0..small.len()).all(|end| decode_fates(&small[..end]).is_err()));
        Ok(())
    }
}
