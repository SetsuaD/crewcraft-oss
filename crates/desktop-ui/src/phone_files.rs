//! The message box's buttons for a phone's own pickers (task T429), and how many of the picked files are still on their
//! way to the server, which a picture pasted on a computer is too (T472).
//!
//! Owns: `PhoneFiles`, the window's state for them. Called by: the composer in `lib.rs`. Calls: nothing.

use std::collections::BTreeMap;

use crewcraft_proto::push::MAX_ATTACHMENTS;
use egui::{RichText, ScrollArea, Ui};

use crate::{Action, live_label};

#[derive(Default)]
pub(crate) struct PhoneFiles {
    /// Whether the app can show the phone's pickers. Otherwise the message box asks for a path.
    pub(crate) offered: bool,
    /// How many files of each room are not there yet.
    adding: BTreeMap<String, usize>,
}

impl PhoneFiles {
    /// `files` picked for `room` are on their way.
    pub(crate) fn adding(&mut self, room: String, files: usize) {
        *self.adding.entry(room).or_default() += files;
    }

    /// One file for `room` is there, or will not be.
    pub(crate) fn one_done(&mut self, room: &str) {
        if let Some(files) = self.adding.get_mut(room) {
            *files = files.saturating_sub(1);
        }
    }

    pub(crate) fn adding_to(&self, room: &str) -> usize {
        self.adding.get(room).copied().unwrap_or(0)
    }

    pub(crate) fn signed_out(&mut self) {
        self.adding.clear();
    }

    /// What is happening to the files on their way.
    pub(crate) fn adding_ui(&self, ui: &mut Ui, room: &str) {
        match self.adding_to(room) {
            0 => {}
            1 => live_label(ui, "crewcraft-adding-files", RichText::new("Adding 1 file…")),
            files => live_label(ui, "crewcraft-adding-files", RichText::new(format!("Adding {files} files…"))),
        }
    }

    /// The buttons, or what is happening to the files picked. `attached` files wait for the next message already.
    pub(crate) fn ui(&self, ui: &mut Ui, room: &str, attached: usize, more: impl FnOnce(&mut Ui)) -> Option<Action> {
        let mut asked = None;
        self.adding_ui(ui, room);
        let most = MAX_ATTACHMENTS.saturating_sub(attached + self.adding_to(room));
        if most == 0 {
            ui.weak(format!("A message takes at most {MAX_ATTACHMENTS} files."));
            more(ui);
            return None;
        }
        // One row, moved with a finger where the phone is too narrow for it: a second one would take a message's room.
        ScrollArea::horizontal().id_salt("crewcraft-beside-message").show(ui, |ui| {
            ui.horizontal(|ui| {
                for (name, photos) in [("Attach photo", true), ("Attach file", false)] {
                    let button = ui.button(name);
                    if button.clicked() {
                        asked = Some(Action::PickFiles { room: room.to_owned(), photos, most });
                    }
                    if button.gained_focus() {
                        button.scroll_to_me(None);
                    }
                }
                more(ui);
            });
        });
        asked
    }
}
