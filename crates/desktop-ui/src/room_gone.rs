//! A room the person is no longer in (T319a, REQUIREMENTS 2.2 "Group rooms"): they left it or were taken out of it.
//!
//! Owns: taking the room out of the window and saying so. Called by `lib.rs` with the worker's `RoomGone`, `RoomsShown`
//! and `Unsent`. The worker has already stopped following the room and has cleared its guest lobby, its call and the
//! calendar; this only drops what the window itself kept for it. What the person had typed there stays that room's
//! draft, and is there again if they are put back in the room.
//!
//! Keyboard focus is never moved here. Someone else can take the person out while they type in another room, and a
//! status line (a live region) tells them; a focus jump would interrupt what they are doing. When the conversation
//! that was showing goes away, focus is on nothing until Tab, as it is when the chat first appears.

use crate::Window;

impl Window {
    /// The person is no longer in `room`: unlist it, forget what was kept for it, and announce it.
    pub(crate) fn room_gone(&mut self, room: &str) {
        let label = self.label(room);
        let was_open = self.rooms.selected() == Some(room);
        self.rooms.remove(room);
        self.feeds.remove(room);
        self.stale.remove(room);
        self.room_settings.remove(room);
        self.pending_files.remove(room);
        self.message_files.remove(room);
        self.threads.remove(room);
        self.reactions.remove(room);
        self.pins.remove(room);
        self.gaps.remove(room);
        self.unloaded.remove(room);
        self.loading.remove(room);
        self.open_calls.remove(room);
        self.call_lines.remove(room);
        self.archived.remove(room);
        self.sent_times.remove(room);
        self.continued.remove(room);
        self.new_room.just_added(room);
        let of_room = |kept: &Option<(String, u64)>| kept.as_ref().is_some_and(|(kept, _)| kept == room);
        if of_room(&self.open_thread) {
            self.open_thread = None;
            self.thread_opener = None;
            self.thread_draft.clear();
        }
        if of_room(&self.editing) {
            self.editing = None;
        }
        if of_room(&self.focus) {
            self.focus = None;
        }
        if self.opening.as_ref().is_some_and(|(opening, ..)| opening == room) {
            self.opening = None;
        }
        if self.reading.as_ref().is_some_and(|(reading, _)| reading == room) {
            self.reading = None;
        }
        if self.keep_place.as_ref().is_some_and(|(kept, _)| kept == room) {
            self.keep_place = None;
        }
        if self.focus_room.as_deref() == Some(room) {
            self.focus_room = None;
        }
        if was_open {
            self.selected_message = None;
            self.confirm_delete = false;
            self.attach_path = None;
            self.after_load = None;
        }
        self.announce(format!("You are no longer in {label}."));
    }

    /// Rooms the person was in all along that the app shows from now on: list them, and say nothing, because nobody
    /// added them to anything.
    pub(crate) fn rooms_shown(&mut self, rooms: &[String]) {
        for room in rooms {
            self.list_room(room);
        }
    }

    /// A message was not sent because the person is no longer in `room`. What they typed is kept as that room's
    /// draft, where it is again if they are put back in the room.
    pub(crate) fn unsent(&mut self, room: &str, text: &str) {
        if self.composer.draft(room).is_empty() {
            self.composer.set(room, text);
        }
        self.notice = Some(format!("Your message to {} was not sent, because you are no longer in it.", self.label(room)));
    }
}
