//! Direct messages in the window (T318, REQUIREMENTS 2.1 "Direct messages"): the Direct message form, which takes the
//! conversation's place, and what the person reads for a room.
//!
//! Owns: the form's state (`DirectForm`), its drawing and its updates, and `Window::label`. Called by `lib.rs`, which
//! draws the Direct message button under New room and passes on the worker's answers. The form finds people as New room
//! does (`new_room::PeopleSearch`) and hands `Command::OpenDirect` to the worker.
//!
//! A service that people may write to (T552) is found and written to like a person, and its button says it is one.
//!
//! A direct message's short name is made up by the server, so everywhere a room is named the window shows its label: the
//! other person's address. The short name stays the key: in commands, in focus and in what is kept for a room.

use std::collections::BTreeMap;

use crewcraft_client_core::room_view::RoomSetting;
use crewcraft_client_core::rules::Doing;
use crewcraft_ui_model::Command;
use egui::{Button, Key, Label, RichText, ScrollArea, Ui};

use crate::directory::Then;
use crate::new_room::{PeopleSearch, part};
use crate::{Action, MAX_SEARCH_BYTES, PhonePane, Window, author_text, focus_if, live_label};

/// The Direct message form.
#[derive(Default)]
pub(crate) struct DirectForm {
    /// The server opens direct messages.
    offered: bool,
    /// The form shows, unless another area covers it.
    pub(crate) open: bool,
    pub(crate) people: PeopleSearch,
    /// Someone was picked and the answer has not come.
    opening: bool,
    /// How many answers are still to come for people picked in a form that was cancelled since. They come in order,
    /// before this form's.
    cancelled: u32,
    error: Option<String>,
    focus_to: Option<Return>,
}

/// A control keyboard focus moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Return {
    /// The Direct message button, which opens the form.
    Open,
    Find,
}

impl DirectForm {
    /// An empty form, put away, on the same connection.
    fn cleared(&mut self) -> Self {
        let DirectForm { offered, people, cancelled, .. } = std::mem::take(self);
        Self { offered, people: people.cleared(), cancelled, ..Self::default() }
    }

    pub(crate) fn offered(&self) -> bool {
        self.offered
    }

    /// Whether an answer is still to come, which would be taken for that of a later question.
    pub(crate) fn waits(&self) -> bool {
        self.opening || self.cancelled > 0
    }

    /// Whoever asked for a direct message does not wait for it any more.
    pub(crate) fn unwanted(&mut self) {
        self.cancelled += 1;
    }

    fn answers_cancelled(&mut self) -> bool {
        let answers = self.cancelled > 0;
        self.cancelled = self.cancelled.saturating_sub(1);
        answers
    }
}

/// A room's name over its conversation: at most `share` of the row, so a long address leaves the call controls their
/// place. What does not fit shows on hover, and a screen reader reads all of it.
pub(crate) fn room_heading(ui: &mut Ui, text: RichText, share: f32) {
    ui.scope(|ui| {
        ui.set_max_width(ui.available_width() * share);
        ui.add(Label::new(text).truncate());
    });
}

/// What stands for the room with a person's own notes.
const NOTES: &str = "Notes (only you)";

impl Window {
    /// Whether `room` has the person's own notes.
    pub(crate) fn is_notes(&self, room: &str) -> bool {
        self.room_labels.get(room).is_some_and(|label| label == NOTES)
    }

    /// Whether a call in `room` could reach nobody: it has the person's own notes, or is a direct message with a service.
    pub(crate) fn nobody_answers(&self, room: &str) -> bool {
        self.is_notes(room) || self.room_labels.get(room).is_some_and(|label| crewcraft_proto::service::name_of(label).is_some())
    }

    /// Whether the person can begin a call in `room`.
    pub(crate) fn may_call(&self, room: &str) -> bool {
        self.may(Doing::StartCalls) && !self.nobody_answers(room)
    }

    /// What the person reads for `room`: the other person's address in a direct message, else its name.
    pub(crate) fn label(&self, room: &str) -> String {
        self.rooms.label(room).to_owned()
    }

    pub(crate) fn directs(&mut self, offered: bool, labels: BTreeMap<String, String>) {
        self.direct.offered = offered;
        self.direct.open &= offered;
        self.rooms.set_labels(labels.clone());
        self.room_labels = labels;
    }

    /// Put the forms away. What was typed in New room and Direct message stays.
    pub(crate) fn put_forms_away(&mut self) {
        self.new_room.open = false;
        self.direct.open = false;
        self.put_forward_away();
    }

    /// The button that opens the form, `height` high, when the server opens direct messages.
    pub(crate) fn direct_button(&mut self, ui: &mut Ui, height: f32) {
        if !self.direct.offered {
            return;
        }
        let button = ui.add_sized([ui.available_width(), height], Button::selectable(self.direct.open, "Direct message"));
        focus_if(&mut self.direct.focus_to, Return::Open, &button);
        if button.clicked() && !self.direct.open {
            self.open_direct(None);
        }
    }

    /// Open the form, looking for `find` when that is given.
    pub(crate) fn open_direct(&mut self, find: Option<String>) {
        self.put_forms_away();
        self.direct.open = true;
        self.direct.error = None;
        if let Some(find) = find {
            self.direct.people.text = find;
        }
        self.direct.people.ask_again();
        self.direct.focus_to = Some(Return::Find);
    }

    /// Put the form away and forget what was typed, with focus back on the button that opened it. A direct message
    /// already asked for still joins the list, without being opened.
    pub(crate) fn cancel_direct(&mut self) {
        let opening = self.direct.opening;
        self.direct = self.direct.cleared();
        self.direct.cancelled += u32::from(opening);
        self.direct.focus_to = Some(Return::Open);
    }

    /// The direct message is there: list it, and open it if the person is still waiting for it.
    pub(crate) fn direct_opened(&mut self, room: &str) {
        self.list_room(room);
        let label = self.label(room);
        let mut settings = self.rooms.settings(room);
        if self.direct.answers_cancelled() {
            // One they had hidden stays so: they changed their mind about it.
            if !settings.hidden {
                self.announce(format!("{label} is in your room list."));
            }
            return;
        }
        // Asked for from a person's card, or else in the form.
        let then = self.directory_opened(None);
        let here = then.is_some() || self.form_shows(self.direct.open);
        if then.is_some() {
            self.show_chat();
        }
        self.direct = self.direct.cleared();
        // They asked for it by name, so it is in the list again if they had hidden it.
        if std::mem::take(&mut settings.hidden) {
            self.rooms.set_settings(room, settings);
            self.actions.push(Action::Room(Command::SetRoomSetting { room: room.to_owned(), setting: RoomSetting::Hidden, on: false }));
        }
        if !here {
            return self.announce(format!("{label} is in your room list."));
        }
        self.list_all_rooms();
        self.results = None;
        self.open_room(room, true);
        self.phone_pane = PhonePane::Conversation;
        self.focus_room = Some(room.to_owned());
        self.announce(format!("Opened {label}."));
        if let Some(Then::Call { video }) = then {
            self.begin_call(room, video);
        }
    }

    pub(crate) fn direct_not_opened(&mut self, reason: String) {
        // For a form that was cancelled, or for one that signing out put away: not for the form there now.
        if self.direct.answers_cancelled() {
            self.notice = Some(reason);
            return;
        }
        if self.directory_opened(Some(&reason)).is_some() {
            return;
        }
        if !std::mem::take(&mut self.direct.opening) {
            self.notice = Some(reason);
            return;
        }
        self.direct.error = Some(reason.clone());
        if self.form_shows(self.direct.open) {
            self.direct.focus_to = Some(Return::Find);
        } else {
            self.notice = Some(reason);
        }
    }

    pub(crate) fn direct_ui(&mut self, ui: &mut Ui) {
        // What the other layout showed is behind the form now, should the window be resized or the phone turned.
        self.phone_pane = PhonePane::Chats;
        self.files_view = None;
        let form = &mut self.direct;
        if let Some(command) = form.people.ask() {
            self.actions.push(Action::Room(command));
        }
        // The person button lost focus while it waited; a field the person went on to keeps it.
        if form.error.is_some() && form.focus_to == Some(Return::Find) && ui.memory(|memory| memory.focused()).is_some() {
            form.focus_to = None;
        }
        let mut cancel = false;
        let mut picked = None;
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ScrollArea::vertical().id_salt("direct").auto_shrink(false).show(ui, |ui| {
                ui.heading("Direct message");
                if ui.add_enabled(!form.opening, Button::new(NOTES)).clicked() {
                    picked = Some(String::new());
                }
                let label = ui.label("Find people by email address");
                let find = ui.add(crate::one_line(&mut form.people.text).char_limit(MAX_SEARCH_BYTES).desired_width(320.0)).labelled_by(label.id);
                focus_if(&mut form.focus_to, Return::Find, &find);
                // Enter stays here: nobody is written to by a search, only by their own button.
                if find.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                    find.request_focus();
                }
                live_label(ui, "crewcraft-direct-people-found", RichText::new(form.people.describe()));
                for person in form.people.found() {
                    part(ui, ("direct", &person), |ui| {
                        if ui.add_enabled(!form.opening, Button::new(author_text(&person))).clicked() {
                            picked = Some(person.clone());
                        }
                    });
                }
                ui.add_space(8.0);
                if let Some(error) = &form.error {
                    live_label(ui, "crewcraft-direct-error", RichText::new(error).color(ui.visuals().warn_fg_color));
                }
                if form.opening {
                    live_label(ui, "crewcraft-direct-opening", RichText::new("Opening..."));
                }
                part(ui, ("direct-buttons", ""), |ui| cancel = ui.button("Cancel").clicked());
            });
        });
        if let Some(person) = picked {
            form.opening = true;
            form.error = None;
            self.notice = None;
            self.actions.push(Action::Room(Command::OpenDirect { person }));
        }
        if cancel {
            self.cancel_direct();
        }
    }
}
