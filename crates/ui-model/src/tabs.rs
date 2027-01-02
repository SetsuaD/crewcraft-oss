//! What the window asks about the tabs of a room, and what comes of it (task T645).
//!
//! Owns: `Ask`, which `Command::Tabs` carries to the connection worker, and `News`, its answers. The tabs of the open room come
//! without being asked for, and again whenever they change.

use crewcraft_client_core::meeting_notes::Notes;
use crewcraft_client_core::tabs::{TabAsk, Tabs};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Add, rename, move or remove one.
    Change { room: String, change: TabAsk },
    /// Read the notes of `tab`, and again when somebody changes them, until `CloseNotes`.
    Notes { room: String, tab: u32 },
    /// Save `text` as its notes, in the place of version `version`.
    SaveNotes { room: String, tab: u32, version: u64, text: String },
    /// Stop reading them.
    CloseNotes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// Whether the server has tabs.
    Offered(bool),
    /// Those of the open room.
    All { room: String, tabs: Tabs },
    /// What came of a change. `All` comes before it when it is done.
    Changed { room: String, change: TabAsk, answer: Result<(), String> },
    /// The notes of a tab as they are now, or why they cannot be read.
    Notes { room: String, tab: u32, answer: Result<Notes, String> },
    /// The notes as `SaveNotes` saved them, or why it did not; `None` when somebody else saved first, and a `Notes` follows.
    NotesSaved { room: String, tab: u32, answer: Result<Notes, Option<String>> },
}
