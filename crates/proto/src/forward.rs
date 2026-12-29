//! Where a forwarded message comes from (task T440, docs/REQUIREMENTS.md "forwarding a message").
//!
//! Owns: `Origin` and its bytes, the same in the `Forwarded` push and in a current-state record. Called by: `push`,
//! `current`. The server fills it in from the message it copied; a client never says who wrote a message.
//!
//! Wire: `str author (1 to MAX_AUTHOR) | bool has_time | [u64 sent_ms]`.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, read_bool, read_string, read_u64, write_str};

/// Who wrote a forwarded message, and when. Of a message forwarded again, still the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub author: String,
    /// Unix milliseconds; `None` when the server does not know.
    pub sent_ms: Option<u64>,
}

pub(crate) fn write(out: &mut Vec<u8>, origin: &Origin) -> Result<(), CodecError> {
    write_str(out, &origin.author, 1, MAX_AUTHOR)?;
    out.push(u8::from(origin.sent_ms.is_some()));
    if let Some(sent_ms) = origin.sent_ms {
        out.extend_from_slice(&sent_ms.to_be_bytes());
    }
    Ok(())
}

pub(crate) fn read(bytes: &[u8], pos: &mut usize) -> Result<Origin, CodecError> {
    let author = read_string(bytes, pos, 1, MAX_AUTHOR)?;
    let sent_ms = if read_bool(bytes, pos)? { Some(read_u64(bytes, pos)?) } else { None };
    Ok(Origin { author, sent_ms })
}
