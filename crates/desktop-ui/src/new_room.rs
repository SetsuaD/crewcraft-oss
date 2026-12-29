//! Making a group room (T317, REQUIREMENTS 2.2 "Group rooms"): the New room form, which takes the conversation's place.
//!
//! Owns: the form's state (`NewRoom`), its drawing and its updates. Called by `lib.rs`, which draws the New room button
//! where the room list is and passes on the worker's answers. The form asks for people as an address is typed, one
//! request at a time, and never makes a room itself: it hands `Command::CreateRoom` to the worker.
//!
//! What was typed and picked stays until the room is made or the person cancels: opening a room or another area only
//! puts the form away. Finding people (`PeopleSearch`) is shared with the Direct message form (`direct`) and the
//! Members pane (`members`).

use std::collections::BTreeSet;

use crewcraft_proto::new_room::{FoundPeople, MAX_ROOM_PEOPLE};
use crewcraft_ui_model::Command;
use egui::{Button, Id, Key, RichText, ScrollArea, TextEdit, Ui, UiBuilder};

use crate::{Action, MAX_SEARCH_BYTES, PhonePane, Window, focus_if, live_label};

/// The longest room name the form takes, in characters: the server's limit.
const MAX_NAME_CHARS: usize = 64;

/// The New room form.
#[derive(Default)]
pub(crate) struct NewRoom {
    /// The server lets people make rooms.
    pub(crate) offered: bool,
    /// The form shows, unless another area covers it.
    pub(crate) open: bool,
    name: String,
    pub(crate) people: PeopleSearch,
    picked: BTreeSet<String>,
    /// The room was asked for and the answer has not come.
    making: bool,
    /// How many answers are still to come for rooms asked for by a form that was cancelled since. They come in order,
    /// before this form's.
    cancelled: u32,
    /// Rooms someone else just added the person to, whose first unread count is not said over it.
    added: BTreeSet<String>,
    error: Option<String>,
    focus_to: Option<Return>,
}

/// Finding people by address as it is typed, one request at a time.
#[derive(Default)]
pub(crate) struct PeopleSearch {
    /// What was typed.
    pub(crate) text: String,
    /// The last answer and the search it answers; `None` in it when the people could not be read.
    found: Option<(String, Option<FoundPeople>)>,
    /// The search that was sent and not answered yet.
    asked: Option<String>,
}

impl PeopleSearch {
    /// The connection is new: what was asked over the last one is not answered any more, and people may have changed.
    fn reconnected(&mut self) {
        self.asked = None;
        self.found = None;
    }

    /// Look again for what is typed: people may have changed since.
    pub(crate) fn ask_again(&mut self) {
        self.found = None;
    }

    /// Nothing typed, on the same connection.
    pub(crate) fn cleared(self) -> Self {
        Self { asked: self.asked, ..Self::default() }
    }

    fn answered(&mut self, query: &str, found: Option<FoundPeople>) {
        if self.asked.as_deref() == Some(query) {
            self.asked = None;
        }
        self.found = Some((query.to_owned(), found));
    }

    /// The request for what is typed now, when it is not known and nothing is being asked.
    pub(crate) fn ask(&mut self) -> Option<Command> {
        if self.asked.is_some() || self.matches().is_some() {
            return None;
        }
        let query = self.search().to_owned();
        self.asked = Some(query.clone());
        Some(Command::FindPeople { query })
    }

    /// What was typed, without the space around it.
    fn search(&self) -> &str {
        self.text.trim()
    }

    /// What the search found, once it is about what is typed now.
    fn matches(&self) -> Option<&Option<FoundPeople>> {
        self.found.as_ref().filter(|(query, _)| query == self.search()).map(|(_, found)| found)
    }

    /// The people it found.
    pub(crate) fn found(&self) -> Vec<String> {
        self.matches().and_then(Option::as_ref).map(|found| found.people.clone()).unwrap_or_default()
    }

    /// The line under the search: how many people it found.
    pub(crate) fn describe(&self) -> String {
        match self.matches() {
            None => "Looking for people...".to_owned(),
            Some(None) => "The people here could not be loaded. Change the search to try again.".to_owned(),
            Some(Some(found)) => match (found.people.len(), found.more) {
                (0, _) if self.search().is_empty() => "Nobody else has an account here yet.".to_owned(),
                (0, _) => "Nobody matches.".to_owned(),
                (1, false) => "1 person found.".to_owned(),
                (count, false) => format!("{count} people found."),
                (count, true) => format!("The first {count} people. Type more of an address to find others."),
            },
        }
    }
}

/// Draw part of the form with ids of its own, so a list that grows or shrinks above it does not move keyboard focus to
/// another control.
pub(crate) fn part<R>(ui: &mut Ui, name: (&str, &str), draw: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().scope_id(Id::unique(("crewcraft-new-room", name))), draw).inner
}

/// A control of the form that keyboard focus moves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Return {
    /// The New room button, which opens the form.
    Open,
    Name,
    Find,
    Create,
}

impl NewRoom {
    /// The connection is new: what was asked over the last one is not answered any more, and people may have changed.
    pub(crate) fn reconnected(&mut self) {
        self.people.reconnected();
        self.added.clear();
    }

    /// Whether the person was just told they are in `room`, so its first unread count need not be said too.
    pub(crate) fn just_added(&mut self, room: &str) -> bool {
        self.added.remove(room)
    }

    /// An empty form, put away, on the same connection.
    fn cleared(&mut self) -> Self {
        let NewRoom { offered, people, cancelled, added, .. } = std::mem::take(self);
        Self { offered, people: people.cleared(), cancelled, added, ..Self::default() }
    }

    /// Whether the answer that came is for a form that was cancelled.
    fn answers_cancelled(&mut self) -> bool {
        let answers = self.cancelled > 0;
        self.cancelled = self.cancelled.saturating_sub(1);
        answers
    }
}

impl Window {
    /// The button that opens the form, `height` high, when the server lets people make rooms.
    pub(crate) fn new_room_button(&mut self, ui: &mut Ui, height: f32) {
        if !self.new_room.offered {
            return;
        }
        let button = ui.add_sized([ui.available_width(), height], Button::selectable(self.new_room.open, "New room"));
        focus_if(&mut self.new_room.focus_to, Return::Open, &button);
        if button.clicked() && !self.new_room.open {
            self.open_new_room();
        }
    }

    pub(crate) fn open_new_room(&mut self) {
        self.put_forms_away();
        self.new_room.open = true;
        self.new_room.people.ask_again();
        self.new_room.focus_to = Some(Return::Name);
    }

    /// Put the form away and forget what was typed, with focus back on the button that opened it. A room already asked
    /// for is still made: it joins the list without being opened.
    pub(crate) fn cancel_new_room(&mut self) {
        let making = self.new_room.making;
        self.new_room = self.new_room.cleared();
        self.new_room.cancelled += u32::from(making);
        self.new_room.focus_to = Some(Return::Open);
    }

    pub(crate) fn found_people(&mut self, query: String, found: Option<FoundPeople>) {
        self.new_room.people.answered(&query, found.clone());
        self.members.people.answered(&query, found.clone());
        self.direct.people.answered(&query, found);
    }

    /// The connection is new, for the forms and the Members pane.
    pub(crate) fn forms_reconnected(&mut self) {
        self.new_room.reconnected();
        self.members.people.reconnected();
        self.direct.people.reconnected();
    }

    /// Whether a form that is `open` is what the person is looking at, not behind another area.
    pub(crate) fn form_shows(&self, open: bool) -> bool {
        let covered = self.activity_filter.is_some()
            || self.calendar.open
            || self.saved_view
            || self.files_view.is_some()
            || self.calls_page.open
            || self.find.open;
        open && !covered && self.phone_pane != PhonePane::Account
    }

    /// The room was made: list it, and open it if the person is still waiting for it.
    pub(crate) fn room_made(&mut self, room: &str) {
        self.list_room(room);
        if !self.new_room.answers_cancelled() {
            let waiting = self.form_shows(self.new_room.open);
            self.new_room = self.new_room.cleared();
            if waiting {
                self.list_all_rooms();
                self.results = None;
                self.open_room(room, true);
                self.phone_pane = PhonePane::Conversation;
                self.focus_room = Some(room.to_owned());
            }
        }
        self.announce(format!("Made the room {room}."));
    }

    pub(crate) fn room_not_made(&mut self, reason: String) {
        // For a form that was cancelled, or for one that signing out put away: not for the form there now.
        if self.new_room.answers_cancelled() || !std::mem::take(&mut self.new_room.making) {
            self.notice = Some(reason);
            return;
        }
        // Kept with what was typed, wherever the person is now: the room may have been made after all.
        self.new_room.error = Some(reason.clone());
        if self.form_shows(self.new_room.open) {
            self.new_room.focus_to = Some(Return::Create);
        } else {
            self.notice = Some(reason);
        }
    }

    pub(crate) fn rooms_added(&mut self, rooms: &[String]) {
        for room in rooms {
            self.list_room(room);
        }
        // Nobody is added to a direct message: it comes with what the other person wrote, which its unread count says.
        let (directs, rooms): (Vec<&String>, Vec<&String>) = rooms.iter().partition(|room| self.room_labels.contains_key(*room));
        self.new_room.added.extend(rooms.iter().map(|room| (*room).clone()));
        match (rooms.as_slice(), directs.as_slice()) {
            ([], []) => {}
            ([], [room]) => self.announce(format!("{} is in your room list now.", self.label(room))),
            ([], directs) => self.announce(format!("{} direct messages are in your room list now.", directs.len())),
            ([room], _) => self.announce(format!("You were added to {room}.")),
            (rooms, _) => self.announce(format!("You were added to {} rooms.", rooms.len())),
        }
    }

    /// List a room the person is in now, with their settings for it.
    pub(crate) fn list_room(&mut self, room: &str) {
        self.rooms.add(room);
        if let Some(settings) = self.room_settings.get(room) {
            self.rooms.set_settings(room, *settings);
        }
    }

    pub(crate) fn new_room_ui(&mut self, ui: &mut Ui) {
        // What the other layout showed is behind the form now, should the window be resized or the phone turned.
        self.phone_pane = PhonePane::Chats;
        self.files_view = None;
        let form = &mut self.new_room;
        if let Some(command) = form.people.ask() {
            self.actions.push(Action::Room(command));
        }
        // Create lost focus while it waited; a field the person went on to keeps it.
        if form.focus_to == Some(Return::Create) && ui.memory(|memory| memory.focused()).is_some() {
            form.focus_to = None;
        }
        let mut cancel = false;
        let mut create = false;
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ScrollArea::vertical().id_salt("new-room").auto_shrink(false).show(ui, |ui| {
                ui.heading("New room");
                let label = ui.label("Room name");
                let name = ui.add(TextEdit::singleline(&mut form.name).char_limit(MAX_NAME_CHARS).desired_width(320.0)).labelled_by(label.id);
                focus_if(&mut form.focus_to, Return::Name, &name);
                let label = ui.label("Find people by email address");
                let find =
                    ui.add(TextEdit::singleline(&mut form.people.text).char_limit(MAX_SEARCH_BYTES).desired_width(320.0)).labelled_by(label.id);
                focus_if(&mut form.focus_to, Return::Find, &find);
                // Enter goes on to the people, and stays there: a room is only made by its button, never before the
                // people are picked.
                if (name.lost_focus() || find.lost_focus()) && ui.input(|input| input.key_pressed(Key::Enter)) {
                    find.request_focus();
                }
                live_label(ui, "crewcraft-people-found", RichText::new(form.people.describe()));
                for person in form.people.found() {
                    part(ui, ("found", &person), |ui| {
                        let mut on = form.picked.contains(&person);
                        if ui.checkbox(&mut on, &person).changed() {
                            form.error = None;
                            if !on {
                                form.picked.remove(&person);
                            } else if form.picked.len() < MAX_ROOM_PEOPLE {
                                form.picked.insert(person.clone());
                            } else {
                                form.error = Some(format!("A new room takes up to {MAX_ROOM_PEOPLE} people."));
                            }
                        }
                    });
                }
                ui.add_space(8.0);
                ui.strong(match form.picked.len() {
                    0 => "Only you will be in the room.".to_owned(),
                    1 => "You and 1 other person will be in the room:".to_owned(),
                    count => format!("You and {count} other people will be in the room:"),
                });
                let mut removed = None;
                for person in &form.picked {
                    part(ui, ("picked", person), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(person);
                            // Its name says whom it removes; the row already shows the address.
                            let remove = ui.button("Remove");
                            ui.ctx().accesskit_node_builder(remove.id, |node| node.set_label(format!("Remove {person}")));
                            if remove.clicked() {
                                removed = Some(person.clone());
                            }
                        });
                    });
                }
                if let Some(person) = removed {
                    form.picked.remove(&person);
                    form.error = None;
                    // The button that had focus is gone.
                    form.focus_to = Some(Return::Find);
                }
                ui.add_space(8.0);
                if let Some(error) = &form.error {
                    live_label(ui, "crewcraft-new-room-error", RichText::new(error).color(ui.visuals().warn_fg_color));
                }
                if form.making {
                    live_label(ui, "crewcraft-new-room-making", RichText::new("Making the room..."));
                }
                part(ui, ("buttons", ""), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let button = ui.add_enabled(!form.making && !form.name.trim().is_empty(), Button::new("Create room"));
                        focus_if(&mut form.focus_to, Return::Create, &button);
                        create = button.clicked();
                        cancel = ui.button("Cancel").clicked();
                    });
                });
            });
        });
        if create {
            form.making = true;
            form.error = None;
            self.notice = None;
            let (name, people) = (form.name.trim().to_owned(), form.picked.iter().cloned().collect());
            self.actions.push(Action::Room(Command::CreateRoom { name, people }));
        }
        if cancel {
            self.cancel_new_room();
        }
    }
}
