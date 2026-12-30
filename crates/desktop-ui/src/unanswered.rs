//! A call in a direct message that nobody answered (task T568, REQUIREMENTS 2.5): the row beside the message box that offers
//! to leave a voice message instead.
//!
//! Called by `lib.rs`: `calling` when this app enters a call or leaves it, `call_told` for what the room's open call is now,
//! `unanswered_ui` above the message box. `voice.rs` records.
//!
//! The rule: the person began the call themselves, in a direct message, and it ended without the other person ever being in
//! it. The offer goes when they begin to record or send something there, say Not now, or call again.

use egui::Ui;

use crate::Window;
use crate::new_room::part;

/// The call this app is in, or was in until it ends.
struct Calling {
    room: String,
    call: u64,
    /// The person began it.
    own: bool,
    answered: bool,
}

#[derive(Default)]
pub(crate) struct Unanswered {
    calling: Option<Calling>,
    /// The room of the call that nobody answered.
    offer: Option<String>,
}

impl Unanswered {
    /// The person did something else about it.
    pub(crate) fn settled(&mut self, room: &str) {
        self.offer.take_if(|offered| offered == room);
    }
}

impl Window {
    /// The person a direct message is with.
    fn direct_with(&self, room: &str) -> Option<&String> {
        self.room_labels.get(room).filter(|label| label.contains('@'))
    }

    /// This app is in another call than before, or in none.
    pub(crate) fn calling(&mut self) {
        if let Some((room, call)) = self.in_call.clone() {
            self.unanswered = Unanswered { calling: Some(Calling { room, call, own: false, answered: false }), offer: None };
        }
        self.call_told();
    }

    /// What is known of the open calls changed. This can come before the app is in its call or after.
    pub(crate) fn call_told(&mut self) {
        let Some(calling) = &mut self.unanswered.calling else { return };
        if let Some(open) = self.open_calls.get(&calling.room).filter(|open| open.call == calling.call) {
            calling.own = open.started_by.eq_ignore_ascii_case(&self.email);
            calling.answered |= open.participants.iter().any(|who| !who.eq_ignore_ascii_case(&self.email));
            return;
        }
        if self.in_call.as_ref().is_some_and(|(_, call)| *call == calling.call) {
            return;
        }
        let Some(Calling { room, own: true, answered: false, .. }) = self.unanswered.calling.take() else { return };
        let Some(person) = self.direct_with(&room).cloned() else { return };
        if self.voice.can_record() && self.has_message_box(&room) {
            self.announce_of_call(format!("{person} did not answer. You can leave a voice message."));
            self.unanswered.offer = Some(room);
        }
    }

    pub(crate) fn unanswered_ui(&mut self, ui: &mut Ui, room: &str) {
        if self.unanswered.offer.as_deref() != Some(room) || self.recording() {
            return;
        }
        let Some(person) = self.direct_with(room).cloned() else { return };
        let row = |ui: &mut Ui| {
            ui.label(format!("{person} did not answer."));
            let leave = ui.button("Leave a voice message").clicked();
            let not_now = ui.button("Not now");
            // A call that rings has a button with the same words.
            ui.ctx().accesskit_node_builder(not_now.id, |node| node.set_label("Not now, no voice message"));
            (leave, not_now.clicked())
        };
        // Rows above it come and go, and must not take the focus off its buttons.
        let (leave, not_now) = part(ui, ("unanswered", "row"), |ui| ui.horizontal_wrapped(row).inner);
        if leave {
            self.record(room);
        } else if not_now {
            self.unanswered.settled(room);
            self.focus_beside();
        }
    }
}
