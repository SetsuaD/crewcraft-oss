//! The text of a message that was not sent goes back where it was written (task T436), so nobody types it again.
//!
//! Called by `lib.rs` with the app's `GivenBack`, and `before` also by `room_gone`. The status line shows why it was not
//! sent (`Update::Failed`) and, from here, where the text is. Keyboard focus stays where it is: the person may have gone
//! on to something else.

use crate::Window;

/// `text` followed by what was typed since it was sent.
pub(crate) fn before(text: &str, typed_since: &str) -> String {
    if typed_since.is_empty() { text.to_owned() } else { format!("{text}\n{typed_since}") }
}

impl Window {
    /// Put `text` back: in the thread of `parent` while it is open, else in the message box of `room`.
    pub(crate) fn given_back(&mut self, room: &str, parent: Option<u64>, text: &str, may_have_arrived: bool) {
        let thread = parent.is_some_and(|parent| self.open_thread() == Some((room, parent)));
        if thread {
            self.thread_draft = before(text, &self.thread_draft);
        } else {
            self.composer.set(room, &before(text, self.composer.draft(room)));
            if self.rooms.selected() == Some(room) && self.editing.is_none() {
                self.back_to_draft(room);
            }
        }
        let place = if thread { "the thread's message box".to_owned() } else { format!("the message box of {}", self.label(room)) };
        let again = if may_have_arrived { " It may have arrived all the same, so look before you send it again." } else { "" };
        self.announce(format!("Your message is back in {place}.{again}"));
    }
}
