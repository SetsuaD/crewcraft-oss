//! A room's name and topic, in the window (T319c, REQUIREMENTS 2.2 "Group rooms").
//!
//! Owns: each room's name and topic as the worker last said them (`RoomDetails`), the topic line under a room's
//! heading, and the two fields with which an admin or an owner of a room changes them. Called by `lib.rs` (the worker's
//! updates, the topic line) and by `members.rs`, whose pane shows the fields: it is where the window knows the
//! person's role and whether the room's details can change at all. The room list shows the names
//! (`RoomList::set_names`). Nothing is changed here: a field hands `Command::DescribeRoom` to the worker, and the
//! window shows a new name or topic only once the server's list has it. What it says of a change it sent is the text
//! it sent, which is what the server stored, so the words are right even when the list could not be read after.
//!
//! Keyboard focus: a change sent from its button moves focus to that button's field, because the button is disabled
//! until the server answers and would drop it. Enter in a field sends and stays there.

use std::collections::BTreeMap;

use crewcraft_proto::room_details::Detail;
use crewcraft_ui_model::Command;
use egui::{Button, Key, Label, RichText, TextEdit, Ui};

use crate::{Window, live_label};

/// The most characters the server takes for a name, and for a topic.
const MAX_NAME_CHARS: usize = 64;
const MAX_TOPIC_CHARS: usize = 200;

/// What rooms are called and their topics, and the fields that change them.
#[derive(Default)]
pub(crate) struct RoomDetails {
    /// The server names rooms and takes a new name or topic for one.
    pub(crate) offered: bool,
    /// By room, its name and its topic (empty: none), as the server last listed them.
    listed: BTreeMap<String, (String, String)>,
    /// The room the fields are filled for.
    of: Option<String>,
    name: String,
    topic: String,
    /// The change that was sent and is not answered yet: its room, which of the two, and the text.
    sending: Option<(String, Detail, String)>,
    /// What the last change came to, and whether that is a refusal.
    said: Option<(String, bool)>,
    /// The field that takes keyboard focus when it is next drawn.
    focus_to: Option<Detail>,
}

/// The text as the server stores it: every run of whitespace one space, none at either end.
fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One field with its button. Returns whether the person sent what the field holds.
fn field(ui: &mut Ui, what: Detail, text: &mut String, has: &str, waiting: bool, focus_to: &mut Option<Detail>) -> bool {
    let (title, most, button) = match what {
        Detail::Name => ("Room name", MAX_NAME_CHARS, "Rename"),
        Detail::Topic if text.trim().is_empty() && !has.is_empty() => ("Topic", MAX_TOPIC_CHARS, "Remove topic"),
        Detail::Topic => ("Topic", MAX_TOPIC_CHARS, "Set topic"),
    };
    let cleaned = clean(text);
    // Nothing to send when the room has it already, and a room is never without a name.
    let ready = !waiting && cleaned != has && (what == Detail::Topic || !cleaned.is_empty());
    let label = ui.label(title);
    let edit = ui.add(TextEdit::singleline(text).char_limit(most).desired_width(f32::INFINITY)).labelled_by(label.id);
    if focus_to.take_if(|to| *to == what).is_some() {
        edit.request_focus();
    }
    let entered = edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    if entered {
        edit.request_focus();
    }
    let pressed = ui.add_enabled(ready, Button::new(button)).clicked();
    if pressed {
        *focus_to = Some(what);
    }
    ready && (entered || pressed)
}

impl RoomDetails {
    /// The room's name or topic as the server last listed it; empty for a topic it does not have, or a room not listed.
    fn has(&self, room: &str, what: Detail) -> &str {
        self.listed.get(room).map_or("", |(name, topic)| match what {
            Detail::Name => name,
            Detail::Topic => topic,
        })
    }

    /// The name people gave each room, by room, for the room list.
    pub(crate) fn names(&self) -> BTreeMap<String, String> {
        self.listed.iter().map(|(room, (name, _))| (room.clone(), name.clone())).collect()
    }

    /// The two fields, for `room`, whose name and topic the person may change. What they send goes into `commands`.
    pub(crate) fn fields_ui(&mut self, ui: &mut Ui, room: &str, commands: &mut Vec<Command>) {
        if self.of.as_deref() != Some(room) {
            self.of = Some(room.to_owned());
            self.name = self.has(room, Detail::Name).to_owned();
            self.topic = self.has(room, Detail::Topic).to_owned();
            self.said = None;
        }
        let waiting = self.sending.is_some();
        let (name, topic) = (self.has(room, Detail::Name).to_owned(), self.has(room, Detail::Topic).to_owned());
        ui.add_space(8.0);
        let mut send = None;
        if field(ui, Detail::Name, &mut self.name, &name, waiting, &mut self.focus_to) {
            send = Some((Detail::Name, clean(&self.name)));
        }
        if field(ui, Detail::Topic, &mut self.topic, &topic, waiting, &mut self.focus_to) {
            send = Some((Detail::Topic, clean(&self.topic)));
        }
        if let Some((what, text)) = send {
            self.sending = Some((room.to_owned(), what, text.clone()));
            self.said = None;
            commands.push(Command::DescribeRoom { room: room.to_owned(), what, text });
        }
        let warn = ui.visuals().warn_fg_color;
        match (&self.sending, &self.said) {
            (Some((_, Detail::Name, _)), _) => live_label(ui, "crewcraft-room-details-said", RichText::new("Renaming the room...")),
            (Some((_, Detail::Topic, _)), _) => live_label(ui, "crewcraft-room-details-said", RichText::new("Changing the topic...")),
            (None, Some((said, true))) => live_label(ui, "crewcraft-room-details-said", RichText::new(said).color(warn)),
            (None, Some((said, false))) => live_label(ui, "crewcraft-room-details-said", RichText::new(said)),
            (None, None) => {}
        }
    }
}

impl Window {
    /// What the server lists as each room's name and topic, and whether it takes new ones.
    pub(crate) fn room_details(&mut self, offered: bool, details: BTreeMap<String, (String, String)>) {
        let form = &mut self.details;
        form.offered = offered;
        // A field the person has not typed in follows the room; one they are typing in stays theirs.
        if let Some(room) = form.of.clone() {
            let (name, topic) = details.get(&room).cloned().unwrap_or_default();
            if form.name == form.has(&room, Detail::Name) {
                form.name = name;
            }
            if form.topic == form.has(&room, Detail::Topic) {
                form.topic = topic;
            }
        }
        form.listed = details;
        self.rooms.set_names(form.names());
    }

    /// The room's topic, when it has one: one line under its heading. What does not fit shows on hover, and a screen
    /// reader reads all of it.
    pub(crate) fn topic_line(&self, ui: &mut Ui, room: &str) {
        let topic = self.details.has(room, Detail::Topic);
        if !topic.is_empty() {
            ui.add(Label::new(format!("Topic: {topic}")).truncate());
        }
    }

    /// Whether the fields that sent a change to `room` are what the person is looking at.
    fn details_show(&self, room: &str) -> bool {
        self.members.drawn && self.members.shows(room) && self.details.of.as_deref() == Some(room)
    }

    /// The server made the change the person asked for. The list that came before this has it, unless the connection
    /// dropped in between.
    pub(crate) fn room_described(&mut self, room: &str, what: Detail) {
        let show = self.details_show(room);
        let form = &mut self.details;
        let Some((_, _, has)) = form.sending.take_if(|(of, sent, _)| of == room && *sent == what) else {
            return;
        };
        let said = match what {
            Detail::Name => format!("The room is now called {has}."),
            Detail::Topic if has.is_empty() => "The topic was removed.".to_owned(),
            Detail::Topic => format!("The topic is now: {has}"),
        };
        if form.of.as_deref() == Some(room) {
            // The field shows what the server stored, which may be tidier than what was typed. What the person typed
            // after they sent it stays theirs.
            let field = match what {
                Detail::Name => &mut form.name,
                Detail::Topic => &mut form.topic,
            };
            if clean(field) == has {
                *field = has;
            }
            form.said = Some((said.clone(), false));
        }
        if !show {
            self.announce(said);
        }
    }

    /// The change was not made, or the app cannot tell: `reason` says which and why.
    pub(crate) fn room_not_described(&mut self, room: &str, what: Detail, reason: String) {
        let show = self.details_show(room);
        let form = &mut self.details;
        let ours = form.sending.take_if(|(of, sent, _)| of == room && *sent == what).is_some();
        if ours && form.of.as_deref() == Some(room) {
            form.said = Some((reason.clone(), true));
        }
        if !(ours && show) {
            self.notice = Some(reason);
        }
    }
}
