//! Important and urgent messages (T441): choosing the mark of the message being written, and showing the marks of others.
//!
//! Owns: the Importance button by the composer, its choices, the line that says what was chosen, and the words over a marked
//! message. Called by `lib.rs`. Telling people again about an urgent message is `notifications.rs`'s.
//!
//! A mark is chosen for one message: the next one is an ordinary message again. A thread's reply box has no marks.

use std::collections::{BTreeMap, HashMap};

use crewcraft_client_core::room_view::Importance;
use crewcraft_client_core::rules::Doing;
use crewcraft_ui_model::Command;
use egui::{RichText, Ui};

use crate::{Return, Window, focus_if, live_label};

/// What each room's next message is marked with, and the messages that are marked.
#[derive(Default)]
pub(crate) struct Marks {
    /// Whether the server takes marks.
    pub(crate) offered: bool,
    /// By room, what the message being written there is.
    chosen: HashMap<String, Importance>,
    /// The room whose choices are open, and whether focus goes to the first of them.
    open: Option<String>,
    focus_first: bool,
    /// By room and cursor.
    pub(crate) messages: HashMap<String, BTreeMap<u64, Importance>>,
}

impl Marks {
    /// The button that opens the choices, in the row of what can go with a message.
    pub(crate) fn button_ui(&mut self, ui: &mut Ui, room: &str, focus_to: &mut Option<Return>) {
        if !self.offered || self.open.as_deref() == Some(room) || self.chosen.contains_key(room) {
            return;
        }
        let button = ui.button("Importance");
        focus_if(focus_to, Return::Importance, &button);
        if button.clicked() {
            self.open = Some(room.to_owned());
            self.focus_first = true;
        }
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
    }

    /// What the message being written in `room` is marked with.
    pub(crate) fn of(&self, room: &str) -> Option<Importance> {
        self.chosen.get(room).copied()
    }

    /// The person may not mark a message as urgent any more (T656): what was to be urgent is important.
    pub(crate) fn nothing_urgent(&mut self) {
        self.chosen.values_mut().for_each(|importance| *importance = Importance::Important);
    }

    pub(crate) fn forget(&mut self, room: &str) {
        self.chosen.remove(room);
        self.messages.remove(room);
        self.open.take_if(|open| open == room);
    }
}

/// What stands over a marked message. The words have the text's own colour: a theme does not promise that its danger colour
/// can be read on a bubble, so that is only the line around `Urgent`.
pub(crate) fn mark_ui(ui: &mut Ui, importance: Importance) {
    match importance {
        Importance::Important => ui.strong("Important"),
        Importance::Urgent => {
            let line = egui::Stroke::new(1.0, ui.visuals().error_fg_color);
            egui::Frame::new().stroke(line).corner_radius(4).inner_margin(egui::Margin::symmetric(6, 1)).show(ui, |ui| ui.strong("Urgent")).inner
        }
    };
}

impl Window {
    /// What the message being written in `room` is marked with.
    pub fn importance(&self, room: &str) -> Option<Importance> {
        self.marks.of(room)
    }

    /// The message being written in `room` is on its way, with its mark: the next one has none.
    pub(crate) fn forget_mark(&mut self, room: &str) {
        self.marks.open.take_if(|open| open == room);
        self.marks.chosen.remove(room);
    }

    /// Above the composer: the open choices, or what was chosen and the way back.
    pub(crate) fn importance_ui(&mut self, ui: &mut Ui, room: &str) {
        if self.marks.open.as_deref() == Some(room) {
            let mut chosen = None;
            let urgent = self.may(Doing::UrgentMessages);
            ui.horizontal_wrapped(|ui| {
                let important = ui.button("Important");
                if std::mem::take(&mut self.marks.focus_first) {
                    important.request_focus();
                }
                if important.clicked() {
                    chosen = Some(Importance::Important);
                }
                if urgent && ui.button("Urgent").clicked() {
                    chosen = Some(Importance::Urgent);
                }
                if ui.button("Cancel importance").clicked() {
                    self.close_importance();
                }
            });
            let says = "Urgent: people whose CrewCraft is running are told again every 2 minutes until they read it, for 20 minutes at most.";
            ui.weak(if urgent { says } else { "Your organization does not let you send urgent messages." });
            if let Some(importance) = chosen {
                self.marks.open = None;
                self.marks.chosen.insert(room.to_owned(), importance);
                self.focus_to = Some(Return::Composer);
            }
        } else if let Some(importance) = self.importance(room) {
            ui.horizontal_wrapped(|ui| {
                let chosen = if importance == Importance::Urgent { "This message is urgent" } else { "This message is important" };
                live_label(ui, "crewcraft-importance", RichText::new(chosen).strong());
                if ui.button("Make it normal").clicked() {
                    self.marks.chosen.remove(room);
                    self.focus_to = Some(Return::Composer);
                    self.announce("The mark was taken off.".to_owned());
                }
            });
        }
    }

    /// Whether the choices are open in `room`.
    pub(crate) fn choosing_importance(&self, room: &str) -> bool {
        self.marks.open.as_deref() == Some(room)
    }

    /// Close the choices with nothing chosen, with focus back on the button.
    pub(crate) fn close_importance(&mut self) {
        self.marks.open = None;
        self.focus_to = Some(Return::Importance);
    }

    /// `post`, with the mark chosen for it. The room's next message has none.
    pub(crate) fn marked(&mut self, room: &str, post: Command) -> Command {
        self.marks.open.take_if(|open| open == room);
        self.unanswered.settled(room);
        match self.marks.chosen.remove(room) {
            Some(importance) => Command::Marked { importance, post: Box::new(post) },
            None => post,
        }
    }

    /// A marked message was not sent and its text is back in the composer: so is its mark, unless another was chosen.
    pub(crate) fn mark_back(&mut self, room: String, importance: Importance) {
        if self.rooms.rows().iter().any(|row| row.name == room) {
            self.marks.chosen.entry(room).or_insert(importance);
        }
    }
}
