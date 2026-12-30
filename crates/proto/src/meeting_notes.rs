//! The notes of a meeting, one text that everybody in its room writes together (task T558).
//!
//! Owns: what is asked about them and the notes frame. Announced by `more::MEETING_NOTES`. Used by the server's connection
//! and by the client's session.
//!
//! Wire (integers big-endian; `str` is a `u16` byte length then UTF-8):
//! - request `MeetingNotes` (`request::MEETING_NOTES`, tag 117): `u8 kind | u64 meeting | u64 version`, and for kind 2 `str
//!   text` (0 to MAX_BODY). Kind 1 reads them: answered `Ok { cursor }` with the version the notes have, 0 for a meeting
//!   that has none, and, when that is neither 0 nor the `version` the client has already, one notes frame. Kind 2 saves
//!   `text` in the place of version `version` (0 when there were none): answered `Ok { cursor }` with the version they then
//!   have, or `E_CONFLICT` when somebody else saved since, with nothing changed.
//! - notes frame: `u8 tag (187) | u32 id | u64 version | str by | u64 at_ms | str text`.

use crate::message::{CodecError, MAX_BODY};
use crate::request::{MAX_AUTHOR, read_array, read_string, read_u32, read_u64, write_str};

/// The first byte of a notes frame.
pub const NOTES_TAG: u8 = 187;

/// What is asked about the notes of a meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotesAsk {
    /// Read them; `known` is the version the client has, 0 for none.
    Read { meeting: u64, known: u64 },
    /// Save `text` in the place of version `version`.
    Save { meeting: u64, version: u64, text: String },
}

impl NotesAsk {
    pub fn meeting(&self) -> u64 {
        match self {
            Self::Read { meeting, .. } | Self::Save { meeting, .. } => *meeting,
        }
    }
}

/// The notes of a meeting as they are. Version 0 is a meeting without notes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes {
    pub version: u64,
    /// Who saved them last, and when.
    pub by: String,
    pub at_ms: u64,
    pub text: String,
}

/// The notes frame answering request `id`.
pub fn encode_notes(id: u32, notes: &Notes) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![NOTES_TAG];
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&notes.version.to_be_bytes());
    write_str(&mut out, &notes.by, 1, MAX_AUTHOR)?;
    out.extend_from_slice(&notes.at_ms.to_be_bytes());
    write_str(&mut out, &notes.text, 0, MAX_BODY)?;
    Ok(out)
}

/// The request id and the notes of a notes frame.
pub fn decode_notes(bytes: &[u8]) -> Result<(u32, Notes), CodecError> {
    let mut pos = 0;
    let [tag] = read_array::<1>(bytes, &mut pos)?;
    if tag != NOTES_TAG {
        return Err(CodecError::BadKind(tag));
    }
    let id = read_u32(bytes, &mut pos)?;
    let version = read_u64(bytes, &mut pos)?;
    let by = read_string(bytes, &mut pos, 1, MAX_AUTHOR)?;
    let at_ms = read_u64(bytes, &mut pos)?;
    let text = read_string(bytes, &mut pos, 0, MAX_BODY)?;
    if pos != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok((id, Notes { version, by, at_ms, text }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_notes_frame_survives_the_wire_and_nothing_else_is_one() {
        let notes = Notes { version: 3, by: "ana@example.org".into(), at_ms: 1_800_000_000_000, text: "Paint: blue\nNext: Bo asks".into() };
        let bytes = encode_notes(9, &notes).unwrap();
        assert_eq!(decode_notes(&bytes).unwrap(), (9, notes.clone()));
        for end in 0..bytes.len() {
            assert!(decode_notes(&bytes[..end]).is_err());
        }
        assert_eq!(decode_notes(&[bytes, vec![0]].concat()), Err(CodecError::TrailingBytes));
        assert!(encode_notes(9, &Notes { text: "x".repeat(MAX_BODY + 1), ..notes }).is_err());
    }
}
