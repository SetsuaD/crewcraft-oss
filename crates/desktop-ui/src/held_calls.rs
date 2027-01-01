//! Calls on hold (task T649, REQUIREMENTS 2.5): the button that puts the call this app is in on hold, and a bar for each one
//! that is, with who waits in it, Resume and Leave.
//!
//! Called by `lib.rs` (the bars, the app's updates), by `call_bar.rs`, `call_window.rs` and `ring.rs` for the buttons, and by
//! `go_to.rs`. Nothing of it shows with a server that does not know calls on hold.

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_ui_model::Command;
use egui::{Button, Label, Ui, vec2};

use crate::call_window::end_row_for;
use crate::new_room::part;
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window};

#[derive(Default)]
pub(crate) struct Held {
    pub(crate) offered: bool,
    /// The calls on hold, `(room, call)`, the longest held first.
    calls: Vec<(String, u64)>,
    /// The call just put on hold with the keyboard: focus goes to its Resume button.
    focus: Option<u64>,
    /// The call just resumed: focus goes to the button that holds it.
    focus_hold: bool,
}

impl Held {
    pub(crate) fn has(&self, call: u64) -> bool {
        self.calls.iter().any(|(_, held)| *held == call)
    }

    pub(crate) fn clear(&mut self) {
        *self = Self { offered: self.offered, ..Self::default() };
    }
}

impl Window {
    /// The calls on hold, `(room, call)`.
    pub fn held_calls(&self) -> &[(String, u64)] {
        &self.held.calls
    }

    /// The person is in this call with another device, and has it neither open nor on hold here (task T651). That device is
    /// told when they go on with it here.
    pub(crate) fn elsewhere(&self, open: &OpenCall) -> bool {
        let here = self.held.has(open.call) || self.in_call.as_ref().is_some_and(|(_, call)| *call == open.call);
        !here && open.participants.iter().any(|who| who.eq_ignore_ascii_case(&self.email))
    }

    /// What the button that joins a call the person is not in here reads, and what is said beside it.
    pub(crate) fn way_into(&self, open: &OpenCall) -> (&'static str, &'static str) {
        if self.held.has(open.call) {
            ("Resume call", "Call on hold")
        } else if self.elsewhere(open) {
            ("Move call here", "In call on another device")
        } else {
            ("Join call", "Call in progress")
        }
    }

    /// The person entered the open call of `room` here, or (`call` is `None`) left it here; `elsewhere` is another device
    /// perhaps still in it.
    pub(crate) fn in_call_told(&mut self, room: &str, call: Option<u64>, elsewhere: bool) {
        let Some(open) = self.open_calls.get_mut(room) else { return };
        let me = open.participants.iter().position(|who| who.eq_ignore_ascii_case(&self.email));
        match (call, me) {
            (Some(call), None) if call == open.call => open.participants.push(self.email.clone()),
            (None, Some(at)) if !elsewhere && !self.held.has(open.call) => drop(open.participants.remove(at)),
            _ => {}
        }
    }

    pub(crate) fn can_hold(&self) -> bool {
        self.held.offered && self.in_call.is_some()
    }

    pub(crate) fn calls_held(&mut self, calls: Vec<(String, u64)>, over: Option<String>) {
        if let Some((room, _)) = calls.iter().find(|(_, call)| !self.held.has(*call)) {
            self.announce(format!("The call in {} is on hold.", self.rooms.label(room)));
        }
        if let Some(room) = over {
            self.notice = Some(format!("The call on hold in {} is over for you.", self.rooms.label(&room)));
        }
        self.held.calls = calls;
    }

    /// Put the call on hold, and join `then` if there is one.
    pub(crate) fn hold(&mut self, then: Option<(String, u64)>) {
        if self.can_hold() {
            self.actions.push(Action::Room(Command::CallHold { then }));
        }
    }

    /// Take up the call that was put on hold last.
    pub(crate) fn resume_last(&mut self) {
        if let Some((room, call)) = self.held.calls.last().cloned() {
            self.actions.push(Action::Room(Command::CallJoin { room, call }));
        }
    }

    /// `apart` in the call's own window: in the frame in which that opens, both have the button.
    pub(crate) fn hold_button(&mut self, ui: &mut Ui, height: f32, apart: bool) {
        if !self.can_hold() {
            return;
        }
        end_row_for(ui, "Hold");
        let hold = part(ui, ("held-calls", if apart { "hold-apart" } else { "hold" }), |ui| ui.add(Button::new("Hold").min_size(vec2(0.0, height))));
        if std::mem::take(&mut self.held.focus_hold) {
            hold.request_focus();
        }
        if hold.clicked() {
            if hold.has_focus() {
                self.held.focus = self.in_call.as_ref().map(|(_, call)| *call);
            }
            self.hold(None);
        }
    }

    /// Who waits in the call on hold `call` of `room`.
    fn who_waits(&self, room: &str, call: u64) -> String {
        let guests = self.call_guests.get(room).into_iter().flat_map(|guests| guests.values());
        let open = self.open_calls.get(room).filter(|open| open.call == call);
        let others = open.into_iter().flat_map(|open| &open.participants).filter(|who| !who.eq_ignore_ascii_case(&self.email));
        let others: Vec<&String> = others.chain(guests).collect();
        match others.as_slice() {
            [] => "Nobody else is in it.".to_owned(),
            [one] => format!("{one} is in it."),
            [one, more @ ..] => format!("{one} and {} more are in it.", more.len()),
        }
    }

    /// A bar for each call on hold.
    pub(crate) fn held_ui(&mut self, ui: &mut Ui) {
        let narrow = ui.available_width() < PHONE_MAX_WIDTH;
        let height = if narrow { TOUCH_TARGET } else { 0.0 };
        let bars: Vec<_> = self.held.calls.iter().map(|(room, call)| (room.clone(), *call, self.who_waits(room, *call))).collect();
        for (room, call, waits) in bars {
            let label = self.rooms.label(&room).to_owned();
            let bar = format!("crewcraft-held-{call}");
            egui::Panel::top(egui::Id::unique(&bar)).show(ui, |ui| {
                let text = format!("On hold: {label}. {waits}");
                let (resume, leave) = part(ui, ("held-calls", &bar), |ui| {
                    let buttons = ui.horizontal_wrapped(|ui| {
                        let button = |ui: &mut Ui, text: &str| {
                            let button = ui.add(Button::new(text).min_size(vec2(0.0, height)));
                            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text} the call in {label}")));
                            button
                        };
                        let resume = button(ui, "Resume");
                        let leave = button(ui, "Leave");
                        if !narrow {
                            ui.add(Label::new(&text).truncate());
                        }
                        (resume, leave)
                    });
                    if narrow {
                        ui.label(&text);
                    }
                    buttons.inner
                });
                if self.held.focus.take_if(|held| *held == call).is_some() {
                    resume.request_focus();
                }
                if resume.clicked() {
                    self.held.focus_hold = resume.has_focus();
                    self.actions.push(Action::Room(Command::CallJoin { room: room.clone(), call }));
                }
                if leave.clicked() {
                    self.actions.push(Action::Room(Command::CallLeave { room: room.clone(), call }));
                    self.focus_after_bar();
                }
            });
        }
    }
}
