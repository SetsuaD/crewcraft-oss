//! How much a message matters, in its writer's words (task T441).
//!
//! Owns: the two marks and their codes on the wire. Used by `request` (`Marked`), `push` (`Marked`) and `current`.

use crate::message::CodecError;

/// The mark on a message. A message without one is an ordinary message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Importance {
    Important,
    /// Important, and the people it is for are told again until they read it.
    Urgent,
}

impl Importance {
    /// The mark as one byte: 1 important, 2 urgent.
    pub fn code(self) -> u8 {
        match self {
            Self::Important => 1,
            Self::Urgent => 2,
        }
    }

    pub fn from_code(code: u8) -> Result<Self, CodecError> {
        match code {
            1 => Ok(Self::Important),
            2 => Ok(Self::Urgent),
            other => Err(CodecError::BadKind(other)),
        }
    }
}
