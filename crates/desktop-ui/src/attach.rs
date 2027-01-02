//! Which way a computer gets files from the person (tasks T585, T587): through the system's file chooser, or, where the
//! app says there is none, by a typed path.
//!
//! Owns: the choice between the two, what becomes of the files chosen, and how many of those chosen for or dropped on a
//! message still fit in it. Called by: the composer and the updates in `lib.rs`, `go_to.rs`, the library, a shared
//! document, the person's card and the look of the server. The typed path's entry for a message is `Window::attach_ui`; a phone's pickers are
//! `phone_files.rs`.

use std::path::PathBuf;

use crewcraft_proto::push::MAX_ATTACHMENTS;
use crewcraft_proto::rules::Doing;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, News, Put};

use crate::{Action, Update, Window};

/// What files are chosen for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesFor {
    /// The next message in `room`.
    Message { room: String },
    /// The library of `room`, or a shared document.
    Library { room: String, put: Put },
    /// The person's profile picture.
    Picture,
    /// A theme for the server (task T654).
    Theme,
    /// The organization's logo (task T655).
    Logo,
}

impl FilesFor {
    /// Whether they may be more than one.
    pub fn several(&self) -> bool {
        matches!(self, Self::Message { .. } | Self::Library { put: Put::New { .. }, .. })
    }
}

/// Where files come from on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilesFrom {
    /// A phone's own pickers.
    Phone,
    /// The computer's file chooser.
    Chooser,
    /// A path the person types.
    Path,
}

/// What somebody reads who drops or pastes a file and may send none.
pub(crate) const NO_FILES: &str = "Your organization does not let you send files.";

impl Window {
    pub(crate) fn files_from(&self) -> FilesFrom {
        match (self.phone_files.offered, self.chooses_files) {
            (true, _) => FilesFrom::Phone,
            (false, true) => FilesFrom::Chooser,
            (false, false) => FilesFrom::Path,
        }
    }

    /// The person wants to attach files to the next message in `room`.
    pub(crate) fn attach_files(&mut self, room: &str) {
        if self.chooses_files {
            // The button has the keyboard again when the chooser closes.
            self.attach_focus = Some(false);
            self.actions.push(Action::ChooseFiles(FilesFor::Message { room: room.to_owned() }));
        } else {
            self.type_a_path();
        }
    }

    /// The app could show no chooser: from now on paths are typed, and this one is asked for at once.
    pub(crate) fn no_file_chooser(&mut self, wanted: FilesFor) {
        self.chooses_files = false;
        match wanted {
            FilesFor::Message { .. } => self.type_a_path(),
            FilesFor::Library { put: Put::Share { share, .. }, .. } => self.type_shared_path(share),
            FilesFor::Library { room, put } => self.type_library_path(&room, put),
            FilesFor::Picture => self.directory.picture.type_a_path(),
            FilesFor::Theme => self.type_look_path(false),
            FilesFor::Logo => self.type_look_path(true),
        }
    }

    fn type_a_path(&mut self) {
        self.attach_path.get_or_insert_default();
        self.attach_focus = Some(true);
    }

    pub(crate) fn files_chosen(&mut self, wanted: FilesFor, mut files: Vec<PathBuf>) {
        if !wanted.several() {
            files.truncate(1);
        }
        match wanted {
            FilesFor::Message { room } => self.add_files(&room, files),
            FilesFor::Library { room, put } => {
                match put {
                    Put::Share { share, .. } => self.sending_shared(share),
                    _ => self.apply(Update::Library(News::Adding { room: room.clone(), files: files.len() })),
                }
                let put = |path| Action::Room(Command::Library(Ask::Put { room: room.clone(), put, path }));
                self.actions.extend(files.into_iter().map(put));
            }
            FilesFor::Picture => self.actions.extend(files.pop().map(|path| self.directory.picture.give(Some(path)))),
            FilesFor::Theme => self.actions.extend(files.pop().map(|path| Action::Room(Command::ReadTheme { path }))),
            FilesFor::Logo => self.actions.extend(files.pop().map(|path| Action::Room(Command::ReadLogo { path }))),
        }
    }

    /// Upload `files`, chosen for or dropped on `room`, to attach to the next message there.
    pub(crate) fn add_files(&mut self, room: &str, mut files: Vec<PathBuf>) {
        if !files.is_empty() && !self.may(Doing::SendFiles) {
            self.notice = Some(NO_FILES.to_owned());
            return;
        }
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
