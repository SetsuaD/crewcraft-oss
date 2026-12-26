//! The composer at the bottom of the main pane: one draft per room, kept while the user switches rooms, and the
//! rules for when a draft may be sent. Task T301.

use std::collections::HashMap;

use crate::{Command, DraftError, MAX_DRAFT_CHARS};

/// The user's unsent text, per room.
#[derive(Debug, Default)]
pub struct Composer {
    /// Room name -> draft exactly as typed. A room with no draft has no entry.
    drafts: HashMap<String, String>,
    /// How often a draft changed (task T435).
    changes: u64,
}

impl Composer {
    /// No drafts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the room's draft with `text`, exactly as typed (no trimming here). An empty `text` clears it.
    pub fn set(&mut self, room: &str, text: &str) {
        if text == self.draft(room) {
            return;
        }
        self.changes += 1;
        if text.is_empty() {
            self.drafts.remove(room);
        } else {
            self.drafts.insert(room.to_owned(), text.to_owned());
        }
    }

    /// How often a draft changed since this composer was made: 0 while nobody has written anything (task T435).
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Put back `(room, text)` drafts kept from an earlier run of the app (task T435). What was written since stays, so
    /// nothing is put back once a draft has changed.
    pub fn restore(&mut self, drafts: Vec<(String, String)>) {
        if self.changes == 0 {
            self.drafts = drafts.into_iter().filter(|(_, text)| !text.is_empty()).collect();
        }
    }

    /// The room's draft, or "" when it has none.
    pub fn draft(&self, room: &str) -> &str {
        self.drafts.get(room).map_or("", String::as_str)
    }

    /// Every `(room, draft)` that would be sent as more than blank space, in the order of the rooms' names (task T413b).
    pub fn unsent(&self) -> Vec<(&str, &str)> {
        let mut drafts: Vec<_> = self.drafts.iter().filter(|(_, text)| !text.trim().is_empty()).collect();
        drafts.sort();
        drafts.into_iter().map(|(room, text)| (room.as_str(), text.as_str())).collect()
    }

    /// Send the room's draft. The text sent is the draft with leading and trailing whitespace removed (inner
    /// newlines and spaces are kept). Refuses with `DraftError::Empty` when nothing is left, and `DraftError::TooLong`
    /// when more than `MAX_DRAFT_CHARS` characters are left; a refusal keeps the draft unchanged. On success the
    /// room's draft is cleared and `Command::Post` is returned; other rooms' drafts are untouched.
    pub fn submit(&mut self, room: &str) -> Result<Command, DraftError> {
        let text = self.checked(room)?;
        let command = Command::Post { room: room.to_owned(), text };
        self.set(room, "");
        Ok(command)
    }

    /// As `submit`, but the draft replaces the text of the message at cursor `target` (task T316): `Command::Edit`,
    /// with the same trimming and the same refusals.
    pub fn submit_edit(&mut self, room: &str, target: u64) -> Result<Command, DraftError> {
        let text = self.checked(room)?;
        let command = Command::Edit { room: room.to_owned(), target, text };
        self.set(room, "");
        Ok(command)
    }

    /// As `submit`, but the message quotes the one at cursor `quoted` (task T342b): `Command::Quote`, without files.
    pub fn submit_quote(&mut self, room: &str, quoted: u64) -> Result<Command, DraftError> {
        let text = self.checked(room)?;
        self.set(room, "");
        Ok(Command::Quote { room: room.to_owned(), quoted, text, files: Vec::new() })
    }

    fn checked(&self, room: &str) -> Result<String, DraftError> {
        let text = self.draft(room).trim();
        if text.is_empty() {
            return Err(DraftError::Empty);
        }
        if text.chars().count() > MAX_DRAFT_CHARS {
            return Err(DraftError::TooLong);
        }
        Ok(text.to_owned())
    }
}
