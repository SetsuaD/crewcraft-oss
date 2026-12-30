//! Who may be heard and seen in a call (task T565): everybody, or only presenters and those who lead it.
//!
//! Owns: what there is to allow (`SPEAK`, `SHOW`, `SHARE`), `CallRoles`, and its bytes in the frame that `call_acts`
//! answers with. Announced by `more::CALL_ROLES`. The acts that change it are in `call_acts`; the media server is told with
//! `media_control`. Used by the chat server, the media server and the client.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_array, read_string, write_str};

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
