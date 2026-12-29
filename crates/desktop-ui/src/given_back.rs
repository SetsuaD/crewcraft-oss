//! The text of a message that was not sent goes back where it was written (task T436), so nobody types it again.
//!
//! Called by `lib.rs` with the app's `GivenBack` and `EditGivenBack` (task T437), and `before` also by `room_gone`. The status line shows why it was not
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
            let draft = self.thread_edit.as_mut().map_or(&mut self.thread_draft, |edit| &mut edit.waiting);
            *draft = before(text, draft);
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

    /// Edit on where a new wording was not saved: in its thread while that is open (T516), or in the message box now, or when its room is opened next if the person is elsewhere or already
    /// editing or quoting. It never becomes the room's unsent message, which would post it a second time.
    pub(crate) fn edit_given_back(&mut self, room: String, target: u64, text: String, may_have_arrived: bool) {
        let thread = self.parent_of(&room, target).map(|parent| (room.clone(), parent));
        let in_thread = thread.is_some() && thread == self.open_thread && self.thread_edit.is_none();
        let here = self.rooms.selected() == Some(room.as_str()) && self.editing.is_none() && self.quoting(&room).is_none();
        if let Some(thread) = thread.filter(|_| in_thread) {
            let focus = self.focus_to.take();
            self.edit_in_thread(thread, target, text);
            self.focus_to = focus;
        } else {
            self.edits_back.insert(room.clone(), (target, text));
            if here {
                self.edit_on(&room);
            }
        }
        let place = if in_thread {
            "in the thread's message box".to_owned()
        } else if here {
            "in the message box".to_owned()
        } else {
            format!("there when you open {} again", self.label(&room))
        };
        let again = if may_have_arrived { " It may have been saved all the same." } else { "" };
        self.announce(format!("Your new wording is {place}.{again}"));
    }

    /// Take up the edit of a message in `room` that was not saved, if there is one.
    pub(crate) fn edit_on(&mut self, room: &str) {
        if let Some((target, text)) = self.edits_back.remove(room) {
            self.editing = Some((room.to_owned(), target));
            self.draft = text;
        }
    }
}
