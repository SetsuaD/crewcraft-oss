//! What a quote reply shows of the message it quotes (task T342a, docs/REQUIREMENTS.md "Quote replies").
//!
//! Owns: `Quote` and its bytes, the same in the `Quoted` push and in a current-state record. Called by: `push`,
//! `current`. The server builds every quote from the stored message at the moment it sends it; a client never does.
//!
//! Wire: `u64 of | bool live | [str author (1 to MAX_AUTHOR) | str text (0 to MAX_SNIPPET)]`, the author and text only
//! when live.

use crate::message::CodecError;
use crate::request::{MAX_AUTHOR, MAX_SNIPPET, read_bool, read_string, read_u64, write_str};

/// The message a quote reply quotes: its cursor in the same room, and what it says now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    pub of: u64,
    /// `None` once the quoted message was deleted.
    pub said: Option<Said>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub author: String,
    /// The beginning of the message's current plain text.
    pub text: String,
}

pub(crate) fn write(out: &mut Vec<u8>, quote: &Quote) -> Result<(), CodecError> {
    if quote.of == 0 {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&quote.of.to_be_bytes());
    out.push(u8::from(quote.said.is_some()));
    if let Some(said) = &quote.said {
        write_str(out, &said.author, 1, MAX_AUTHOR)?;
        write_str(out, &said.text, 0, MAX_SNIPPET)?;
    }
    Ok(())
}

pub(crate) fn read(bytes: &[u8], pos: &mut usize) -> Result<Quote, CodecError> {
    let of = read_u64(bytes, pos)?;
    if of == 0 {
        return Err(CodecError::FieldLength);
    }
    let said = if read_bool(bytes, pos)? {
        Some(Said { author: read_string(bytes, pos, 1, MAX_AUTHOR)?, text: read_string(bytes, pos, 0, MAX_SNIPPET)? })
    } else {
        None
    };
    Ok(Quote { of, said })
}
