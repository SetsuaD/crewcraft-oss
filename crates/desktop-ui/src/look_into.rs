//! A moderator looks into rooms they are not in (task T495): the list of the server's rooms and what is written in one.
//!
//! Owns: the dialog, its way in from the reported messages, and the line under a room's members that tells everybody that
//! moderators can do this. The server writes each page it sends to its audit log, so the dialog asks for a page only when
//! the person presses a button.

use crewcraft_client_core::look_into::{Ask, Page, SomeMessage, SomeRoom};
use crewcraft_ui_model::Command;
use egui::{Align, Align2, Button, Id, Key, Label, RichText, ScrollArea, Sense, TextEdit, Ui, vec2};

use crate::new_room::part;
use crate::{Action, MAX_SEARCH_BYTES, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, author_text, focus_if, live_label, shown_time};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Focus {
    Words,
    /// The room of this short name in the list.
    Room(String),
    /// The message at this cursor.
    Message(u64),
    Back,
}

/// The room whose messages are shown.
struct Reading {
    room: SomeRoom,
    /// The newest first.
    messages: Vec<SomeMessage>,
    more: bool,
}

#[derive(Default)]
pub(crate) struct LookInto {
    /// Whether the server lets moderators do this.
    pub(crate) offered: bool,
    /// Whether a service may read rooms it is not in.
    pub(crate) service_looks: bool,
    pub(crate) open: bool,
    opener: Option<Id>,
    words: String,
    /// What the server was asked and has not answered yet.
    asked: Option<Ask>,
    /// The room `asked` is about, when it is to be read from its newest message.
    opening: Option<SomeRoom>,
    /// The words of the list shown; `None` before the first one.
    listed: Option<String>,
    rooms: Vec<SomeRoom>,
    more: bool,
    reading: Option<Reading>,
    /// Why the last one failed.
    failed: String,
    focus_to: Option<Focus>,
}

impl LookInto {
    fn ask(&mut self, ask: Ask) -> Action {
        self.failed.clear();
        self.asked = Some(ask.clone());
        Action::Room(Command::LookInto(ask))
    }
}

/// What a room is called: a direct message by its people.
fn called(room: &SomeRoom) -> String {
    match room.people.as_slice() {
        [] => room.name.clone(),
        people => format!("Direct message of {}", people.iter().map(|person| author_text(person)).collect::<Vec<_>>().join(" and ")),
    }
}

impl Window {
    /// Whether this person can look into rooms: the server does it, and they are a moderator.
    pub(crate) fn looks_into(&self) -> bool {
        self.look_into.offered && self.reports_listed()
    }

    pub(crate) fn open_look_into(&mut self, opener: Option<Id>) {
        self.look_into = LookInto { offered: self.look_into.offered, open: true, opener, focus_to: Some(Focus::Words), ..LookInto::default() };
    }

    /// Nothing of what was read is kept.
    pub(crate) fn close_look_into(&mut self) {
        let opener = self.look_into.opener.take();
        self.look_into = LookInto { offered: self.look_into.offered, ..LookInto::default() };
        self.give_focus_back(opener);
    }

    /// The server's answer. One that nobody waits for any more is not shown.
    pub(crate) fn looked_into(&mut self, ask: &Ask, answer: Result<(Page, bool), String>) {
        let form = &mut self.look_into;
        if !form.open || form.asked.as_ref() != Some(ask) {
            return;
        }
        form.asked = None;
        let opening = form.opening.take();
        match (ask, answer) {
            (Ask::Rooms { words, after }, Ok((Page::Rooms(rooms), more))) => {
                if after.is_none() {
                    form.rooms.clear();
                    form.listed = Some(words.clone());
                } else {
                    form.focus_to = rooms.first().map(|room| Focus::Room(room.place.room.clone()));
                }
                form.rooms.extend(rooms);
                form.more = more;
            }
            (Ask::Messages { before, .. }, Ok((Page::Messages(messages), more))) => {
                if let Some(room) = opening {
                    form.focus_to = Some(messages.first().map_or(Focus::Back, |newest| Focus::Message(newest.cursor)));
                    form.reading = Some(Reading { room, messages, more });
                } else if let Some(reading) = &mut form.reading {
                    // The older ones come above the message that was the first: it stays where the person is.
                    form.focus_to = Some(Focus::Message(*before));
                    reading.messages.extend(messages);
                    reading.more = more;
                }
            }
            (_, Ok(_)) => form.failed = "The server's answer was not understood.".to_owned(),
            (_, Err(why)) => form.failed = why,
        }
    }

    /// What everybody can read under the members of a room: that moderators can read it.
    pub(crate) fn look_into_note(ui: &mut Ui) {
        let note = "Moderators of this server can read this conversation. Each time they do, the server's audit log says who read what.";
        ui.add(Label::new(RichText::new(note).weak()).wrap());
    }

    /// What everybody can read under the members of a room that is no direct message, while a service can read it without
    /// being in it (task T554).
    pub(crate) fn service_looks_note(ui: &mut Ui) {
        let note = "A service of this server can also read this room without being in it. The audit log has that too.";
        ui.add(Label::new(RichText::new(note).weak()).wrap());
    }

    /// The dialog, over whatever the window shows. Esc goes back from a room to the list, then closes it.
    pub(crate) fn look_into_ui(&mut self, ui: &mut Ui) {
        if !self.look_into.open {
            return;
        }
        if !self.looks_into() {
            return self.close_look_into();
        }
        let clock = self.clock;
        let form = &mut self.look_into;
        let mut did = None;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-look-into");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(640.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            did = if form.reading.is_some() { reading_ui(ui, form, clock, screen.y) } else { rooms_ui(ui, form, clock, screen.y) };
        });
        if dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            did = Some(if form.reading.is_some() { Did::Back } else { Did::Close });
        }
        match did {
            None => {}
            Some(Did::Close) => self.close_look_into(),
            Some(Did::Back) => {
                // An older page that is still on its way belongs to the room that is closed.
                form.asked = None;
                form.failed.clear();
                form.focus_to = form.reading.take().map(|reading| Focus::Room(reading.room.place.room));
            }
            Some(Did::List { older }) => {
                let after = form.rooms.last().filter(|_| older).map(|room| room.place.clone());
                let words = if older { form.listed.clone().unwrap_or_default() } else { form.words.trim().to_owned() };
                let action = form.ask(Ask::Rooms { words, after });
                self.actions.push(action);
            }
            Some(Did::Read(room)) => {
                let action = form.ask(Ask::Messages { room: room.place.room.clone(), before: 0 });
                form.opening = Some(room);
                self.actions.push(action);
            }
            Some(Did::Older) => {
                let oldest = form.reading.as_ref().and_then(|reading| Some((reading.room.place.room.clone(), reading.messages.last()?.cursor)));
                if let Some((room, before)) = oldest {
                    let action = form.ask(Ask::Messages { room, before });
                    self.actions.push(action);
                }
            }
        }
    }
}

/// What the moderator pressed.
enum Did {
    List { older: bool },
    Read(SomeRoom),
    Older,
    Back,
    Close,
}

fn rooms_ui(ui: &mut Ui, form: &mut LookInto, clock: Option<crate::Clock>, height: f32) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    ui.heading("Look into any room");
    ui.add(Label::new("As a moderator you can read rooms and direct messages you are not in, but nobody's own notes. Each list and each page you open is written to the server's audit log with your name.").wrap());
    ui.add_space(4.0);
    let label = ui.label("Part of a room's name, or of a person's address (optional)");
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 110.0).max(80.0);
        let words = TextEdit::singleline(&mut form.words).char_limit(MAX_SEARCH_BYTES / 4).desired_width(width);
        let words = ui.add(words).labelled_by(label.id);
        focus_if(&mut form.focus_to, Focus::Words, &words);
        let enter = words.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if ui.add_enabled(!waits, Button::new("List rooms")).clicked() || (enter && !waits) {
            did = Some(Did::List { older: false });
        }
    });
    let says = match (&form.listed, form.rooms.len()) {
        _ if !form.failed.is_empty() => form.failed.clone(),
        _ if waits => "Asking the server…".to_owned(),
        (None, _) => String::new(),
        (Some(_), 0) => "There is no such room.".to_owned(),
        (Some(_), 1) => "1 room.".to_owned(),
        (Some(_), count) if form.more => format!("The first {count} rooms, those with the newest messages first."),
        (Some(_), count) => format!("{count} rooms, those with the newest messages first."),
    };
    live_label(ui, "crewcraft-look-into-says", RichText::new(says));
    let height = (height - 290.0).max(80.0);
    let list = ScrollArea::vertical().id_salt("look-into-rooms").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
    list.show(ui, |ui| {
        for room in &form.rooms {
            let people = match (room.people.is_empty(), room.members) {
                (false, _) => String::new(),
                (true, 1) => ", 1 person".to_owned(),
                (true, count) => format!(", {count} people"),
            };
            let archive = if room.archive { ", archive" } else { "" };
            let last = if room.place.last_ms == 0 { String::new() } else { format!(", {}", shown_time(clock, room.place.last_ms)) };
            part(ui, ("look-into-room", &room.place.room), |ui| {
                let text = format!("{}{people}{archive}{last}", called(room));
                let button = ui.add_enabled(!waits, Button::new(text).wrap().min_size(vec2(0.0, TOUCH_TARGET)));
                focus_if(&mut form.focus_to, Focus::Room(room.place.room.clone()), &button);
                if button.gained_focus() {
                    button.scroll_to_me(None);
                }
                if button.clicked() {
                    did = Some(Did::Read(room.clone()));
                }
            });
        }
        if form.more {
            let more = ui.add_enabled(!waits, Button::new("Show more rooms").min_size(vec2(0.0, TOUCH_TARGET)));
            if more.gained_focus() {
                more.scroll_to_me(None);
            }
            if more.clicked() {
                did = Some(Did::List { older: true });
            }
        }
    });
    if ui.button("Done").clicked() {
        did = Some(Did::Close);
    }
    did
}

fn reading_ui(ui: &mut Ui, form: &mut LookInto, clock: Option<crate::Clock>, height: f32) -> Option<Did> {
    let mut did = None;
    let waits = form.asked.is_some();
    let Some(Reading { room, messages, more }) = &form.reading else { return None };
    ui.add(Label::new(RichText::new(called(room)).heading()).truncate());
    ui.add(Label::new(RichText::new("You read this as a moderator. The audit log has your name and what you read.").weak()).wrap());
    let says = match messages.len() {
        _ if !form.failed.is_empty() => form.failed.clone(),
        _ if waits => "Asking the server…".to_owned(),
        0 => "There are no messages here.".to_owned(),
        1 => "1 message.".to_owned(),
        count if *more => format!("The newest {count} messages."),
        count => format!("{count} messages."),
    };
    live_label(ui, "crewcraft-look-into-says", RichText::new(says));
    let height = (height - 210.0).max(80.0);
    let list = ScrollArea::vertical().id_salt(("look-into-messages", &room.place.room)).max_height(height).min_scrolled_height(height);
    list.auto_shrink([false, true]).show(ui, |ui| {
        if *more {
            let older = ui.add_enabled(!waits, Button::new("Show older messages").min_size(vec2(0.0, TOUCH_TARGET)));
            if older.gained_focus() {
                older.scroll_to_me(None);
            }
            if older.clicked() {
                did = Some(Did::Older);
            }
        }
        for message in messages.iter().rev() {
            let when = if message.sent_ms == 0 { String::new() } else { format!(", {}", shown_time(clock, message.sent_ms)) };
            ui.add_space(6.0);
            ui.add(Label::new(RichText::new(format!("{}{when}", author_text(&message.author))).strong()).wrap());
            // Tab reaches it, so that the list scrolls by keyboard.
            let said = ui.add(Label::new(&message.text).wrap().sense(Sense::focusable_noninteractive()));
            if form.focus_to == Some(Focus::Message(message.cursor)) {
                said.scroll_to_me(Some(Align::Min));
            } else if said.gained_focus() {
                said.scroll_to_me(None);
            }
            focus_if(&mut form.focus_to, Focus::Message(message.cursor), &said);
        }
    });
    ui.horizontal(|ui| {
        let back = ui.button("Back to the rooms");
        focus_if(&mut form.focus_to, Focus::Back, &back);
        if back.clicked() {
            did = Some(Did::Back);
        }
        if ui.button("Done").clicked() {
            did = Some(Did::Close);
        }
    });
    did
}
