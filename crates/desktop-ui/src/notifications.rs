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
//! In a room that tells the person only of mentions (T443), only `Update::Mention` and an urgent message ask for a
//! notification. The radio buttons that choose this are drawn here too.
//!
//! While it is quiet on this computer (`quiet.rs`, T444) or the person is not to be disturbed (`status.rs`, T481) nothing asks for a notification or for attention. What came then
//! is not told later, except an urgent message that is still not read.
//!
//! A call that rings (`ring.rs`, T476) has a notification too, and so has a message that was reported, for a moderator
//! (`reports.rs`, T517): under `REPORTS` instead of a room, without the message's words or anybody's name. Guests who wait
//! to be let into a meeting (`guest_lobby.rs`, T518) have one a room, beside that of its messages.
//!
//! An urgent message (T441) is told again every `URGENT_EVERY` until one of those things happens, at most `URGENT_TIMES`
//! times. The app says which message that is (`Update::Urgent`); the window keeps the time.
//!
//! A notification carries what the window already shows the person: the room as the room list reads it, who wrote,
//! and the start of the message as plain text.

use std::collections::{BTreeSet, HashMap};

use crewcraft_client_core::room_view::{Importance, RoomSetting, RoomSettings};
use crewcraft_client_core::timeline::Line;
use crewcraft_ui_model::Command;
use egui::Ui;

use crate::text::html_to_text;
use crate::{Action, PhonePane, Screen, Window, author_text, message_text};

/// The most characters of a message a notification carries.
const MAX_BODY_CHARS: usize = 120;
/// The most of a message that a screen reader is given as it comes; all of it is there to be read.
const MAX_HEARD: usize = 400;

/// How long until an urgent message is told again, in seconds, and how often it is told again (T441).
const URGENT_EVERY: f64 = 120.0;
const URGENT_TIMES: u8 = 10;

/// Stands for a room in the notification of a new report. No room has a `/` in its name.
const REPORTS: &str = "moderators/reports";
/// Before the room, in the notification of the guests who wait for a meeting of it.
const GUESTS: &str = "guests/";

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
    Urgent,
    Call,
}

/// An urgent message the person has not read (T441).
struct Ringing {
    line: Line,
    /// When it is told again, by egui's clock. None until the first frame after it was told.
    next: Option<f64>,
    /// It came, or its time came, while it was quiet: it is told when that ends (T444).
    held: bool,
    left: u8,
}

/// What the window was told of each room, and what it asked the system to show.
#[derive(Default)]
pub(crate) struct Watch {
    /// By room, the cursor of the newest message the window was told of. The same message told again (the app
    /// reconnected) is not news twice.
    newest: HashMap<String, u64>,
    /// The rooms a notification is up for.
    up: BTreeSet<String>,
    /// By room, the urgent message that is told again (T441), and the last one that no longer is.
    ringing: HashMap<String, Ringing>,
    heard: HashMap<String, u64>,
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

    /// Whether `room` has an urgent message that is told again (T441).
    pub(crate) fn rings(&self, room: &str) -> bool {
        self.ringing.contains_key(room)
    }

    /// The urgent message of `room` is not told again (T441).
    fn stop_ringing(&mut self, room: &str) {
        if let Some(ringing) = self.ringing.remove(room) {
            self.heard.insert(room.to_owned(), ringing.line.cursor);
        }
    }

    /// The notification for `room` goes, if one is up.
    fn take_down(&mut self, room: &str) {
        self.stop_ringing(room);
        if self.up.remove(room) {
            self.queued.push(Notification::Clear { room: room.to_owned() });
        }
    }

    /// The person signed out: nothing is known of any room, and every notification that is up goes.
    pub(crate) fn signed_out(&mut self) {
        let clear = std::mem::take(&mut self.up).into_iter().map(|room| Notification::Clear { room });
        self.queued.extend(clear);
        self.newest.clear();
        self.ringing.clear();
        self.heard.clear();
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
    /// the keyboard. A room that is selected behind the calendar, a search or the narrow layout's room list is not. Or it has
    /// a window of its own (T634), and that has the keyboard.
    pub(crate) fn in_front(&self, room: &str) -> bool {
        (self.watch.focused && self.conversation_drawn && self.rooms.selected() == Some(room))
            || self.chat_windows.in_front().is_some_and(|(of, _)| of == room)
    }

    /// Tell the app what the person reads as it arrives: the room in front of them, at its end, up to the newest message
    /// that was drawn there (T484). Only a server that says who is there makes the app learn whether anybody is.
    pub(crate) fn say_looking(&mut self) {
        let here = self.rooms.selected().filter(|room| self.at_end && self.in_front(room));
        let room = match self.chat_windows.in_front() {
            Some((room, at_end)) => at_end.then_some(room),
            None => here,
        };
        let room = room.filter(|_| self.status.offered);
        let at = room.and_then(|room| Some((room.to_owned(), self.message_cursors(room).last().copied()?)));
        if self.looking != at {
            self.looking.clone_from(&at);
            self.actions.push(Action::Room(Command::Looking { at }));
        }
    }

    /// A message came into the conversation in front of the person: who sees it reads it, who listens is told (T592).
    pub(crate) fn hear_newest(&mut self, room: &str, line: &Line) {
        let known = self.watch.newest.get(room).is_some_and(|told| *told >= line.cursor);
        if known || !self.in_front(room) {
            return;
        }
        if line.author.eq_ignore_ascii_case(&self.email) {
            return self.hear_in(room, "Sent.".to_owned());
        }
        let text = message_text(&line.html);
        let start: String = text.chars().take(MAX_HEARD).collect();
        let more = if start.len() < text.len() { "..." } else { "" };
        self.hear_in(room, format!("{}: {start}{more}", author_text(&line.author)));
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
        if self.rooms.settings(room).muted || self.only_mentions(room) || self.in_front(room) || self.held_back().is_some() {
            return;
        }
        // The room's urgent message was told already, and says so (T441).
        if self.watch.ringing.get(room).is_none_or(|ringing| ringing.line.cursor != line.cursor) {
            self.show(room, line);
            self.watch.want(Attention::Message);
        }
    }

    /// Whether `room` tells the person only of what mentions them (T443). A direct message is always for them.
    fn only_mentions(&self, room: &str) -> bool {
        self.rooms.settings(room).mentions_only && !self.room_labels.contains_key(room)
    }

    /// `line` mentions the person and arrived since they signed in, in a room that tells them only of such messages (T443).
    /// It comes before the room's newest message, which says nothing there.
    pub(crate) fn watch_mention(&mut self, room: &str, line: &Line) {
        let known = self.watch.newest.get(room).is_some_and(|told| *told >= line.cursor);
        let listed = self.rooms.rows().iter().any(|row| row.name == room);
        let mine = line.author.eq_ignore_ascii_case(&self.email);
        if known || !listed || mine || !self.only_mentions(room) || self.rooms.settings(room).muted || self.in_front(room) {
            return;
        }
        if self.held_back().is_some() {
            return;
        }
        if self.watch.ringing.get(room).is_none_or(|ringing| ringing.line.cursor != line.cursor) {
            self.show(room, line);
            self.watch.want(Attention::Message);
        }
    }

    /// What `room` tells the person of: everything, what mentions them, or nothing (T443). The choice shown is the one the
    /// server has; it moves when the server confirms.
    pub(crate) fn notify_choice(&mut self, ui: &mut Ui, room: &str, settings: RoomSettings) {
        let now = (settings.muted, settings.mentions_only && !settings.muted);
        ui.horizontal_wrapped(|ui| {
            ui.label("Notify me of:");
            for (label, choice, setting, on) in [
                ("All messages", (false, false), RoomSetting::MentionsOnly, false),
                ("Mentions", (false, true), RoomSetting::MentionsOnly, true),
                ("Nothing", (true, false), RoomSetting::Muted, true),
            ] {
                if ui.radio(now == choice, label).clicked() && now != choice {
                    self.actions.push(Action::Room(Command::SetRoomSetting { room: room.to_owned(), setting, on }));
                }
            }
        });
    }

    /// Ask for the notification of `line`, a message in `room`.
    fn show(&mut self, room: &str, line: &Line) {
        let title = self.label(room);
        let text = brief(&html_to_text(&line.html));
        // A direct message is titled with the person who wrote, so the words stand alone.
        let body = match (text.is_empty(), title.eq_ignore_ascii_case(&line.author)) {
            (true, true) => "New message.".to_owned(),
            (true, false) => format!("{} sent a message.", author_text(&line.author)),
            (false, true) => text,
            (false, false) => format!("{}: {text}", author_text(&line.author)),
        };
        let body = match self.marks.messages.get(room).and_then(|marks| marks.get(&line.cursor)) {
            Some(Importance::Urgent) => format!("Urgent. {body}"),
            Some(Importance::Important) => format!("Important. {body}"),
            None => body,
        };
        self.watch.up.insert(room.to_owned());
        self.watch.queued.push(Notification::Show { room: room.to_owned(), title, body });
    }

    /// A call rings in `room`, and `says` who calls (T476): ask for a notification, unless the person looks at the room.
    pub(crate) fn tell_call(&mut self, room: &str, says: &str) {
        if !self.in_front(room) {
            let title = self.label(room);
            self.watch.up.insert(room.to_owned());
            self.watch.queued.push(Notification::Show { room: room.to_owned(), title, body: format!("{says}.") });
        }
    }

    /// Somebody reported a message, and the person is a moderator (T517): ask for a notification, unless they look at the
    /// reports.
    pub(crate) fn tell_report(&mut self) {
        if self.reports_in_front() || self.held_back().is_some() {
            return;
        }
        self.watch.up.insert(REPORTS.to_owned());
        let (title, body) = ("Reported messages".to_owned(), "A message was reported to the moderators.".to_owned());
        self.watch.queued.push(Notification::Show { room: REPORTS.to_owned(), title, body });
        self.watch.want(Attention::Message);
    }

    /// Another guest waits to be let into a meeting of `room` (T518): ask for a notification, unless the person looks at
    /// its lobby.
    pub(crate) fn tell_guest(&mut self, room: &str) {
        if self.lobby_in_front().as_deref() == Some(room) || self.held_back().is_some() {
            return;
        }
        let (key, title) = (format!("{GUESTS}{room}"), self.label(room));
        self.watch.up.insert(key.clone());
        self.watch.queued.push(Notification::Show { room: key, title, body: "A guest is waiting to be let in.".to_owned() });
        self.watch.want(Attention::Message);
    }

    /// Nobody waits to be let into a meeting of `room`, or it no longer is the person's to say (T518).
    pub(crate) fn no_guest(&mut self, room: &str) {
        self.watch.take_down(&format!("{GUESTS}{room}"));
    }

    /// The person may let no guests in any more (T518).
    pub(crate) fn no_guests(&mut self) {
        let up: Vec<_> = self.watch.up.iter().filter(|key| key.starts_with(GUESTS)).cloned().collect();
        up.iter().for_each(|key| self.watch.take_down(key));
    }

    /// The room whose lobby the person has in front of them.
    fn lobby_in_front(&self) -> Option<String> {
        self.lobby_room().filter(|_| self.watch.focused && self.calendar.open).map(str::to_owned)
    }

    /// No report is open any more, or the person is no moderator any more (T517).
    pub(crate) fn no_reports(&mut self) {
        self.watch.take_down(REPORTS);
    }

    fn reports_in_front(&self) -> bool {
        self.watch.focused && self.reports.list_open()
    }

    /// `line` is the urgent message of `room` that the person has not read, or there is none (T441).
    pub(crate) fn watch_urgent(&mut self, room: &str, line: Option<Line>) {
        let Some(line) = line else { return self.watch.stop_ringing(room) };
        let known = self.watch.ringing.get(room).map(|ringing| ringing.line.cursor).max(self.watch.heard.get(room).copied());
        if known.is_some_and(|known| known >= line.cursor) || !self.rooms.rows().iter().any(|row| row.name == room) {
            return;
        }
        if self.rooms.settings(room).muted || self.in_front(room) {
            self.watch.heard.insert(room.to_owned(), line.cursor);
            return;
        }
        let held = self.held_back().is_some();
        if !held {
            self.tell_urgent(room, &line);
        }
        self.watch.ringing.insert(room.to_owned(), Ringing { line, next: None, held, left: URGENT_TIMES });
    }

    fn tell_urgent(&mut self, room: &str, line: &Line) {
        // Taken away first, so the system tells it anew.
        if self.watch.up.remove(room) {
            self.watch.queued.push(Notification::Clear { room: room.to_owned() });
        }
        self.show(room, line);
        self.watch.want(Attention::Urgent);
        self.announce(format!("Urgent message from {} in {}", author_text(&line.author), self.label(room)));
    }

    /// Tell the urgent messages again whose time has come (T441).
    fn ring_again(&mut self, context: &egui::Context, now: f64) {
        if self.held_back().is_some() {
            self.watch.ringing.values_mut().for_each(|ringing| (ringing.held, ringing.next) = (true, None));
            return;
        }
        let mut due = Vec::new();
        for (room, ringing) in &mut self.watch.ringing {
            let next = *ringing.next.get_or_insert(if std::mem::take(&mut ringing.held) { now } else { now + URGENT_EVERY });
            if now >= next {
                ringing.left -= 1;
                ringing.next = Some(now + URGENT_EVERY);
                due.push((room.clone(), ringing.line.clone(), ringing.left == 0));
            }
            context.request_repaint_after(std::time::Duration::from_secs_f64((next - now).max(1.0)));
        }
        for (room, line, last) in due {
            self.tell_urgent(&room, &line);
            if last {
                self.watch.stop_ringing(&room);
            }
        }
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
            self.no_guest(room);
        }
    }

    /// Each frame: whether the window has the keyboard. While it has, the room whose conversation is drawn is in
    /// front of the person, and a notification that is up for it goes.
    pub(crate) fn watch_focus(&mut self, ui: &Ui) {
        let (focused, now) = ui.input(|input| (input.focused, input.time));
        self.watch.focused = focused;
        let rooms = self.rooms.selected().into_iter().chain(self.chat_windows.rooms());
        for room in rooms.filter(|room| self.in_front(room)).map(str::to_owned).collect::<Vec<_>>() {
            self.watch.take_down(&room);
        }
        if self.reports_in_front() {
            self.watch.take_down(REPORTS);
        }
        if let Some(room) = self.lobby_in_front() {
            self.no_guest(&room);
        }
        self.ask_attention(ui.ctx(), now);
    }

    /// The window is not to be seen now (minimized, or behind another one), so the person looks at nothing in it. The
    /// next drawn frame says otherwise.
    pub fn out_of_sight(&mut self) {
        self.watch.focused = false;
    }

    /// In place of `ui` while the window is out of sight, since it is not drawn then: what is due all the same. `now` is
    /// the time by egui's clock, which stands still meanwhile.
    pub fn undrawn(&mut self, context: &egui::Context, now: f64) {
        if self.screen() == Screen::Chat && !self.must_update() {
            self.rings_end(context, now);
            self.ask_attention(context, now);
            self.watch_recording();
            self.chat_windows.undrawn();
            self.say_looking();
        }
    }

    /// Tell again what is told more than once, and ask for the person's attention with what is new.
    fn ask_attention(&mut self, context: &egui::Context, now: f64) {
        self.ring_again(context, now);
        // The taskbar or dock (T349). News that came while the window has the keyboard asks for nothing.
        let quiet = self.held_back();
        if let Some(left) = quiet {
            // What it changes when it ends: an urgent message is told, and the button says so.
            context.request_repaint_after(std::time::Duration::from_millis(left));
        }
        let wanted = self.watch.wanted.take().filter(|_| quiet.is_none());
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
                    Attention::Urgent | Attention::Call => egui::UserAttentionType::Critical,
                }
            })
        };
        if let Some(ask) = ask {
            context.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(ask));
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
    /// nothing the room list would not. The one for a report opens the reports (T517), the one for a guest the lobby (T518).
    pub fn open_notified(&mut self, room: &str) -> bool {
        if room == REPORTS {
            return self.open_reports_notified();
        }
        if let Some(room) = room.strip_prefix(GUESTS) {
            return self.open_lobby_notified(room);
        }
        let listed = self.rooms.rows().iter().any(|row| row.name == room);
        if self.screen() != Screen::Chat || !listed {
            return false;
        }
        self.list_all_rooms();
        self.results = None;
        self.show_chat();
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
