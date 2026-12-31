//! Which way a computer attaches files to a message (task T585): through the system's file chooser, or, where the app
//! says there is none, by a typed path.
//!
//! Owns: the choice between the two, and how many of the files chosen or dropped still fit in the message. Called by:
//! the composer and the updates in `lib.rs`, and `go_to.rs`. The typed path's entry is `Window::attach_ui`; a phone's
//! pickers are `phone_files.rs`.

use std::path::PathBuf;

use crewcraft_proto::push::MAX_ATTACHMENTS;
use crewcraft_ui_model::Command;

use crate::{Action, Window};

impl Window {
    /// The person wants to attach files to the next message in `room`.
    pub(crate) fn attach_files(&mut self, room: &str) {
        if self.chooses_files {
            // The button has the keyboard again when the chooser closes.
            self.attach_focus = Some(false);
            self.actions.push(Action::ChooseFiles { room: room.to_owned() });
        } else {
            self.type_a_path();
        }
    }

    /// The app could show no chooser: from now on the message box asks for a path, and it asks for this one.
    pub(crate) fn no_file_chooser(&mut self) {
        self.chooses_files = false;
        self.type_a_path();
    }

    fn type_a_path(&mut self) {
        self.attach_path.get_or_insert_default();
        self.attach_focus = Some(true);
    }

    /// Upload `files`, chosen for or dropped on `room`, to attach to the next message there.
    pub(crate) fn add_files(&mut self, room: &str, mut files: Vec<PathBuf>) {
        let most = MAX_ATTACHMENTS.saturating_sub(self.pending_files(room).len() + self.phone_files.adding_to(room));
        if files.len() > most {
            files.truncate(most);
            self.notice = Some(format!("A message takes at most {MAX_ATTACHMENTS} files, so not all were added."));
        }
        if files.is_empty() {
            return;
        }
        self.phone_files.adding(room.to_owned(), files.len());
        self.actions.extend(files.into_iter().map(|path| Action::Room(Command::Attach { room: room.to_owned(), path })));
    }
}
