//! A text that several people write, on the screen: the notes of a meeting (T558) and those of a tab (T645).
//!
//! Owns: `Sheet`, which has the words, what somebody else saved meanwhile, what is to be saved when, and what the page says of
//! it. Called by `meeting_notes` and `room_tabs`, which send what it wants to the worker and pass the answers on. What two
//! people changed at the same time is put together by `crewcraft_ui_model::notes::merge`.
//!
//! Leaving a sheet saves it. One that could not be saved stays as it is.

use crewcraft_client_core::meeting_notes::Notes;
use crewcraft_ui_model::MAX_DRAFT_CHARS;
use crewcraft_ui_model::notes::merge;
use egui::{Button, RichText, TextEdit, Ui};

use crate::{Clock, live_label, shown_time};

pub(crate) struct Sheet {
    /// Whether the notes were read.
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

/// What a sheet wants.
pub(crate) enum Wants {
    Save {
        version: u64,
        text: String,
    },
    /// Read the notes again.
    Read,
    /// It is saved and can be closed.
    Close,
}

enum Pick {
    Leave,
    Save,
    Discard,
    Read,
}

/// What a sheet is drawn with.
pub(crate) struct Look {
    pub(crate) clock: Option<Clock>,
    /// Nobody can write here any more, or this person cannot.
    pub(crate) read_only: bool,
    /// What the button that leaves it says when nothing has to be saved.
    pub(crate) back: &'static str,
}

impl Sheet {
    pub(crate) fn new() -> Self {
        Self {
            read: false,
            base: Notes::default(),
            text: String::new(),
            newer: None,
            saving: false,
            again: false,
            leaving: false,
            says: None,
            focus: true,
        }
    }

    pub(crate) fn changed(&self) -> bool {
        self.text != self.base.text
    }

    /// Whether the sheet can go without words being lost.
    pub(crate) fn is_saved(&self) -> bool {
        !self.changed() && !self.saving
    }

    /// What to send so that the text is saved, together with what somebody else saved.
    fn save(&mut self) -> Wants {
        if let Some(newer) = self.newer.take() {
            let (text, both) = merge(&self.base.text, &self.text, &newer.text);
            if both {
                self.says = Some(format!("{} changed the same lines, so both are in the notes now. Look through them.", newer.by));
            }
            (self.text, self.base) = (text, newer);
        }
        self.saving = true;
        self.again = false;
        Wants::Save { version: self.base.version, text: self.text.clone() }
    }

    /// The notes as they are now: asked for, or changed by somebody while the sheet is open.
    pub(crate) fn told(&mut self, answer: Result<Notes, String>) -> Option<Wants> {
        match answer {
            Ok(notes) => {
                self.read = true;
                if notes.version == self.base.version {
                    return None;
                }
                if self.changed() || self.saving {
                    self.newer = Some(notes);
                    return self.again.then(|| self.save());
                }
                self.says = None;
                self.text.clone_from(&notes.text);
                self.base = notes;
            }
            Err(why) => {
                self.again = false;
                self.leaving = false;
                self.says = Some(why);
            }
        }
        None
    }

    /// What became of a save: the notes as saved, or why not; `Err(None)` when somebody else saved first.
    pub(crate) fn saved(&mut self, answer: Result<Notes, Option<String>>) -> Option<Wants> {
        self.saving = false;
        match answer {
            Ok(notes) => {
                self.base = notes;
                self.newer = self.newer.take().filter(|newer| newer.version > self.base.version);
                return self.leaving.then_some(Wants::Close);
            }
            // What they saved is on its way, or here already.
            Err(None) if self.newer.is_some() => return Some(self.save()),
            Err(None) => self.again = true,
            Err(Some(why)) => {
                self.leaving = false;
                self.says = Some(why);
            }
        }
        None
    }

    /// Leave the sheet, saving it first when there is something to save.
    pub(crate) fn leave(&mut self) -> Option<Wants> {
        if self.is_saved() {
            return Some(Wants::Close);
        }
        self.leaving = true;
        (!self.saving && !self.again).then(|| self.save())
    }

    /// What it says of the notes, and its buttons: what the sheet wants, and whether the person leaves it.
    pub(crate) fn head_ui(&mut self, ui: &mut Ui, look: &Look) -> (Option<Wants>, bool) {
        let mut pick = None;
        let says = match (&self.says, &self.newer) {
            (Some(says), _) => says.clone(),
            _ if !self.read => "Reading the notes…".to_owned(),
            (_, Some(newer)) => format!("{} changed them too. Saving puts both together.", newer.by),
            _ if self.base.version == 0 => "Nobody has written anything yet. Everybody in the room can.".to_owned(),
            _ => format!("Saved by {}, {}.", self.base.by, shown_time(look.clock, self.base.at_ms)),
        };
        live_label(ui, "crewcraft-notes-says", RichText::new(says));
        ui.horizontal_wrapped(|ui| {
            let back = ui.button(if self.changed() { "Save and go back" } else { look.back });
            if std::mem::take(&mut self.focus) {
                back.request_focus();
            }
            if back.clicked() {
                pick = Some(Pick::Leave);
            }
            if !self.read {
                if self.says.is_some() && ui.button("Try again").clicked() {
                    pick = Some(Pick::Read);
                }
            } else if !look.read_only || self.changed() {
                // Words from before the room was archived can only be discarded.
                let may = self.changed() && !self.saving;
                if !look.read_only && ui.add_enabled(may, Button::new("Save the notes")).clicked() {
                    pick = Some(Pick::Save);
                }
                if ui.add_enabled(may, Button::new("Discard my changes")).clicked() {
                    pick = Some(Pick::Discard);
                }
                ui.weak(match (self.saving, self.changed()) {
                    (true, _) => "Saving…",
                    (false, true) => "Not saved yet.",
                    (false, false) => "",
                });
            }
        });
        let wants = match pick {
            Some(Pick::Leave) => self.leave(),
            Some(Pick::Save) => Some(self.save()),
            Some(Pick::Discard) => {
                self.says = None;
                if let Some(newer) = self.newer.take() {
                    self.base = newer;
                }
                self.text.clone_from(&self.base.text);
                None
            }
            Some(Pick::Read) => {
                self.says = None;
                Some(Wants::Read)
            }
            None => None,
        };
        (wants, matches!(pick, Some(Pick::Leave)))
    }

    /// The words: to be written, or only read, which `why` explains.
    pub(crate) fn words_ui(&mut self, ui: &mut Ui, look: &Look, why: &str) {
        if !self.read {
            return;
        }
        if look.read_only {
            ui.label(why);
            ui.label(&self.text);
            return;
        }
        let label = ui.label("Notes");
        // While it is being saved the text stays as it was sent.
        let words = TextEdit::multiline(&mut self.text).char_limit(MAX_DRAFT_CHARS).desired_rows(14).desired_width(f32::INFINITY);
        if ui.add(words.interactive(!self.saving)).labelled_by(label.id).changed() {
            self.says = None;
        }
    }
}
