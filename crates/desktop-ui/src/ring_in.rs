//! "Add somebody" in a call (task T650, REQUIREMENTS 2.5): a dialog that finds a person and rings them into the call, and the
//! question whether the call goes on in a new room when they are not in its room. It can also hand the call over: the person
//! leaves it once the other one is in it.
//!
//! Called by `call_acts.rs` (the button), `go_to.rs` and `lib.rs` (the dialog, what came of it). The person who is rung sees
//! the bar of `ring.rs`. People are found as the New room form finds them (`new_room::PeopleSearch`).

use crewcraft_ui_model::{Command, RingOutcome};
use egui::{Align2, Button, Id, Key, RichText, ScrollArea, Ui, vec2};

use crate::new_room::{PeopleSearch, part};
use crate::{Action, MAX_SEARCH_BYTES, Window, focus_if, list_height, live_label, one_line, scrolled, touch_sized};

#[derive(Default)]
pub(crate) struct RingIn {
    pub(crate) open: bool,
    pub(crate) people: PeopleSearch,
    /// Leave once they are in the call.
    leave: bool,
    /// Somebody was picked and the answer has not come.
    waits: bool,
    /// They are not in the room: whether the call goes on in a new one is asked.
    asks: Option<String>,
    says: String,
    focus: Option<Focus>,
    /// The dialog is closed: its button takes the focus.
    focus_button: bool,
}

#[derive(PartialEq)]
enum Focus {
    Find,
    GoOn,
}

impl RingIn {
    pub(crate) fn clear(&mut self) {
        *self = Self { people: std::mem::take(&mut self.people).cleared(), ..Self::default() };
    }
}

impl Window {
    /// Somebody can be rung into the call this app is in. Into one with guests nobody is.
    pub(crate) fn can_ring_in(&self) -> bool {
        let guests = self.in_call.as_ref().and_then(|(room, _)| self.call_guests.get(room));
        self.held.offered && self.in_call.is_some() && guests.is_none_or(|guests| guests.is_empty())
    }

    pub(crate) fn ring_in_button(&mut self, ui: &mut Ui, height: f32) {
        if !self.can_ring_in() {
            return;
        }
        let button = ui.add(Button::new("Add somebody").min_size(vec2(0.0, height)));
        if std::mem::take(&mut self.ring_in.focus_button) {
            button.request_focus();
        }
        if button.clicked() {
            self.open_ring_in();
        }
    }

    pub(crate) fn open_ring_in(&mut self) {
        self.ring_in.clear();
        self.ring_in.people.ask_again();
        (self.ring_in.open, self.ring_in.focus) = (true, Some(Focus::Find));
        // The dialog is in the first window.
        self.call_window.raise = self.call_popped_out() == Some(true);
    }

    fn close_ring_in(&mut self) {
        self.ring_in.clear();
        self.ring_in.focus_button = true;
    }

    /// What came of ringing `person`.
    pub(crate) fn ring_told(&mut self, person: String, outcome: RingOutcome) {
        self.ring_in.waits = false;
        match outcome {
            RingOutcome::Rings => {
                self.announce_of_call(format!("Ringing {person}."));
                self.close_ring_in();
            }
            RingOutcome::NotInRoom => (self.ring_in.asks, self.ring_in.focus) = (Some(person), Some(Focus::GoOn)),
            RingOutcome::GoesOnIn(room) => {
                self.close_ring_in();
                self.open_notified(&room);
                self.notice = Some(format!("The call goes on in {}. The others are rung, and can join it.", self.rooms.label(&room)));
            }
            RingOutcome::NoAnswer => {
                self.announce_of_call(format!("{person} did not answer."));
                self.notice = Some(format!("{person} did not answer."));
            }
            RingOutcome::Not(why) if self.ring_in.open => (self.ring_in.says, self.ring_in.asks, self.ring_in.focus) = (why, None, Some(Focus::Find)),
            RingOutcome::Not(why) => self.notice = Some(why),
        }
    }

    pub(crate) fn ring_in_ui(&mut self, ui: &mut Ui) {
        if !self.ring_in.open {
            return;
        }
        if !self.can_ring_in() {
            return self.ring_in.clear();
        }
        let present = self.in_call.as_ref().and_then(|(room, _)| self.open_calls.get(room)).map(|open| open.participants.clone()).unwrap_or_default();
        let form = &mut self.ring_in;
        if let Some(command) = form.people.ask() {
            self.actions.push(Action::Room(command));
        }
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-ring-in");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let (mut ring, mut back) = (None, false);
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            touch_sized(ui);
            scrolled(ui, |ui| {
                ui.heading("Add somebody to the call");
                if let Some(person) = &form.asks {
                    let text = format!(
                        "{person} is not in the room of this call. The call can go on in a new room, with {person} and everybody who is in it now. They are rung there, and nobody in the new room sees what was written in this one."
                    );
                    live_label(ui, "crewcraft-ring-in-asks", RichText::new(text));
                    ui.horizontal_wrapped(|ui| {
                        let go_on = ui.add_enabled(!form.waits, Button::new("Go on in a new room"));
                        focus_if(&mut form.focus, Focus::GoOn, &go_on);
                        if go_on.clicked() {
                            ring = Some((person.clone(), true));
                        }
                        back = ui.button("Back").clicked();
                    });
                    return;
                }
                let label = ui.label("Find people by email address");
                let find = ui.add(one_line(&mut form.people.text).char_limit(MAX_SEARCH_BYTES).desired_width(f32::INFINITY)).labelled_by(label.id);
                focus_if(&mut form.focus, Focus::Find, &find);
                // Enter stays here: nobody is rung by a search, only by their own button.
                if find.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
                    find.request_focus();
                }
                ui.checkbox(&mut form.leave, "Leave the call once they and somebody else are in it");
                live_label(ui, "crewcraft-ring-in-found", RichText::new(form.people.describe()));
                ScrollArea::vertical().id_salt("ring-in").max_height(list_height(ui, 220.0)).auto_shrink([false, true]).show(ui, |ui| {
                    for person in form.people.found().into_iter().filter(|person| !present.contains(person)) {
                        part(ui, ("ring-in", &person), |ui| {
                            if ui.add_enabled(!form.waits, Button::new(format!("Ring {person}")).truncate()).clicked() {
                                ring = Some((person.clone(), false));
                            }
                        });
                    }
                });
                live_label(ui, "crewcraft-ring-in-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
                back = ui.button("Close").clicked();
            });
        });
        if let Some((person, new_room)) = ring {
            (form.waits, form.says) = (true, String::new());
            let leave = form.leave;
            self.actions.push(Action::Room(Command::CallRing { person, new_room, leave }));
        } else if back || dialog.should_close() {
            if form.asks.take().is_some() {
                form.focus = Some(Focus::Find);
            } else {
                self.close_ring_in();
            }
        }
    }
}
