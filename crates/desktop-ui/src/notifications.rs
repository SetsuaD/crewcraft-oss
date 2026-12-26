//! New messages the person is not looking at (T348, REQUIREMENTS 2.7 "While a client is open").
//!
//! Owns: deciding which new message the system should show a notification for, and when one that is up has been
//! seen. Called by `lib.rs`: each `Update::Newest` (the app's worker sends a room's newest message when a newer one
//! arrives after sign-in, for every room, open or not), `Update::Unread`, `Update::ReadState`,
//! `Update::RoomSettings`, sign-out, and each frame (for whether the window has the keyboard). The app takes the
//! result with `Window::take_notifications` and hands it to the system; nothing is shown from here.
//! `Window::open_notified` is what choosing a notification does.
//!
//! The same news asks for attention in the taskbar or dock while the window does not have the keyboard (T349): once
//! for a message that gets a notification, more urgently for a call that starts ringing. It stops when the window
//! has the keyboard again.
//!
//! The rule: a message from someone else, in a room the person neither muted nor hid, unless that room's
//! conversation is what the window draws and the window has the keyboard. One notification a room: a newer one
//! replaces it. It goes when the person looks at the room, writes in it or reads it on another device, mutes or
//! hides it, or signs out.
//!
//! A notification carries what the window already shows the person: the room as the room list reads it, who wrote,
//! and the start of the message as plain text.

use std::collections::{BTreeSet, HashMap};

use crewcraft_client_core::room_view::RoomSettings;
use crewcraft_client_core::timeline::Line;
use egui::Ui;

use crate::text::html_to_text;
use crate::{PhonePane, Screen, Window};

/// The most characters of a message a notification carries.
const MAX_BODY_CHARS: usize = 120;

/// What the system should show, or stop showing. `Debug` never shows a room's label or a message's words.
#[derive(Clone, PartialEq, Eq)]
pub enum Notification {
    /// A new message in `room`. It takes the place of the notification that is up for the room, if one is.
    Show { room: String, title: String, body: String },
    /// The person has the room in front of them: its notification goes.
    Clear { room: String },
}

impl std::fmt::Debug for Notification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Show { room, body, .. } => f.debug_struct("Show").field("room", room).field("characters", &body.chars().count()).finish(),
            Self::Clear { room } => f.debug_struct("Clear").field("room", room).finish(),
        }
    }
}

/// How hard the window asks for attention in the taskbar or dock (T349). The later one is the more urgent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Attention {
    Message,
    Call,
}

/// What the window was told of each room, and what it asked the system to show.
#[derive(Default)]
pub(crate) struct Watch {
    /// By room, the cursor of the newest message the window was told of. The same message told again (the app
    /// reconnected) is not news twice.
    newest: HashMap<String, u64>,
    /// The rooms a notification is up for.
    up: BTreeSet<String>,
    /// What the app has not taken yet.
    queued: Vec<Notification>,
    /// Whether the window had the keyboard when it was last drawn.
    focused: bool,
    /// The attention news since the last frame calls for, the most urgent.
    wanted: Option<Attention>,
    /// Whether the taskbar or dock was asked for attention and has not been told to stop.
    asking: bool,
}

impl Watch {
    /// News that calls for attention when the window does not have the keyboard.
    fn want(&mut self, attention: Attention) {
        self.wanted = self.wanted.max(Some(attention));
    }

    /// The notification for `room` goes, if one is up.
    fn take_down(&mut self, room: &str) {
        if self.up.remove(room) {
            self.queued.push(Notification::Clear { room: room.to_owned() });
        }
    }

    /// The person signed out: nothing is known of any room, and every notification that is up goes.
    pub(crate) fn signed_out(&mut self) {
        let clear = std::mem::take(&mut self.up).into_iter().map(|room| Notification::Clear { room });
        self.queued.extend(clear);
        self.newest.clear();
    }
}

/// The start of `text` on one line: at most `MAX_BODY_CHARS` characters, with "..." when some were left out.
fn brief(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_BODY_CHARS {
        return line;
    }
    let cut: String = line.chars().take(MAX_BODY_CHARS).collect();
    format!("{}...", cut.trim_end())
}

impl Window {
    /// Whether `room` is in front of the person: its conversation is what the window drew last, and the window has
    /// the keyboard. A room that is selected behind the calendar, a search or the narrow layout's room list is not.
    fn in_front(&self, room: &str) -> bool {
        self.watch.focused && self.conversation_drawn && self.rooms.selected() == Some(room)
    }

    /// `line` is the newest message of `room` and arrived since the person signed in: ask for a notification when
    /// it is news they are not looking at.
    pub(crate) fn watch_newest(&mut self, room: &str, line: &Line) {
        // A room that is not in her list (one she hid, or a meeting's room she is only visiting) has no entry to open,
        // so it has no notification either.
        if !self.rooms.rows().iter().any(|row| row.name == room) {
            return;
        }
        if self.watch.newest.get(room).is_some_and(|told| *told >= line.cursor) {
            return;
        }
        self.watch.newest.insert(room.to_owned(), line.cursor);
        if line.author.eq_ignore_ascii_case(&self.email) {
            // They wrote, here or on another device, so they have seen what came before it.
            return self.watch.take_down(room);
        }
        if self.rooms.settings(room).muted || self.in_front(room) {
            return;
        }
        let title = self.label(room);
        let text = brief(&html_to_text(&line.html));
        // A direct message is titled with the person who wrote, so the words stand alone.
        let body = match (text.is_empty(), title.eq_ignore_ascii_case(&line.author)) {
            (true, true) => "New message.".to_owned(),
            (true, false) => format!("{} sent a message.", line.author),
            (false, true) => text,
            (false, false) => format!("{}: {text}", line.author),
        };
        self.watch.up.insert(room.to_owned());
        self.watch.queued.push(Notification::Show { room: room.to_owned(), title, body });
        self.watch.want(Attention::Message);
    }

    /// A call someone else started is ringing: that asks for attention whatever the room's settings are.
    pub(crate) fn watch_ring(&mut self) {
        self.watch.want(Attention::Call);
    }

    /// `room` has `unread` messages left to read. None left in a room that is not the open one means it was read on
    /// another device. The open room always counts none; whether it is looked at is `watch_focus`'s to say.
    pub(crate) fn watch_read(&mut self, room: &str, unread: u64) {
        if unread == 0 && self.rooms.selected() != Some(room) {
            self.watch.take_down(room);
        }
    }

    /// The person's settings for `room` changed: a room they mute or hide has nothing to show them.
    pub(crate) fn watch_settings(&mut self, room: &str, settings: RoomSettings) {
        if settings.muted || settings.hidden {
            self.watch.take_down(room);
        }
    }

    /// Each frame: whether the window has the keyboard. While it has, the room whose conversation is drawn is in
    /// front of the person, and a notification that is up for it goes.
    pub(crate) fn watch_focus(&mut self, ui: &Ui) {
        self.watch.focused = ui.input(|input| input.focused);
        if let Some(room) = self.rooms.selected().filter(|room| self.in_front(room)).map(str::to_owned) {
            self.watch.take_down(&room);
        }
        // The taskbar or dock (T349). News that came while the window has the keyboard asks for nothing.
        let wanted = self.watch.wanted.take();
        if !cfg!(any(target_os = "windows", target_os = "macos", target_os = "linux")) {
            return;
        }
        let ask = if self.watch.focused {
            std::mem::take(&mut self.watch.asking).then_some(egui::UserAttentionType::Reset)
        } else {
            wanted.map(|attention| {
                self.watch.asking = true;
                match attention {
                    Attention::Message => egui::UserAttentionType::Informational,
                    Attention::Call => egui::UserAttentionType::Critical,
                }
            })
        };
        if let Some(ask) = ask {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(ask));
        }
    }

    /// The system shows no notifications, and why: said once in the status line, so the person does not wait for
    /// one. The room list and the status line go on saying what is new.
    pub fn no_notifications(&mut self, reason: &str) {
        self.announce(format!("System notifications are off: {reason}"));
    }

    /// What the system should show or stop showing, since the last call, oldest first.
    pub fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.watch.queued)
    }

    /// The person chose the notification for `room`: open the room, as choosing it in the room list does, and say
    /// so. `false`, and nothing changes, when they are signed out or no longer have the room: a notification opens
    /// nothing the room list would not.
    pub fn open_notified(&mut self, room: &str) -> bool {
        let listed = self.rooms.rows().iter().any(|row| row.name == room);
        if self.screen() != Screen::Chat || !listed {
            return false;
        }
        self.room_filter.clear();
        self.results = None;
        self.open_room(room, true);
        self.phone_pane = PhonePane::Conversation;
        self.focus_room = Some(room.to_owned());
        self.announce(format!("Opened {}.", self.label(room)));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_message_is_cut_to_one_short_line_and_says_so() {
        assert_eq!(brief("  two\n lines\there "), "two lines here");
        let exactly = "é".repeat(MAX_BODY_CHARS);
        assert_eq!(brief(&exactly), exactly);
        let cut = brief(&format!("{exactly} and more"));
        assert!(cut.ends_with("...") && cut.chars().count() == MAX_BODY_CHARS + 3, "{cut}");
    }
}
