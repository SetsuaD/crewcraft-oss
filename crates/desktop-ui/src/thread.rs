//! What a person does with a message in the thread pane (task T516).
//!
//! Owns: which pane a message was chosen in, so that its buttons show and the keyboard stays there, and changing the words
//! of a reply in the thread's own box. The pane is drawn by `thread_ui` in `lib.rs`, and each action itself is made by
//! `message_action` there, as for the conversation.

use crate::mentions::Field;
use crate::{MessageAction, Return, Window};

/// A message that gets other words in the thread's box.
pub(crate) struct Edit {
    pub(crate) cursor: u64,
    /// The thread it is changed in, `(room, parent)`.
    thread: (String, u64),
    /// The reply that was being written, for afterwards.
    pub(crate) waiting: String,
}

impl Window {
    /// The chosen message, if it was chosen in the thread pane (`thread`), or in the conversation.
    pub(crate) fn chosen(&self, thread: bool) -> Option<u64> {
        self.selected_message.filter(|_| self.selected_thread.is_some() == thread)
    }

    /// What was begun in a thread ends with it, however it closed.
    pub(crate) fn threads_end(&mut self) {
        if self.selected_thread.is_some() && self.selected_thread != self.open_thread {
            self.selected_thread = None;
            self.selected_message = None;
        }
        if self.thread_edit.as_ref().is_some_and(|edit| Some(&edit.thread) != self.open_thread.as_ref()) {
            self.end_thread_edit();
        }
    }

    pub(crate) fn thread_action(&mut self, room: &str, parent: u64, action: Option<MessageAction>) {
        let here = Some((room.to_owned(), parent));
        let focus = match action {
            Some(MessageAction::Edit(cursor, text)) => {
                self.edit_in_thread((room.to_owned(), parent), cursor, text);
                return;
            }
            // The same message in the conversation is another choice.
            Some(MessageAction::Select(_)) => {
                if self.selected_thread != here {
                    self.selected_message = None;
                    self.selected_thread = here;
                }
                None
            }
            // The button that was pressed goes away with the choice.
            Some(MessageAction::React(cursor, ..) | MessageAction::Pin(cursor, _) | MessageAction::SaveMessage(cursor, _)) => {
                self.chosen(true).filter(|chosen| *chosen == cursor).map(Return::Message)
            }
            Some(MessageAction::Delete(_)) => Some(Return::ThreadReply),
            _ => None,
        };
        self.message_action(room, action);
        self.focus_to = focus.or(self.focus_to.take());
    }

    /// Write `text`, the words of the message at `cursor`, anew in the box of the open thread.
    pub(crate) fn edit_in_thread(&mut self, thread: (String, u64), cursor: u64, text: String) {
        self.end_thread_edit();
        let waiting = std::mem::replace(&mut self.thread_draft, text);
        self.thread_edit = Some(Edit { cursor, thread, waiting });
        self.write_after = Some(Field::Thread);
        self.selected_message = None;
        self.focus_to = Some(Return::ThreadReply);
    }

    /// The reply that was being written is back in the box.
    pub(crate) fn end_thread_edit(&mut self) {
        if let Some(edit) = self.thread_edit.take() {
            self.thread_draft = edit.waiting;
        }
    }
}
