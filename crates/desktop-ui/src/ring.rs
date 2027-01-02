//! A call that rings (task T476, REQUIREMENTS 2.5): the bar that says who calls and where, with Join and Not now, for as
//! long as the call rings.
//!
//! Called by `lib.rs` (the bar, `Update::Ring`), `go_to.rs` and `sound.rs`. The app plays the tone while
//! `Window::ringing` says so. `notifications.rs` shows the system's notification.
//!
//! The rule: a call that someone else starts after this app has signed in rings for `RING_FOR`, unless the person set the
//! room to notify them of nothing or it is quiet on this computer. It stops when the person joins it here or on
//! another device, says Not now, or the call ends. Somebody in the call can ring the person into it (T650), also later and also
//! in a room that is muted. While they are in a call the bar shows and there is no tone.

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_ui_model::Command;
use egui::{Button, RichText, Ui, vec2};

use crate::{Action, PHONE_MAX_WIDTH, Screen, TOUCH_TARGET, Window, live_label};

/// How long a call rings, in seconds.
const RING_FOR: f64 = 30.0;

pub(crate) struct Ring {
    room: String,
    call: u64,
    /// Who rings this person into it, if somebody does.
    by: Option<String>,
    /// When it stops, by egui's clock. None until the first frame.
    until: Option<f64>,
}

impl Window {
    /// The call `call` in `room` starts to ring. `Update::Calls` has told of the call before.
    pub(crate) fn call_rings(&mut self, room: String, call: u64, by: Option<String>) {
        let ring = Ring { room, call, by, until: None };
        let told = self.rooms.rows().iter().any(|row| row.name == ring.room) && (ring.by.is_some() || !self.rooms.settings(&ring.room).muted);
        if !told
            || self.held_back().is_some()
            || self.rung(&ring).is_none_or(|open| ring.by.is_none() && open.started_by.eq_ignore_ascii_case(&self.email))
        {
            return;
        }
        self.tell_call(&ring.room, &self.says(&ring));
        // The bar says it, for as long as it is so.
        self.notice = None;
        self.rings.retain(|other| other.call != call);
        self.rings.push(ring);
    }

    /// The call of `ring`, while the person is not in it on any device.
    fn rung(&self, ring: &Ring) -> Option<&OpenCall> {
        let here = self.in_call.as_ref().is_some_and(|(_, call)| *call == ring.call);
        let joined = |open: &OpenCall| open.participants.iter().any(|who| who.eq_ignore_ascii_case(&self.email));
        self.open_calls.get(&ring.room).filter(|open| open.call == ring.call && !here && !joined(open))
    }

    /// The call that rings, the newest when there are several.
    fn newest_ring(&self) -> Option<&Ring> {
        self.rings.iter().rev().find(|ring| self.rung(ring).is_some())
    }

    /// The call the app plays the tone for.
    pub fn ringing(&self) -> Option<u64> {
        let wanted = self.screen() == Screen::Chat && self.in_call.is_none() && self.tone_on() == Some(true) && self.sounds_muted() == Some(false);
        self.newest_ring().filter(|_| wanted).map(|ring| ring.call)
    }

    pub(crate) fn rings(&self) -> bool {
        self.newest_ring().is_some()
    }

    fn says(&self, ring: &Ring) -> String {
        let Some(open) = self.open_calls.get(&ring.room) else { return String::new() };
        let what = if open.video { "Video call" } else { "Call" };
        let room = self.rooms.label(&ring.room);
        let by = ring.by.as_ref().unwrap_or(&open.started_by);
        // A direct message is named after the person who calls.
        if room.eq_ignore_ascii_case(by) { format!("{what} from {room}") } else { format!("{what} from {by} in {room}") }
    }

    /// Open the room of the call that rings and join it. `hold`: the call this app is in goes on hold, and is not left.
    pub(crate) fn answer(&mut self, hold: bool) {
        let Some((room, call)) = self.newest_ring().map(|ring| (ring.room.clone(), ring.call)) else { return };
        self.rings.retain(|ring| ring.call != call);
        if self.open_notified(&room) {
            self.actions.push(Action::Room(if hold { Command::CallHold { then: Some((room, call)) } } else { Command::CallJoin { room, call } }));
        }
    }

    /// The calls that have rung for `RING_FOR`, or need no answer any more, stop.
    pub(crate) fn rings_end(&mut self, context: &egui::Context, now: f64) {
        let mut rings = std::mem::take(&mut self.rings);
        rings.retain_mut(|ring| {
            let left = *ring.until.get_or_insert(now + RING_FOR) - now;
            context.request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.0)));
            left > 0.0 && self.rung(ring).is_some()
        });
        self.rings = rings;
    }

    pub(crate) fn ring_ui(&mut self, ui: &mut Ui) {
        let now = ui.input(|input| input.time);
        self.rings_end(ui.ctx(), now);
        let Some(ring) = self.newest_ring() else { return };
        let (text, call) = (self.says(ring), ring.call);
        let height = if ui.available_width() < PHONE_MAX_WIDTH { TOUCH_TARGET } else { 0.0 };
        let (mut join, mut hold, mut not_now) = (false, false, false);
        let holds = self.can_hold();
        // A scope of its own id: what shows above the bar comes and goes, and must not take the focus off its buttons.
        let scope = egui::UiBuilder::new().scope_id(egui::Id::unique("crewcraft-ring-buttons"));
        egui::Panel::top("crewcraft-ring").show(ui, |ui| {
            ui.scope_builder(scope, |ui| {
                ui.horizontal_wrapped(|ui| {
                    live_label(ui, "crewcraft-ring-text", RichText::new(text).strong());
                    join = ui.add(Button::new("Join").min_size(vec2(0.0, height))).clicked();
                    hold = holds && ui.add(Button::new("Hold and join").min_size(vec2(0.0, height))).clicked();
                    not_now = ui.add(Button::new("Not now").min_size(vec2(0.0, height))).clicked();
                });
            });
        });
        if join || hold {
            self.answer(hold);
        }
        if not_now {
            self.rings.retain(|ring| ring.call != call);
            self.focus_after_bar();
        }
    }

    /// The button of a bar at the top is gone: the keyboard goes on in the message box, or in the room list where there is
    /// none.
    pub(crate) fn focus_after_bar(&mut self) {
        let writes = self.rooms.selected().is_none_or(|room| self.has_message_box(room));
        if self.conversation_drawn && writes && !self.go_to.narrow {
            self.focus_to = Some(crate::Return::Composer);
        } else if !self.go_to.narrow {
            self.focus_room = self.rooms.selected().map(str::to_owned);
        }
    }
}
