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
//! Below the fields the same people archive the room and restore it (T509), when the server does that. Which rooms are
//! archived is what the server lists (`ArchivedRooms`); an imported archive is not among them and cannot be restored.
//!
//! There they also say who can write in the room (T521), when the server keeps that. `Window::takes_posts`, `takes_replies`
//! and `has_message_box` are what the rest of the window asks before it offers to write.
//!
//! Keyboard focus: a change sent from its button moves focus to that button's field, because the button is disabled
//! until the server answers and would drop it. Enter in a field sends and stays there.

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_proto::posting::{Posting, Rule};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::teams::Team;
use crewcraft_ui_model::Command;
use egui::{Button, Key, Label, RichText, Ui};

use crate::teams::general;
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
    /// By a team's General room, the team's name: that is what is changed there (T534). The channel keeps its own.
    team_names: BTreeMap<String, String>,
    /// By every other channel, its team's General room: when that is archived, so is the channel (T538).
    general_of: BTreeMap<String, String>,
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
    /// The server archives rooms and restores them (T509).
    pub(crate) archives: bool,
    /// The rooms somebody archived.
    archived: BTreeSet<String>,
    /// A room can say who writes in it (T521).
    pub(crate) sets_posting: bool,
    /// A single member can be let post where only admins may (T540).
    pub(crate) lets_post: bool,
    /// The rooms where not everyone can write.
    rules: BTreeMap<String, Rule>,
    /// The person pressed Archive room, and is asked whether they mean it.
    asking: bool,
    focus_archive: Option<ArchiveFocus>,
}

/// What of the archive part takes keyboard focus when it is next drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchiveFocus {
    /// The question's safe answer.
    Cancel,
    /// The button again, even if the question still has the focus: Back on a phone leaves it there, unlike Esc.
    Again,
    /// Archive room or Restore room, once it can be pressed, unless the person has moved on.
    Button,
}

/// The text as the server stores it: every run of whitespace one space, none at either end.
fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What has the name and the topic.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    Room,
    /// In a team's General room.
    Team,
    Channel,
}

/// One field with its button. Returns whether the person sent what the field holds.
fn field(ui: &mut Ui, (what, of): (Detail, Of), text: &mut String, has: &str, waiting: bool, focus_to: &mut Option<Detail>) -> bool {
    let (title, most, button) = match what {
        Detail::Name => match of {
            Of::Team => ("Team name", MAX_NAME_CHARS, "Rename"),
            Of::Channel => ("Channel name", MAX_NAME_CHARS, "Rename"),
            Of::Room => ("Room name", MAX_NAME_CHARS, "Rename"),
        },
        Detail::Topic if text.trim().is_empty() && !has.is_empty() => ("Topic", MAX_TOPIC_CHARS, "Remove topic"),
        _ => ("Topic", MAX_TOPIC_CHARS, "Set topic"),
    };
    let cleaned = clean(text);
    // Nothing to send when the room has it already, and a room is never without a name.
    let ready = !waiting && cleaned != has && (what == Detail::Topic || !cleaned.is_empty());
    let label = ui.label(title);
    let edit = ui.add(crate::one_line(text).char_limit(most).desired_width(f32::INFINITY)).labelled_by(label.id);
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
        let listed = self.listed.get(room);
        match what {
            Detail::Name => self.team_names.get(room).map_or_else(|| self.name(room).unwrap_or_default(), String::as_str),
            Detail::Topic => listed.map_or("", |(_, topic)| topic),
            Detail::Archived => ["", ARCHIVED][usize::from(self.archived.contains(room))],
            Detail::Posting => self.rule(room).posting.text(),
        }
    }

    /// The name people gave the room.
    pub(crate) fn name(&self, room: &str) -> Option<&str> {
        self.listed.get(room).map(|(name, _)| name.as_str())
    }

    /// Take what the server says now. A field the person has not typed in follows the room; one they are typing in stays
    /// theirs.
    fn follow(&mut self, change: impl FnOnce(&mut Self)) {
        let had = |form: &Self, what| form.of.as_deref().map(|room| form.has(room, what).to_owned());
        let before = (had(self, Detail::Name), had(self, Detail::Topic));
        change(self);
        if before.0.as_ref() == Some(&self.name) {
            self.name = had(self, Detail::Name).unwrap_or_default();
        }
        if before.1.as_ref() == Some(&self.topic) {
            self.topic = had(self, Detail::Topic).unwrap_or_default();
        }
    }

    pub(crate) fn teams_named(&mut self, teams: &[Team]) {
        let names = teams.iter().filter_map(|team| Some((general(team)?.to_owned(), team.name.clone())));
        let names = names.collect();
        self.follow(|form| form.team_names = names);
        let channels = teams.iter().filter_map(|team| Some((general(team)?, &team.channels)));
        let others = channels.flat_map(|(general, channels)| channels.iter().map(move |(room, _)| (room.clone(), general.to_owned())));
        self.general_of = others.filter(|(room, general)| room != general).collect();
    }

    /// Whether the channel `room` is archived with its team.
    fn away_with_team(&self, room: &str) -> bool {
        self.general_of.get(room).is_some_and(|general| self.archived.contains(general))
    }

    /// The name people gave each room, by room, for the room list.
    pub(crate) fn names(&self) -> BTreeMap<String, String> {
        self.listed.iter().map(|(room, (name, _))| (room.clone(), name.clone())).collect()
    }

    fn rule(&self, room: &str) -> Rule {
        self.rules.get(room).copied().unwrap_or_default()
    }

    /// Whether not everyone can write in the room.
    pub(crate) fn ruled(&self, room: &str) -> bool {
        self.rule(room).posting != Posting::Everyone
    }

    /// Who can write in the room: one of three. Returns the one the person chose instead of the present one. The choices can
    /// be pressed while the server answers, and do nothing then: a disabled one would drop the keyboard's place.
    fn posting_ui(&self, ui: &mut Ui, room: &str, waiting: bool) -> Option<Posting> {
        let now = self.rule(room).posting;
        ui.add_space(8.0);
        ui.label("Who can write here");
        let mut chosen = None;
        for rule in Posting::ALL {
            let says = match rule {
                Posting::Everyone => "Everyone can write",
                Posting::Replies => "Admins start posts, everyone can reply",
                Posting::Admins => "Only admins can write",
            };
            if ui.radio(rule == now, says).clicked() && rule != now && !waiting {
                chosen = Some(rule);
            }
        }
        if self.lets_post && now != Posting::Everyone {
            ui.label("To let a member post too, press Change next to their name.");
        }
        chosen
    }

    /// Archive room with its question, or Restore room; of the team, in its General room (T538). Returns whether the
    /// person asked for it. A channel that is archived with its team has neither: it is restored there.
    fn archive_ui(&mut self, ui: &mut Ui, room: &str, label: &str, waiting: bool) -> bool {
        let away = self.archived.contains(room);
        let team = self.team_names.get(room);
        let mut wanted = false;
        ui.add_space(8.0);
        if self.away_with_team(room) {
            self.asking = false;
            ui.label("This channel is archived with its team. An owner or an admin of the team restores it in the General channel.");
            return false;
        }
        // Somebody else archived it meanwhile: there is nothing left to ask.
        if self.asking && away {
            self.asking = false;
            self.focus_archive = Some(ArchiveFocus::Button);
        }
        if self.asking {
            let asked = match team {
                Some(team) => format!(
                    "Archive the team {team}? Everyone can still read and search its channels, but nobody can write in any of them until the team is restored."
                ),
                None => format!("Archive {label}? Everyone can still read and search it, but nobody can write in it until it is restored."),
            };
            live_label(ui, "crewcraft-room-archive-question", RichText::new(asked));
            ui.horizontal_wrapped(|ui| {
                let cancel = ui.button("Cancel");
                if self.focus_archive.take_if(|to| *to == ArchiveFocus::Cancel).is_some() {
                    cancel.request_focus();
                }
                let archive = ui.add_enabled(!waiting, Button::new("Archive"));
                if cancel.clicked() || archive.clicked() {
                    self.asking = false;
                    self.focus_archive = Some(ArchiveFocus::Button);
                    // The button goes: focus leaves it now, so that Archive room finds it free.
                    ui.memory_mut(|memory| memory.surrender_focus(if cancel.clicked() { cancel.id } else { archive.id }));
                }
                wanted = archive.clicked();
            });
            return wanted;
        }
        let says = match (away, team.is_some()) {
            (false, false) => "Archive room",
            (true, false) => "Restore room",
            (false, true) => "Archive team",
            (true, true) => "Restore team",
        };
        let button = ui.add_enabled(!waiting, Button::new(says));
        if self.focus_archive.take_if(|to| *to == ArchiveFocus::Again).is_some() {
            button.request_focus();
        }
        if !waiting && self.focus_archive.take_if(|to| *to == ArchiveFocus::Button).is_some() && ui.memory(|memory| memory.focused().is_none()) {
            button.request_focus();
        }
        if button.clicked() {
            if away {
                self.focus_archive = Some(ArchiveFocus::Button);
                ui.memory_mut(|memory| memory.surrender_focus(button.id));
                wanted = true;
            } else {
                self.asking = true;
                self.focus_archive = Some(ArchiveFocus::Cancel);
            }
        }
        wanted
    }

    /// Esc in the pane that shows `room`: put the question away, if it is asked there. Whether it was.
    pub(crate) fn unask(&mut self, room: Option<&str>) -> bool {
        let asked = std::mem::take(&mut self.asking) && self.of.as_deref() == room;
        if asked {
            self.focus_archive = Some(ArchiveFocus::Again);
        }
        asked
    }

    /// The two fields, for `room`, whose name and topic the person may change, and who can write in it and Archive room,
    /// for a room (shown as `archive`) that can be archived. In a team's General room the name is the team's, and it is the
    /// team that is archived. What they send goes into `commands`.
    pub(crate) fn fields_ui(&mut self, ui: &mut Ui, room: &str, archive: Option<&str>, commands: &mut Vec<Command>) {
        if self.of.as_deref() != Some(room) {
            self.of = Some(room.to_owned());
            self.name = self.has(room, Detail::Name).to_owned();
            self.topic = self.has(room, Detail::Topic).to_owned();
            self.said = None;
            self.asking = false;
            self.focus_archive = None;
        }
        let waiting = self.sending.is_some();
        let of = match self.general_of.contains_key(room) {
            _ if self.team_names.contains_key(room) => Of::Team,
            true => Of::Channel,
            false => Of::Room,
        };
        let (name, topic) = (self.has(room, Detail::Name).to_owned(), self.has(room, Detail::Topic).to_owned());
        ui.add_space(8.0);
        let mut send = None;
        if field(ui, (Detail::Name, of), &mut self.name, &name, waiting, &mut self.focus_to) {
            send = Some((Detail::Name, clean(&self.name)));
        }
        if field(ui, (Detail::Topic, of), &mut self.topic, &topic, waiting, &mut self.focus_to) {
            send = Some((Detail::Topic, clean(&self.topic)));
        }
        if archive.is_some()
            && self.sets_posting
            && let Some(rule) = self.posting_ui(ui, room, waiting)
        {
            send = Some((Detail::Posting, rule.text().to_owned()));
        }
        if let Some(label) = archive.filter(|_| self.archives)
            && self.archive_ui(ui, room, label, waiting)
        {
            send = Some((Detail::Archived, if self.archived.contains(room) { String::new() } else { ARCHIVED.to_owned() }));
        }
        if let Some((what, text)) = send {
            self.sending = Some((room.to_owned(), what, text.clone()));
            self.said = None;
            commands.push(Command::DescribeRoom { room: room.to_owned(), what, text });
        }
        let warn = ui.visuals().warn_fg_color;
        match (&self.sending, &self.said) {
            (Some((_, Detail::Name, _)), _) => {
                let what = match of {
                    Of::Room => "room",
                    Of::Team => "team",
                    Of::Channel => "channel",
                };
                live_label(ui, "crewcraft-room-details-said", RichText::new(format!("Renaming the {what}...")));
            }
            (Some((_, Detail::Topic, _)), _) => live_label(ui, "crewcraft-room-details-said", RichText::new("Changing the topic...")),
            (Some((_, Detail::Posting, _)), _) => {
                live_label(ui, "crewcraft-room-details-said", RichText::new("Changing who can write..."));
            }
            (Some((_, Detail::Archived, to)), _) => {
                let doing = if to.is_empty() { "Restoring" } else { "Archiving" };
                live_label(
                    ui,
                    "crewcraft-room-details-said",
                    RichText::new(format!("{doing} the {}...", if of == Of::Team { "team" } else { "room" })),
                );
            }
            (None, Some((said, true))) => live_label(ui, "crewcraft-room-details-said", RichText::new(said).color(warn)),
            (None, Some((said, false))) => live_label(ui, "crewcraft-room-details-said", RichText::new(said)),
            (None, None) => {}
        }
    }
}

impl Window {
    /// What the server lists as each room's name and topic, and whether it takes new ones.
    pub(crate) fn room_details(&mut self, offered: bool, details: BTreeMap<String, (String, String)>) {
        self.details.offered = offered;
        self.details.follow(|form| form.listed = details);
        self.name_rooms();
    }

    /// Which rooms somebody archived, and whether the server does that at all (T509).
    pub(crate) fn archived_rooms(&mut self, offered: bool, rooms: BTreeSet<String>) {
        self.details.archives = offered;
        let before = std::mem::replace(&mut self.details.archived, rooms);
        let now = &self.details.archived;
        self.archived.retain(|room| !before.contains(room) || now.contains(room));
        self.archived.extend(now.iter().cloned());
        // Whoever has the room open and did not do it themselves is told, because the message box comes or goes.
        let Some(room) = self.rooms.selected().map(str::to_owned) else { return };
        let away = now.contains(&room);
        if away == before.contains(&room) {
            return;
        }
        if !self.details.sending.as_ref().is_some_and(|(of, what, _)| *of == room && *what == Detail::Archived) {
            let said = if away { "This room was archived. Nobody can write in it." } else { "This room was restored. You can write in it again." };
            self.announce(said.to_owned());
        }
        if away && self.go_to.in_composer {
            self.focus_room = Some(room);
        }
    }

    /// Who can write in the person's rooms, and whether the server keeps that at all (T521).
    pub(crate) fn posting(&mut self, offered: bool, rules: BTreeMap<String, Rule>) {
        self.details.sets_posting = offered;
        let open = self.rooms.selected().map(str::to_owned);
        let before = open.as_ref().map(|room| (self.details.rule(room), self.has_message_box(room)));
        self.members_offer(|window| window.details.rules = rules);
        let (Some(room), Some((before, had_box))) = (open, before) else { return };
        let now = self.details.rule(&room);
        if self.archived.contains(&room) || (now.may_start(), now.may_reply()) == (before.may_start(), before.may_reply()) {
            return;
        }
        // Whoever has the room open is told, because the message box comes or goes.
        self.announce(self.posting_words(&room).unwrap_or("You can write in this room now.").to_owned());
        if had_box && !self.has_message_box(&room) && self.go_to.in_composer {
            self.focus_room = Some(room);
        }
    }

    /// Whether the person can start a post in `room`: it is no archive, and its rule lets them.
    pub(crate) fn takes_posts(&self, room: &str) -> bool {
        !self.archived.contains(room) && self.details.rule(room).may_start()
    }

    /// Whether the person can reply in a thread of `room`.
    pub(crate) fn takes_replies(&self, room: &str) -> bool {
        !self.archived.contains(room) && self.details.rule(room).may_reply()
    }

    /// Whether `room` shows the message box: for a post, or for other words for one the person wrote before.
    pub(crate) fn has_message_box(&self, room: &str) -> bool {
        let editing = self.editing.as_ref().is_some_and(|(edited, _)| edited == room);
        self.takes_posts(room) || (editing && !self.archived.contains(room))
    }

    /// What stands where the message box would be, for a person who cannot start a post in `room`.
    pub(crate) fn posting_words(&self, room: &str) -> Option<&'static str> {
        let rule = self.details.rule(room);
        match (rule.may_start(), rule.may_reply()) {
            (true, _) => None,
            (false, true) => Some("Only admins start posts here. You can reply to a message in its thread."),
            (false, false) => Some("Only admins can write in this room."),
        }
    }

    /// What stands where the message box would be, in a room nobody can write in.
    pub(crate) fn archive_words(&self, room: &str) -> &'static str {
        if self.details.archived.contains(room) { "This room is archived. Nobody can write in it." } else { "Archive: read only" }
    }

    /// Whether `room` was archived by its people, so that it can be restored.
    pub(crate) fn put_away(&self, room: &str) -> bool {
        self.details.archived.contains(room)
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
            Detail::Name if form.team_names.contains_key(room) => format!("The team is now called {has}."),
            Detail::Name if form.general_of.contains_key(room) => format!("The channel is now called {has}."),
            Detail::Name => format!("The room is now called {has}."),
            Detail::Topic if has.is_empty() => "The topic was removed.".to_owned(),
            Detail::Topic => format!("The topic is now: {has}"),
            Detail::Posting => match Posting::from_text(&has).unwrap_or_default() {
                Posting::Everyone => "Everyone can write in this room now.",
                Posting::Replies => "Only admins can start posts in this room now. Everyone can reply.",
                Posting::Admins => "Only admins can write in this room now.",
            }
            .to_owned(),
            Detail::Archived if has.is_empty() && form.team_names.contains_key(room) => {
                "The team is restored. People can write in its channels again, but for those that were archived on their own.".to_owned()
            }
            Detail::Archived if form.team_names.contains_key(room) => {
                "The team is archived. Nobody can write in its channels until it is restored.".to_owned()
            }
            Detail::Archived if has.is_empty() => "The room is restored. People can write in it again.".to_owned(),
            Detail::Archived => "The room is archived. Nobody can write in it until it is restored.".to_owned(),
        };
        if form.of.as_deref() == Some(room) {
            // The field shows what the server stored, which may be tidier than what was typed. What the person typed
            // after they sent it stays theirs.
            let field = match what {
                Detail::Name => Some(&mut form.name),
                Detail::Topic => Some(&mut form.topic),
                Detail::Archived | Detail::Posting => None,
            };
            if let Some(field) = field.filter(|field| clean(field) == has) {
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
