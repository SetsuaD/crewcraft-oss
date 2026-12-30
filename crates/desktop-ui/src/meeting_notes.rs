//! The notes of a meeting (task T558): a page of the Calendar area on which everybody in the meeting's room writes one text.
//!
//! Owns: `Writing` (whether the server keeps notes, and the page), what is saved when, and what the page says. Called by:
//! `calendar` and `Window::apply`. Calls: `Command::Notes`, `Command::SaveNotes`, `Command::CloseNotes`, and
//! `crewcraft_ui_model::notes::merge` for what two people changed at the same time.
//!
//! Leaving the page saves it. A page that could not be saved stays as it is, also behind the closed calendar.

use crewcraft_client_core::meeting_notes::Notes;
use crewcraft_proto::meeting::Meeting;
use crewcraft_ui_model::notes::merge;
use crewcraft_ui_model::{Command, MAX_DRAFT_CHARS};
use egui::{Button, RichText, TextEdit, Ui};

use crate::{Action, Window, live_label, shown_time};

#[derive(Default)]
pub(crate) struct Writing {
    /// Whether the server keeps notes for meetings.
    pub(crate) offered: bool,
    pub(crate) page: Option<Page>,
}

/// The notes on the screen.
pub(crate) struct Page {
    meeting: Meeting,
    /// Whether they were read.
    read: bool,
    /// The saved notes that `text` was made from.
    base: Notes,
    text: String,
    /// What somebody else saved while the person wrote.
    newer: Option<Notes>,
    /// The save under way.
    saving: bool,
    /// Save again as soon as `newer` is here: somebody was faster.
    again: bool,
    /// Close once it is saved.
    leaving: bool,
    /// Why the last thing asked did not work, or what a save did besides saving.
    says: Option<String>,
    /// Give the first button the keyboard focus: the page just opened.
    focus: bool,
}

impl Page {
    fn changed(&self) -> bool {
        self.text != self.base.text
    }

    /// What to send so that the text is saved, together with what somebody else saved.
    fn save(&mut self) -> Action {
        if let Some(newer) = self.newer.take() {
            let (text, both) = merge(&self.base.text, &self.text, &newer.text);
            if both {
                self.says = Some(format!("{} changed the same lines, so both are in the notes now. Look through them.", newer.by));
            }
            (self.text, self.base) = (text, newer);
        }
        self.saving = true;
        self.again = false;
        Action::Room(Command::SaveNotes { meeting: self.meeting.id, version: self.base.version, text: self.text.clone() })
    }
}

enum Pick {
    Leave,
    Save,
    Discard,
    Read,
}

impl Window {
    /// Read the notes of `meeting` and show them.
    pub(crate) fn open_notes(&mut self, meeting: Meeting) {
        self.actions.push(Action::Room(Command::Notes { meeting: meeting.id }));
        self.notes.page = Some(Page {
            meeting,
            read: false,
            base: Notes::default(),
            text: String::new(),
            newer: None,
            saving: false,
            again: false,
            leaving: false,
            says: None,
            focus: true,
        });
    }

    /// The notes of `meeting` as they are now: asked for, or changed by somebody while the page is open.
    pub(crate) fn notes_told(&mut self, meeting: u64, answer: Result<Notes, String>) {
        let Some(page) = self.notes.page.as_mut().filter(|page| page.meeting.id == meeting) else { return };
        match answer {
            Ok(notes) => {
                page.read = true;
                if notes.version == page.base.version {
                    return;
                }
                if page.changed() || page.saving {
                    page.newer = Some(notes);
                    if page.again {
                        let save = page.save();
                        self.actions.push(save);
                    }
                } else {
                    page.says = None;
                    page.text.clone_from(&notes.text);
                    page.base = notes;
                }
            }
            Err(why) => {
                page.again = false;
                page.leaving = false;
                page.says = Some(why);
            }
        }
    }

    /// What became of a save: the notes as saved, or why not; `Err(None)` when somebody else saved first.
    pub(crate) fn notes_saved(&mut self, meeting: u64, answer: Result<Notes, Option<String>>) {
        let Some(page) = self.notes.page.as_mut().filter(|page| page.meeting.id == meeting) else { return };
        page.saving = false;
        match answer {
            Ok(notes) => {
                page.base = notes;
                page.newer = page.newer.take().filter(|newer| newer.version > page.base.version);
                if page.leaving {
                    self.close_notes();
                }
            }
            // What they saved is on its way, or here already.
            Err(None) if page.newer.is_some() => {
                let save = page.save();
                self.actions.push(save);
            }
            Err(None) => page.again = true,
            Err(Some(why)) => {
                page.leaving = false;
                page.says = Some(why.clone());
                self.notice = Some(format!("The notes of {} are not saved. {why}", page.meeting.title));
            }
        }
    }

    fn close_notes(&mut self) {
        if self.notes.page.take().is_some() {
            self.actions.push(Action::Room(Command::CloseNotes));
        }
    }

    /// Leave the page, saving it first when there is something to save. The meeting it is about, or `None` when no page was
    /// open.
    pub(crate) fn leave_notes(&mut self) -> Option<u64> {
        let page = self.notes.page.as_mut()?;
        let meeting = page.meeting.id;
        if page.changed() || page.saving {
            page.leaving = true;
            if !page.saving && !page.again {
                let save = page.save();
                self.actions.push(save);
            }
        } else {
            self.close_notes();
        }
        Some(meeting)
    }

    /// The page.
    pub(crate) fn notes_ui(&mut self, ui: &mut Ui) -> Option<u64> {
        let clock = self.clock;
        let page = self.notes.page.as_mut()?;
        let read_only = self.archived.contains(&page.meeting.room);
        let mut pick = None;
        ui.heading(format!("Notes of {}", page.meeting.title));
        let says = match (&page.says, &page.newer) {
            (Some(says), _) => says.clone(),
            _ if !page.read => "Reading the notes…".to_owned(),
            (_, Some(newer)) => format!("{} changed them too. Saving puts both together.", newer.by),
            _ if page.base.version == 0 => "Nobody has written anything yet. Everybody in the room can.".to_owned(),
            _ => format!("Saved by {}, {}.", page.base.by, shown_time(clock, page.base.at_ms)),
        };
        live_label(ui, "crewcraft-notes-says", RichText::new(says));
        ui.horizontal_wrapped(|ui| {
            let back = ui.button(if page.changed() { "Save and go back" } else { "Back to the calendar" });
            if std::mem::take(&mut page.focus) {
                back.request_focus();
            }
            if back.clicked() {
                pick = Some(Pick::Leave);
            }
            if !page.read {
                if page.says.is_some() && ui.button("Try again").clicked() {
                    pick = Some(Pick::Read);
                }
            } else if !read_only || page.changed() {
                // Words from before the room was archived can only be discarded.
                let may = page.changed() && !page.saving;
                if !read_only && ui.add_enabled(may, Button::new("Save the notes")).clicked() {
                    pick = Some(Pick::Save);
                }
                if ui.add_enabled(may, Button::new("Discard my changes")).clicked() {
                    pick = Some(Pick::Discard);
                }
                ui.weak(match (page.saving, page.changed()) {
                    (true, _) => "Saving…",
                    (false, true) => "Not saved yet.",
                    (false, false) => "",
                });
            }
        });
        if !page.meeting.agenda.is_empty() {
            ui.strong("Agenda");
            ui.label(&page.meeting.agenda);
        }
        if page.read && read_only {
            ui.label("This room is archived: its notes can be read, not changed.");
            ui.label(&page.text);
        } else if page.read {
            let label = ui.label("Notes");
            // While it is being saved the text stays as it was sent.
            let words = TextEdit::multiline(&mut page.text).char_limit(MAX_DRAFT_CHARS).desired_rows(14).desired_width(f32::INFINITY);
            if ui.add(words.interactive(!page.saving)).labelled_by(label.id).changed() {
                page.says = None;
            }
        }
        match pick? {
            Pick::Leave => return self.leave_notes(),
            Pick::Save => {
                let save = page.save();
                self.actions.push(save);
            }
            Pick::Discard => {
                page.says = None;
                if let Some(newer) = page.newer.take() {
                    page.base = newer;
                }
                page.text.clone_from(&page.base.text);
            }
            Pick::Read => {
                page.says = None;
                self.actions.push(Action::Room(Command::Notes { meeting: page.meeting.id }));
            }
        }
        None
    }
}
