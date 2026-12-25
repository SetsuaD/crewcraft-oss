//! New messages the person is not looking at (T348, REQUIREMENTS 2.7 "While a client is open").
//!
//! Owns: deciding which new message the system should show a notification for, and when one that is up has been seen.
//! Called by `lib.rs`: each `Update::Snapshot`, each `Update::RoomsAdded`, each frame (for whether the window has the
//! keyboard) and sign-out. The app takes the result with `Window::take_notifications` and hands it to the system;
//! nothing is shown from here. `Window::open_notified` is what choosing a notification does.
//!
//! The rule: a message from someone else, newer than every message the window had of that room, in a room the person
//! neither muted nor hid, while that room is not the open one or the window does not have the keyboard. The messages
//! a room has when the person signs in are where it starts and are not news; a room they are put in afterwards starts
//! empty, so what is in it is. One notification a room: a newer one replaces it.
//!
//! A notification carries what the window already shows the person: the room as the room list reads it, who wrote,
//! and the start of the message as plain text.

use std::collections::{BTreeSet, HashMap};

use crewcraft_client_core::room_view::Shown;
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

/// What the window has seen of each room, and what it asked the system to show.
#[derive(Default)]
pub(crate) struct Watch {
    /// By room, the cursor of the newest message the window was given. A room that is not here has not shown its
    /// messages since the person signed in.
    newest: HashMap<String, u64>,
    /// The rooms a notification is up for.
    up: BTreeSet<String>,
    /// What the app has not taken yet.
    queued: Vec<Notification>,
    /// Whether the window had the keyboard when it was last drawn.
    focused: bool,
}

impl Watch {
    /// The person was put in `rooms` after they signed in: what those hold is news.
    pub(crate) fn arrived(&mut self, rooms: &[String]) {
        for room in rooms {
            self.newest.entry(room.clone()).or_insert(0);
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
    /// The window was given `room`'s messages: ask for a notification when the newest is news the person is not
    /// looking at.
    pub(crate) fn watch_messages(&mut self, room: &str, shown: &[Shown]) {
        let lines = || shown.iter().filter_map(|entry| if let Shown::Line(line) = entry { Some(line) } else { None });
        let top = lines().map(|line| line.cursor).max().unwrap_or(0);
        let before = self.watch.newest.get(room).copied();
        // Older messages loaded on request never lower it.
        self.watch.newest.insert(room.to_owned(), before.map_or(top, |before| before.max(top)));
        let Some(before) = before else { return };
        let news = lines().filter(|line| line.cursor > before && !line.author.eq_ignore_ascii_case(&self.email)).max_by_key(|line| line.cursor);
        let Some(line) = news else { return };
        let settings = self.rooms.settings(room);
        let in_front = self.watch.focused && self.rooms.selected() == Some(room);
        if settings.muted || settings.hidden || in_front {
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
    }

    /// Each frame: whether the window has the keyboard. While it has, the open room is in front of the person, and a
    /// notification that is up for it goes.
    pub(crate) fn watch_focus(&mut self, ui: &Ui) {
        let focused = ui.input(|input| input.focused);
        self.watch.focused = focused;
        if !focused {
            return;
        }
        if let Some(room) = self.rooms.selected().filter(|room| self.watch.up.contains(*room)).map(str::to_owned) {
            self.watch.up.remove(&room);
            self.watch.queued.push(Notification::Clear { room });
        }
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
