//! Who may be heard and seen in a call (task T565): everybody, or only presenters and those who lead it.
//!
//! Owns: what there is to allow (`SPEAK`, `SHOW`, `SHARE`), `CallRoles`, and its bytes in the frame that `call_acts`
//! answers with. Announced by `more::CALL_ROLES`. The acts that change it are in `call_acts`; the media server is told with
//! `media_control`. Used by the chat server, the media server and the client. Also `MeetingRoles`, the roles chosen for a
//! meeting before it begins (task T566), announced by `more::MEETING_ROLES`.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `MeetingRoles` (`request::MEETING_ROLES`, tag 122): `u64 meeting | act`, an act of `call_acts`: `Look`, or one
//!   about roles. Answered `Ok { cursor }` with the meeting, and then one meeting roles frame with how they are then.
//! - meeting roles frame: `u8 tag (193) | u32 id | u8 may (0 or 1) | roles`, where roles are `u8 only | u8 n | n × str
//!   presenter`.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, write_str};

/// The first byte of a meeting roles frame.
pub const MEETING_ROLES_TAG: u8 = 193;

/// To be heard.
pub const SPEAK: u8 = 1;
/// To show a camera.
pub const SHOW: u8 = 2;
/// To share a screen.
pub const SHARE: u8 = 4;
/// All of them.
pub const EVERYTHING: u8 = SPEAK | SHOW | SHARE;

/// The most presenters a call has.
pub const MAX_PRESENTERS: usize = 64;

/// The roles in a call. Those who lead it may do everything and are not named here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallRoles {
    /// What only presenters may do, of `EVERYTHING`; 0 while everybody may do all.
    pub only: u8,
    /// Who presents, by address. They stay it when they leave the call and come back.
    pub presenters: Vec<String>,
}

/// The roles a meeting's call will begin with, as one person of its room is told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeetingRoles {
    /// Whether that person may change them now.
    pub may: bool,
    pub roles: CallRoles,
}

impl CallRoles {
    /// What `person`, who does not lead the call, may do.
    pub fn allows(&self, person: &str) -> u8 {
        if self.presenters.iter().any(|presenter| presenter == person) { EVERYTHING } else { EVERYTHING & !self.only }
    }
}

/// `what` in words, for a sentence such as "Only presenters may speak and share a screen."
pub fn in_words(what: u8) -> String {
    let words: Vec<&str> = [(SPEAK, "speak"), (SHOW, "show a camera"), (SHARE, "share a screen")]
        .into_iter()
        .filter(|(one, _)| what & one != 0)
        .map(|(_, words)| words)
        .collect();
    match words.split_last() {
        Some((last, before)) if !before.is_empty() => format!("{} and {last}", before.join(", ")),
        _ => words.concat(),
    }
}

/// `u8 only | u8 n | n × str presenter`.
pub(crate) fn write_roles(out: &mut Vec<u8>, roles: &CallRoles) -> Result<(), CodecError> {
    if roles.only & !EVERYTHING != 0 {
        return Err(CodecError::BadKind(roles.only));
    }
    let count = u8::try_from(roles.presenters.len()).ok().filter(|_| roles.presenters.len() <= MAX_PRESENTERS).ok_or(CodecError::FieldLength)?;
    out.extend_from_slice(&[roles.only, count]);
    roles.presenters.iter().try_for_each(|person| write_str(out, person, 1, MAX_AUTHOR))
}

pub(crate) fn read_roles(bytes: &[u8], pos: &mut usize) -> Result<CallRoles, CodecError> {
    let [only, count] = read_array::<2>(bytes, pos)?;
    if only & !EVERYTHING != 0 {
        return Err(CodecError::BadKind(only));
    }
    if usize::from(count) > MAX_PRESENTERS {
        return Err(CodecError::FieldLength);
    }
    let presenters = (0..count).map(|_| read_string(bytes, pos, 1, MAX_AUTHOR)).collect::<Result<_, _>>()?;
    Ok(CallRoles { only, presenters })
}

/// The meeting roles frame answering request `id`.
pub fn encode_meeting_roles(id: u32, roles: &MeetingRoles) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![MEETING_ROLES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.push(roles.may.into());
    write_roles(&mut out, &roles.roles)?;
    Ok(out)
}

/// The request id and the roles of a meeting roles frame.
pub fn decode_meeting_roles(bytes: &[u8]) -> Result<(u32, MeetingRoles), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != MEETING_ROLES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let may = match read_array::<1>(bytes, &mut pos)? {
        [0] => false,
        [1] => true,
        [other] => return Err(CodecError::BadKind(other)),
    };
    let roles = read_roles(bytes, &mut pos)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, MeetingRoles { may, roles }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_meeting_roles_frame_survives_the_wire_and_nothing_else_is_one() {
        let roles = MeetingRoles { may: true, roles: CallRoles { only: SPEAK | SHARE, presenters: vec!["ana@example.org".into()] } };
        let bytes = encode_meeting_roles(9, &roles).unwrap();
        assert_eq!(decode_meeting_roles(&bytes).unwrap(), (9, roles));
        for end in 0..bytes.len() {
            assert!(decode_meeting_roles(&bytes[..end]).is_err());
        }
        assert_eq!(decode_meeting_roles(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
        for (at, bad) in [(0, 1), (5, 2), (6, 8)] {
            let mut bytes = bytes.clone();
            bytes[at] = bad;
            assert_eq!(decode_meeting_roles(&bytes), Err(CodecError::BadKind(bad)));
        }
    }
}
