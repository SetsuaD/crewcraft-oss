//! What the window asks about the server's stickers, and what comes of it (task T641).
//!
//! Owns: `Ask`, which `Command::Stickers` carries to the connection worker, and `News`, its answers. A sticker is put in a
//! message with `library::Ask::Attach`.

use crewcraft_client_core::stickers::Sticker;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    List,
    /// Make a sticker of a picture the person can read.
    Add {
        file: [u8; 16],
        name: String,
    },
    Remove {
        file: [u8; 16],
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// Whether the server has stickers.
    Offered(bool),
    /// All of them, by name; or why they are not there.
    All(Result<Vec<Sticker>, String>),
    /// What came of `Ask::Add`.
    Added(Result<(), String>),
    /// What came of `Ask::Remove`. When it is done, `All` follows by itself.
    Removed(Result<(), String>),
}
