//! One room's server-side behaviour, composed from the room rules (`room`, T111), the cursor log (`cursor_log`, T101),
//! read markers (`unread`, T105), mentions (`mentions`, T104) and the safe renderer (`render`, T115). Task T120.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::cursor_log::{EventLog, Since};
use crate::mentions::mentions;
use crate::render::render;
use crate::room::{Role, Room, RoomError};
use crate::unread::ReadMarkers;
use crewcraft_proto::members::MemberChange;
use crewcraft_proto::mention::{EVERYONE, Groups, resolve_in};
use crewcraft_proto::posting::{Posting, Rule};
use crewcraft_proto::reaction::{MAX_KINDS, Reaction};
use crewcraft_proto::room_settings::{RoomSetting, RoomSettings};

/// Longest message, in chars after trimming.
pub const MAX_TEXT_CHARS: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    Posted,
    Edited {
        target: u64,
    },
    Deleted {
        target: u64,
    },
    Joined {
        user: String,
        role: Role,
    },
    Left {
        user: String,
    },
    /// The actor added (`on`) or took back `reaction` (a code, see `push::REACTIONS`) on the message at `target`
    /// (task T341a).
    Reacted {
        target: u64,
        reaction: Reaction,
        on: bool,
    },
    /// The room's pin after a change; zero means unpinned. Its snapshot is sent separately (task T343).
    Pinned {
        target: u64,
    },
    /// A call's history line (task T360a1): its start, or its end (`ended`). The text is in the event's `html`.
    CallLine {
        call: u64,
        ended: bool,
    },
    /// The line that says this room continues the archive room `archive` (task T352). The text is in the event's
    /// `html`.
    Continued {
        archive: String,
    },
    /// A meeting's system line (task T370a): it was scheduled, edited or cancelled, at `version`. The text is in the
    /// event's `html`.
    MeetingLine {
        meeting: u64,
        change: crewcraft_proto::meeting::MeetingChange,
        version: u64,
    },
    /// The line for a change to who is in the room, made by the event's actor (task T319a). The text is in the event's
    /// `html`.
    RoomLine,
}

/// Who reacted to one message: by reaction code, the people, sorted (task T341a).
pub type Reactions = BTreeMap<Reaction, BTreeSet<String>>;

/// One entry of the room's log. Every successful change appends exactly one event; its cursor is the log's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub cursor: u64,
    /// Who made the change.
    pub actor: String,
    pub kind: EventKind,
    /// `render::render` of the trimmed text for live `Posted` and `Edited` events.
    /// Empty after redaction or for other kinds.
    pub html: String,
    /// Whom a live `Posted` or `Edited` event mentions: members, in the order they are named, after `mention::EVERYONE` when
    /// that is everyone in the room (T442).
    /// Includes only room members other than the actor at the time of the event.
    /// Empty after redaction or for other kinds.
    pub mentions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceError {
    /// A membership rule refused it (passed through from `room::Room`).
    Room(RoomError),
    /// The actor is a member but may not do this.
    NotAllowed,
    /// Nothing left after trimming.
    EmptyText,
    /// More than `MAX_TEXT_CHARS` chars after trimming.
    TooLong,
    /// The target is not a `Posted` event still held in the log, or it was already deleted.
    NoSuchMessage,
    /// A reaction code outside `push::REACTIONS` (task T341a).
    BadReaction,
    /// One more kind of reaction on a message that has `reaction::MAX_KINDS` (task T643).
    TooManyReactions,
}

const ROOM_ID: &str = "room";

#[derive(PartialEq, Eq)]
pub struct RoomService {
    room: Room,
    /// Current membership's join cursor; never inferred from the bounded event tail (T347).
    joined: HashMap<String, u64>,
    log: EventLog<Event>,
    markers: ReadMarkers,
    deleted: HashSet<u64>,
    /// When each message posted here was sent, by its cursor (Unix milliseconds, task T439).
    sent: HashMap<u64, u64>,
    /// Who reacted to each message, by its cursor (task T341a).
    reactions: HashMap<u64, Reactions>,
    pinned: Option<u64>,
    /// The memory-only server keeps its pin's body after the bounded event log advances.
    pin_body: Option<(String, String, bool)>,
    /// An archive room (docs/IMPORT.md, task T350a): it never accepts writes again.
    read_only: bool,
    /// Archived by its people (task T509): it accepts no writes until they restore it.
    put_away: bool,
    /// Its team is archived (task T538).
    team_away: bool,
    /// Each member's own pin, mute and hide settings and their revision (task T346).
    settings: HashMap<String, (RoomSettings, u64)>,
    /// Who can write here (task T521).
    posting: Posting,
    /// The members an admin lets post whatever `posting` says (task T540). Nobody while everyone can write.
    posters: BTreeSet<String>,
    /// The services an admin lets only suggest messages here and not post (task T555). It holds for one that is taken out
    /// and put back in.
    only_suggest: BTreeSet<String>,
    /// The named groups of the server (task T520).
    groups: std::sync::Arc<Groups>,
}

impl RoomService {
    /// A room owned by `owner` whose log keeps the newest `capacity` events. Creating it appends no event.
    pub fn new(owner: &str, capacity: usize) -> Self {
        Self {
            room: Room::new(owner),
            joined: HashMap::from([(owner.to_owned(), 0)]),
            log: EventLog::new(capacity),
            markers: ReadMarkers::new(),
            deleted: HashSet::new(),
            sent: HashMap::new(),
            reactions: HashMap::new(),
            pinned: None,
            pin_body: None,
            read_only: false,
            put_away: false,
            team_away: false,
            settings: HashMap::new(),
            posting: Posting::default(),
            posters: BTreeSet::new(),
            only_suggest: BTreeSet::new(),
            groups: Default::default(),
        }
    }

    /// The named groups a message here can mention, the server's (task T520).
    pub(crate) fn set_groups(&mut self, groups: std::sync::Arc<Groups>) {
        self.groups = groups;
    }

    /// `Room::add`, then a `Joined { user, role }` event by `actor`. Returns its cursor.
    pub fn add_member(&mut self, actor: &str, user: &str, role: Role) -> Result<u64, ServiceError> {
        self.room.add(actor, user, role).map_err(ServiceError::Room)?;
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_string(),
            kind: EventKind::Joined { user: user.to_string(), role },
            html: String::new(),
            mentions: Vec::new(),
        };
        let cursor = self.log.append(event);
        self.joined.insert(user.to_owned(), cursor);
        Ok(cursor)
    }

    /// `Room::remove`, then a `Left { user }` event by `actor`. Returns its cursor.
    pub fn remove_member(&mut self, actor: &str, user: &str) -> Result<u64, ServiceError> {
        self.room.remove(actor, user).map_err(ServiceError::Room)?;
        self.joined.remove(user);
        self.posters.remove(user);
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_string(),
            kind: EventKind::Left { user: user.to_string() },
            html: String::new(),
            mentions: Vec::new(),
        };
        Ok(self.log.append(event))
    }

    /// Post a message. Checks, in order: a non-member is `Room(NotMember)`; a member who cannot post (a Guest) is
    /// `NotAllowed`; the trimmed text is `EmptyText` or `TooLong`. Returns the new event's cursor.
    pub fn post(&mut self, author: &str, text: &str) -> Result<u64, ServiceError> {
        self.may_post(author)?;
        let trimmed = Self::check_text(text)?;
        Ok(self.append_post(author, &trimmed))
    }

    /// Reply in a thread: as `post`, where everyone may reply though not everyone starts posts (task T521).
    pub(crate) fn reply(&mut self, author: &str, text: &str) -> Result<u64, ServiceError> {
        self.may_reply(author)?;
        let trimmed = Self::check_text(text)?;
        Ok(self.append_post(author, &trimmed))
    }

    /// Whether `author` can start a post here now.
    pub(crate) fn may_post(&self, author: &str) -> Result<(), ServiceError> {
        self.may_write(author)?;
        if self.rule_for(author).may_start() { Ok(()) } else { Err(ServiceError::NotAllowed) }
    }

    /// Whether `author` can reply in a thread here now.
    fn may_reply(&self, author: &str) -> Result<(), ServiceError> {
        self.may_write(author)?;
        if self.rule_for(author).may_reply() { Ok(()) } else { Err(ServiceError::NotAllowed) }
    }

    /// Who can write here, for `person` (task T521). The rule does not hold for admins and owners, nor for whom they let
    /// post (task T540), nor for a service, unless it may only suggest messages (task T555).
    pub(crate) fn rule_for(&self, person: &str) -> Rule {
        let leads = self.room.role(person).is_some_and(|role| role >= Role::Admin);
        let service = crewcraft_proto::service::name_of(person).is_some() && !self.only_suggest.contains(person);
        let free = leads || self.posters.contains(person) || service;
        Rule { posting: self.posting, free }
    }

    /// Say who can write here (task T521). `room_details` decides who may. Once everyone can write nobody is let post any
    /// more: a later rule starts without exceptions (task T540).
    pub(crate) fn set_posting(&mut self, posting: Posting) {
        self.posting = posting;
        if posting == Posting::Everyone {
            self.posters.clear();
        }
    }

    /// Whether `person` is let post though only admins may (task T540), or is a service that may post (task T555).
    pub(crate) fn is_poster(&self, person: &str) -> bool {
        if crewcraft_proto::service::name_of(person).is_some() { !self.only_suggest.contains(person) } else { self.posters.contains(person) }
    }

    /// Whether `author` can take part here now: vote in a poll, and write what the room's rule lets them.
    pub(crate) fn may_write(&self, author: &str) -> Result<(), ServiceError> {
        if self.room.role(author).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        if !self.room.can_post(author) || self.is_read_only() || self.only_suggest.contains(author) {
            return Err(ServiceError::NotAllowed);
        }
        Ok(())
    }

    /// Post a copy of a message from another room (task T440), under the rules of `post`. `html` is what the server
    /// rendered for the message, not a person's text. Nobody is mentioned.
    pub(crate) fn forward(&mut self, author: &str, html: &str) -> Result<u64, ServiceError> {
        self.may_post(author)?;
        let event =
            Event { cursor: self.log.head() + 1, actor: author.to_string(), kind: EventKind::Posted, html: html.to_owned(), mentions: Vec::new() };
        Ok(self.log.append(event))
    }

    /// Keep that the message at `cursor` was sent at `now_ms` (task T439).
    pub(crate) fn keep_sent(&mut self, cursor: u64, now_ms: u64) {
        self.sent.insert(cursor, now_ms);
    }

    /// When the live message at `cursor` was sent (task T439). `None` for an imported message, whose original time the
    /// import keeps, and for anything that is not a message.
    pub fn sent_ms(&self, cursor: u64) -> Option<u64> {
        self.sent.get(&cursor).copied()
    }

    /// Whom `text` by `author` mentions (`Event::mentions`).
    fn mentioned(&self, text: &str, author: &str) -> Vec<String> {
        let mut names = mentions(text);
        if names.is_empty() {
            return names;
        }
        let everyone = self.room.role(EVERYONE).is_none() && names.iter().any(|name| name == EVERYONE);
        names.retain(|name| !everyone || name != EVERYONE);
        let members: Vec<String> = self.room.members().into_iter().map(|(member, _)| member).collect();
        let named = resolve_in(names, &members, &self.groups).into_iter().filter(|member| *member != author);
        everyone.then_some(EVERYONE).into_iter().chain(named).map(str::to_owned).collect()
    }

    fn append_post(&mut self, author: &str, trimmed: &str) -> u64 {
        let html = render(trimmed);
        let mentions = self.mentioned(trimmed, author);
        let event = Event { cursor: self.log.head() + 1, actor: author.to_string(), kind: EventKind::Posted, html, mentions };
        self.log.append(event)
    }

    /// Make this an archive room (task T350a): from now on posting, editing, deleting and reacting are `NotAllowed`
    /// for everyone, and nothing in it counts as unread. Membership can still change. There is no way back.
    pub fn set_read_only(&mut self) {
        self.read_only = true;
    }

    /// Whether nobody can write here: an imported archive room (task T350a), or one that its people archived (T509).
    pub fn is_read_only(&self) -> bool {
        self.read_only || self.is_put_away()
    }

    /// Whether this is an archive room made by an import (task T350a), which can never be written in.
    pub fn is_imported(&self) -> bool {
        self.read_only
    }

    /// Whether the room's people archived it (task T509), or the team it is a channel of (task T538).
    pub fn is_put_away(&self) -> bool {
        self.put_away || self.team_away
    }

    /// Whether it is archived with its team, and so until the team is restored.
    pub(crate) fn is_away_with_team(&self) -> bool {
        self.team_away
    }

    /// Archive the room with its team, or not any more. A channel that was archived on its own before stays so.
    pub(crate) fn away_with_team(&mut self, away: bool) {
        self.team_away = away;
    }

    /// Archive the room, or restore it (task T509). `room_details` decides who may.
    pub(crate) fn put_away(&mut self, away: bool) {
        self.put_away = away;
    }

    /// Add an imported message by `author` (task T350a), who need not be a member or have an account. Only in an
    /// archive room (`NotAllowed` otherwise). The text rules of `post` apply, except that a message the source deleted
    /// (`deleted`) has no text and is held as redacted from the start.
    pub fn import_post(&mut self, author: &str, text: &str, deleted: bool) -> Result<u64, ServiceError> {
        if !self.read_only {
            return Err(ServiceError::NotAllowed);
        }
        if deleted {
            let event =
                Event { cursor: self.log.head() + 1, actor: author.to_string(), kind: EventKind::Posted, html: String::new(), mentions: Vec::new() };
            let cursor = self.log.append(event);
            self.deleted.insert(cursor);
            return Ok(cursor);
        }
        let trimmed = Self::check_text(text)?;
        Ok(self.append_post(author, &trimmed))
    }

    /// Replace the text of the imported message at `target`, by `author`, with what the source now says (task T350a).
    /// Only in an archive room. The caller found the live message among the room's current ones, which reach further
    /// back than the log does (task T350f).
    pub(crate) fn import_edit(&mut self, target: u64, author: &str, text: &str) -> Result<u64, ServiceError> {
        if !self.read_only {
            return Err(ServiceError::NotAllowed);
        }
        let trimmed = Self::check_text(text)?;
        let html = render(&trimmed);
        let mentions = self.mentioned(&trimmed, author);
        let new_event = Event { cursor: self.log.head() + 1, actor: author.to_owned(), kind: EventKind::Edited { target }, html, mentions };
        Ok(self.log.append(new_event))
    }

    /// Redact an imported message the source has since deleted (task T350a), by `actor`. Only in an archive room; the
    /// caller found the live message, as for `import_edit`.
    pub(crate) fn import_delete(&mut self, actor: &str, target: u64) -> Result<u64, ServiceError> {
        if !self.read_only {
            return Err(ServiceError::NotAllowed);
        }
        Ok(self.redact(actor, target))
    }

    /// Add or take back `person`'s reaction to the imported message at `target` (task T350g); the person need not be a
    /// member. Only in an archive room, whose people cannot react themselves; the message must not be a deleted one.
    pub(crate) fn import_react(&mut self, person: &str, target: u64, reaction: Reaction, on: bool) -> Result<u64, ServiceError> {
        if !self.read_only {
            return Err(ServiceError::NotAllowed);
        }
        if !reaction.is_valid() {
            return Err(ServiceError::BadReaction);
        }
        if self.is_deleted(target) {
            return Err(ServiceError::NoSuchMessage);
        }
        Ok(self.append_reaction(person, target, reaction, on))
    }

    /// Replace the text of the message posted at `target`. Checks, in order: a non-member is `Room(NotMember)`; the
    /// target must be a live (held, not deleted) `Posted` event, else `NoSuchMessage`; only its author may edit it, even
    /// an Owner may not (`NotAllowed`); then the text rules of `post`. Appends `Edited { target }`.
    pub fn edit(&mut self, actor: &str, target: u64, text: &str) -> Result<u64, ServiceError> {
        if self.room.role(actor).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        let event = self.find_posted(target).ok_or(ServiceError::NoSuchMessage)?;
        self.edit_validated(actor, target, &event.actor, text)
    }

    /// The durable caller supplies the author from its live full-history projection.
    pub(crate) fn edit_validated(&mut self, actor: &str, target: u64, author: &str, text: &str) -> Result<u64, ServiceError> {
        if self.room.role(actor).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        if author != actor || self.is_read_only() {
            return Err(ServiceError::NotAllowed);
        }
        let trimmed = Self::check_text(text)?;
        let html = render(&trimmed);
        let mentions = self.mentioned(&trimmed, actor);
        let new_event = Event { cursor: self.log.head() + 1, actor: actor.to_string(), kind: EventKind::Edited { target }, html, mentions };
        if self.pinned == Some(target) {
            self.pin_body = Some((actor.to_owned(), new_event.html.clone(), true));
        }
        Ok(self.log.append(new_event))
    }

    /// Delete the message posted at `target`. Checks, in order: a non-member is `Room(NotMember)`; the target must be a
    /// live `Posted` event (`NoSuchMessage`); its author, an Admin or an Owner may delete it, anyone else is `NotAllowed`.
    /// Clears the target and every held revision in place, then appends `Deleted { target }`.
    /// The target can then be neither edited nor deleted again.
    pub fn delete(&mut self, actor: &str, target: u64) -> Result<u64, ServiceError> {
        if self.room.role(actor).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        let event = self.find_posted(target).ok_or(ServiceError::NoSuchMessage)?;
        self.delete_validated(actor, target, &event.actor)
    }

    /// The durable caller supplies the author from its live full-history projection.
    pub(crate) fn delete_validated(&mut self, actor: &str, target: u64, author: &str) -> Result<u64, ServiceError> {
        let role = match self.room.role(actor) {
            Some(r) => r,
            None => return Err(ServiceError::Room(RoomError::NotMember)),
        };
        if (author != actor && role < Role::Admin) || self.is_read_only() {
            return Err(ServiceError::NotAllowed);
        }
        Ok(self.redact(actor, target))
    }

    /// The server decided that `moderator`, who may not be in the room, deletes the message at `target` (task T486).
    pub(crate) fn delete_reported(&mut self, moderator: &str, target: u64) -> Result<u64, ServiceError> {
        // A room that was archived is no place to keep what moderators delete (task T509).
        if self.read_only {
            return Err(ServiceError::NotAllowed);
        }
        Ok(self.redact(moderator, target))
    }

    /// What happened at `cursor`, if the room still holds it.
    pub(crate) fn event_at(&self, cursor: u64) -> Option<Event> {
        let Since::Events(events) = self.log.since(cursor.saturating_sub(1)) else { return None };
        events.into_iter().next().filter(|(at, _)| *at == cursor).map(|(_, event)| event)
    }

    /// Clear the target and every held revision in place, forget its reactions, and append `Deleted { target }`.
    fn redact(&mut self, actor: &str, target: u64) -> u64 {
        self.clear(&[target]);
        self.append_deleted(actor, target)
    }

    /// The server takes out the messages at `targets`, which are older than they are kept, and appends `Deleted` for the last
    /// `told` of them (task T577). Returns the position the first of these events has, or would have.
    pub(crate) fn take_out(&mut self, targets: &[u64], told: usize) -> u64 {
        self.clear(targets);
        let first = self.log.head() + 1;
        for target in targets.iter().skip(targets.len().saturating_sub(told)) {
            self.append_deleted(crate::import::ARCHIVE_OWNER, *target);
        }
        first
    }

    /// The position of the oldest event the log still has.
    pub(crate) fn oldest_held(&self) -> u64 {
        self.log.oldest().unwrap_or_default()
    }

    /// Clear `targets` and all their held revisions in place, and forget their reactions.
    fn clear(&mut self, targets: &[u64]) {
        let targets: HashSet<u64> = targets.iter().copied().collect();
        for (cursor, event) in self.log.events_mut() {
            let of = match event.kind {
                EventKind::Posted => cursor,
                EventKind::Edited { target } => target,
                _ => continue,
            };
            if targets.contains(&of) {
                event.html.clear();
                event.mentions.clear();
            }
        }
        for target in targets {
            self.deleted.insert(target);
            self.sent.remove(&target);
            self.reactions.remove(&target);
            if self.pinned == Some(target) {
                self.pinned = None;
                self.pin_body = None;
            }
        }
    }

    fn append_deleted(&mut self, actor: &str, target: u64) -> u64 {
        let new_event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_string(),
            kind: EventKind::Deleted { target },
            html: String::new(),
            mentions: Vec::new(),
        };
        self.log.append(new_event)
    }

    /// Add (`on`) or take back the actor's `reaction` on the message posted at `target` (task T341a). Checks, in order: a
    /// non-member is `Room(NotMember)`; a member who cannot post (a Guest) is `NotAllowed`; a code outside
    /// `push::REACTIONS` is `BadReaction`; the target must be a live `Posted` event (`NoSuchMessage`); a message has at most
    /// `reaction::MAX_KINDS` different reactions (`TooManyReactions`). Appends
    /// `Reacted { target, reaction, on }` even when it changes nothing (adding a reaction twice), so every request is
    /// answered with an event of its own.
    pub fn react(&mut self, actor: &str, target: u64, reaction: Reaction, on: bool) -> Result<u64, ServiceError> {
        self.check_reaction_access(actor, reaction)?;
        self.find_posted(target).ok_or(ServiceError::NoSuchMessage)?;
        self.check_kinds(target, reaction, on)?;
        Ok(self.append_reaction(actor, target, reaction, on))
    }

    /// The durable caller resolved the optional live target from the complete current-message projection (T345).
    pub(crate) fn react_validated(&mut self, actor: &str, target: Option<u64>, reaction: Reaction, on: bool) -> Result<u64, ServiceError> {
        self.check_reaction_access(actor, reaction)?;
        let target = target.ok_or(ServiceError::NoSuchMessage)?;
        self.check_kinds(target, reaction, on)?;
        Ok(self.append_reaction(actor, target, reaction, on))
    }

    fn check_kinds(&self, target: u64, reaction: Reaction, on: bool) -> Result<(), ServiceError> {
        let full = self.reactions.get(&target).is_some_and(|kinds| kinds.len() >= MAX_KINDS && !kinds.contains_key(&reaction));
        if on && full { Err(ServiceError::TooManyReactions) } else { Ok(()) }
    }

    fn check_reaction_access(&self, actor: &str, reaction: Reaction) -> Result<(), ServiceError> {
        if self.room.role(actor).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        if !self.room.can_post(actor) || self.is_read_only() {
            return Err(ServiceError::NotAllowed);
        }
        if !reaction.is_valid() {
            return Err(ServiceError::BadReaction);
        }
        Ok(())
    }

    fn append_reaction(&mut self, actor: &str, target: u64, reaction: Reaction, on: bool) -> u64 {
        let people = self.reactions.entry(target).or_default();
        if on {
            people.entry(reaction).or_default().insert(actor.to_string());
        } else if let Some(who) = people.get_mut(&reaction) {
            who.remove(actor);
            if who.is_empty() {
                people.remove(&reaction);
            }
        }
        if people.is_empty() {
            self.reactions.remove(&target);
        }
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_string(),
            kind: EventKind::Reacted { target, reaction, on },
            html: String::new(),
            mentions: Vec::new(),
        };
        self.log.append(event)
    }

    /// Append a call's history line by `actor` (task T360a1), rendered from `text`. The call rules are the caller's
    /// (`calls`); a history line never counts as unread.
    pub fn call_line(&mut self, actor: &str, call: u64, ended: bool, text: &str) -> u64 {
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_string(),
            kind: EventKind::CallLine { call, ended },
            html: render(text),
            mentions: Vec::new(),
        };
        self.log.append(event)
    }

    /// Append the line by `actor` that says this room continues the archive room `archive` (task T352), rendered from
    /// `text`, which the caller builds. Like a call's history line, it never counts as unread.
    pub fn continued_line(&mut self, actor: &str, archive: &str, text: &str) -> u64 {
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_string(),
            kind: EventKind::Continued { archive: archive.to_owned() },
            html: render(text),
            mentions: Vec::new(),
        };
        self.log.append(event)
    }

    /// Append a line by `actor` that says what changed about the room itself (task T319c): `text`, which the caller
    /// builds, as plain words. Like the line for a change to who is in the room, it never counts as unread.
    pub(crate) fn room_line(&mut self, actor: &str, text: &str) -> u64 {
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_owned(),
            kind: EventKind::RoomLine,
            html: crate::render::escape_html(text),
            mentions: Vec::new(),
        };
        self.log.append(event)
    }

    /// Append a meeting's system line by `actor` (task T370a), rendered from `text`, which the caller builds from the
    /// meeting record. Like a call line it never counts as unread.
    pub fn meeting_line(&mut self, actor: &str, meeting: u64, change: crewcraft_proto::meeting::MeetingChange, version: u64, text: &str) -> u64 {
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_string(),
            kind: EventKind::MeetingLine { meeting, change, version },
            html: render(text),
            mentions: Vec::new(),
        };
        self.log.append(event)
    }

    /// Whether `actor` may make `change` to `person` by the roles' rules (`room::Room`), changing nothing (task T319a).
    pub(crate) fn may_change_member(&self, actor: &str, person: &str, change: MemberChange) -> Result<(), RoomError> {
        match change {
            MemberChange::Add => self.room.may_add(actor, person, Role::Member),
            MemberChange::Remove => self.room.may_remove(actor, person),
            MemberChange::MakeMember => self.room.may_set_role(actor, person, Role::Member),
            MemberChange::MakeAdmin => self.room.may_set_role(actor, person, Role::Admin),
            MemberChange::MakeOwner => self.room.may_set_role(actor, person, Role::Owner),
            // Who may, and in which rooms, is `members`'s to say. Of a service it can be said whatever its role, and before it is
            // in the room.
            MemberChange::AllowPosts | MemberChange::StopPosts if crewcraft_proto::service::name_of(person).is_some() => Ok(()),
            // Only a member needs it, and a guest never posts.
            MemberChange::AllowPosts | MemberChange::StopPosts => match self.room.role(person) {
                Some(Role::Member) => Ok(()),
                Some(_) => Err(RoomError::Forbidden),
                None => Err(RoomError::NotMember),
            },
        }
    }

    /// Make `change` to `person` as `actor`, by the roles' rules, and append the one line that says so, whose words are
    /// `text` (task T319a). Unlike `add_member` and `remove_member` this makes no `Joined` or `Left` event: the line is
    /// the change's only event, so the room's cursor moves by one. Someone added is shown the room again if they had
    /// hidden it. A line never counts as unread. The line is by `by`, who is `actor` but when an administrator of the server
    /// makes the change (task T574).
    pub(crate) fn change_member(&mut self, actor: &str, by: &str, person: &str, change: MemberChange, text: &str) -> Result<u64, ServiceError> {
        self.may_change_member(actor, person, change).map_err(ServiceError::Room)?;
        let done = match change {
            MemberChange::Add => self.room.add(actor, person, Role::Member),
            MemberChange::Remove => self.room.remove(actor, person),
            MemberChange::MakeMember => self.room.set_role(actor, person, Role::Member),
            MemberChange::MakeAdmin => self.room.set_role(actor, person, Role::Admin),
            MemberChange::MakeOwner => self.room.set_role(actor, person, Role::Owner),
            MemberChange::AllowPosts if crewcraft_proto::service::name_of(person).is_some() => {
                self.only_suggest.remove(person);
                Ok(())
            }
            MemberChange::StopPosts if crewcraft_proto::service::name_of(person).is_some() => {
                self.only_suggest.insert(person.to_owned());
                Ok(())
            }
            MemberChange::AllowPosts => {
                self.posters.insert(person.to_owned());
                Ok(())
            }
            MemberChange::StopPosts => {
                self.posters.remove(person);
                Ok(())
            }
        };
        done.map_err(ServiceError::Room)?;
        let event = Event {
            cursor: self.log.head() + 1,
            actor: by.to_owned(),
            kind: EventKind::RoomLine,
            html: crate::render::escape_html(text),
            mentions: Vec::new(),
        };
        let cursor = self.log.append(event);
        match change {
            MemberChange::Add => {
                self.joined.insert(person.to_owned(), cursor);
                self.set_room_setting(person, RoomSetting::Hidden, false)?;
            }
            MemberChange::Remove => {
                self.joined.remove(person);
                self.posters.remove(person);
            }
            // Whoever stops being an admin is a member like the others.
            MemberChange::MakeMember | MemberChange::MakeAdmin | MemberChange::MakeOwner => {
                self.posters.remove(person);
            }
            MemberChange::AllowPosts | MemberChange::StopPosts => {}
        }
        Ok(cursor)
    }

    /// Give this channel the `people` of its team (task T533): whoever is not among them is out of it, but for service
    /// accounts. The room says nothing of it, as the team's General room does. Someone new to it joins at its head, and is
    /// shown it if they had hidden it.
    pub(crate) fn copy_people(&mut self, people: &BTreeMap<String, Role>) {
        self.room.copy(people, |member| crate::service::name_of(member).is_some());
        self.joined.retain(|person, _| self.room.role(person).is_some());
        self.posters.retain(|person| self.room.role(person) == Some(Role::Member));
        let head = self.log.head();
        for person in people.keys().filter(|person| !self.joined.contains_key(*person)).cloned().collect::<Vec<_>>() {
            if let Some((settings, revision)) = self.settings.get_mut(&person) {
                let shown = settings.with(RoomSetting::Hidden, false);
                *revision = revision.saturating_add(u64::from(shown != *settings));
                *settings = shown;
            }
            self.joined.insert(person, head);
        }
    }

    /// Who reacted to the message at `target` (task T341a); empty when no one has.
    pub fn reactions(&self, target: u64) -> Reactions {
        self.reactions.get(&target).cloned().unwrap_or_default()
    }

    /// Borrow individual sorted reaction edges so bounded recovery never clones an unbounded reactor set (T345).
    pub(crate) fn reaction_edges(&self, target: u64) -> impl Iterator<Item = (Reaction, &str)> {
        self.reactions
            .get(&target)
            .into_iter()
            .flat_map(|reactions| reactions.iter())
            .flat_map(|(code, people)| people.iter().map(move |person| (*code, person.as_str())))
    }

    /// Replace the room's pin, or clear it only when it still points at `target` (task T343).
    pub fn pin(&mut self, actor: &str, target: u64, on: bool) -> Result<u64, ServiceError> {
        self.check_pin_access(actor)?;
        if on {
            self.find_posted(target).ok_or(ServiceError::NoSuchMessage)?;
            self.pin_body = self.message_content(target);
        }
        Ok(self.set_pin(actor, target, on))
    }

    /// For a durable caller that checked the live target against its full-history current-message projection.
    pub(crate) fn pin_validated(&mut self, actor: &str, target: u64, on: bool) -> Result<u64, ServiceError> {
        self.check_pin_access(actor)?;
        if on {
            self.pin_body = self.message_content(target);
        }
        Ok(self.set_pin(actor, target, on))
    }

    pub(crate) fn check_pin_access(&self, actor: &str) -> Result<(), ServiceError> {
        if self.room.role(actor).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        // What stands at the top of a room is for those who start its posts (T521).
        self.may_post(actor)
    }

    fn set_pin(&mut self, actor: &str, target: u64, on: bool) -> u64 {
        if on {
            self.pinned = Some(target);
        } else if self.pinned == Some(target) {
            self.pinned = None;
            self.pin_body = None;
        }
        let event = Event {
            cursor: self.log.head() + 1,
            actor: actor.to_owned(),
            kind: EventKind::Pinned { target: self.pinned.unwrap_or(0) },
            html: String::new(),
            mentions: Vec::new(),
        };
        self.log.append(event)
    }

    /// The current pinned message, independently of the bounded room event log.
    pub fn pinned(&self) -> Option<u64> {
        self.pinned
    }

    /// The pinned body for a memory-only connection; durable connections use their full-history projection.
    pub(crate) fn pinned_content(&self) -> Option<(u64, String, String, bool)> {
        let target = self.pinned?;
        let (author, html, edited) = self.pin_body.as_ref()?;
        Some((target, author.clone(), html.clone(), *edited))
    }

    fn message_content(&self, target: u64) -> Option<(String, String, bool)> {
        let post = self.find_posted(target)?;
        let mut html = post.html;
        let mut edited = false;
        for (_, event) in self.all_events() {
            if matches!(event.kind, EventKind::Edited { target: at } if at == target) {
                html = event.html;
                edited = true;
            }
        }
        Some((post.actor, html, edited))
    }

    /// Whether this cursor was redacted, including an imported deletion (task T343).
    pub(crate) fn is_deleted(&self, target: u64) -> bool {
        self.deleted.contains(&target)
    }

    /// The numbers of the messages that were deleted, the oldest first (task T576).
    pub(crate) fn deleted_messages(&self) -> Vec<u64> {
        let mut deleted: Vec<u64> = self.deleted.iter().copied().collect();
        deleted.sort_unstable();
        deleted
    }

    /// The events after `cursor` (as `EventLog::since`), for members only (`Room(NotMember)` otherwise).
    pub fn sync(&self, user: &str, cursor: u64) -> Result<Since<Event>, ServiceError> {
        if self.room.role(user).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        Ok(self.log.since(cursor))
    }

    /// Move the member's read marker (as `ReadMarkers::mark_read`); `Room(NotMember)` for a non-member.
    pub fn mark_read(&mut self, user: &str, cursor: u64) -> Result<bool, ServiceError> {
        if self.room.role(user).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        let moved = self.markers.mark_read(user, ROOM_ID, cursor);
        if moved {
            self.markers.has_seen(user, ROOM_ID, self.log.head());
        }
        Ok(moved)
    }

    /// How far `user` has ever read here (task T485).
    pub(crate) fn seen(&self, user: &str) -> u64 {
        self.markers.seen(user, ROOM_ID)
    }

    /// The asking member's read position and personal revision (task T344).
    pub fn read_position(&self, user: &str) -> Result<(u64, u64), ServiceError> {
        if self.room.role(user).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        Ok((self.markers.last_read(user, ROOM_ID), self.markers.revision(user, ROOM_ID)))
    }

    /// Move just before the selected live message, or the newest live message by someone else for target zero.
    pub fn mark_unread(&mut self, user: &str, target: u64) -> Result<u64, ServiceError> {
        self.read_position(user)?;
        let target = if target == 0 {
            self.all_events()
                .into_iter()
                .filter(|(cursor, event)| matches!(event.kind, EventKind::Posted) && event.actor != user && !self.deleted.contains(cursor))
                .map(|(cursor, _)| cursor)
                .max()
        } else {
            self.find_posted(target).ok_or(ServiceError::NoSuchMessage)?;
            Some(target)
        };
        if let Some(target) = target {
            self.mark_unread_validated(user, target)?;
        }
        Ok(self.markers.last_read(user, ROOM_ID))
    }

    /// The durable caller has checked this nonzero target in its full current-message projection.
    pub(crate) fn mark_unread_validated(&mut self, user: &str, target: u64) -> Result<bool, ServiceError> {
        self.read_position(user)?;
        let cursor = target.checked_sub(1).ok_or(ServiceError::NoSuchMessage)?;
        Ok(self.markers.mark_unread(user, ROOM_ID, cursor))
    }

    /// The member's own settings for this room and their revision, zero before the first change (task T346).
    /// `Room(NotMember)` for anyone else, so nobody can read another person's settings.
    pub fn room_settings(&self, user: &str) -> Result<(RoomSettings, u64), ServiceError> {
        if self.room.role(user).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        Ok(self.settings.get(user).copied().unwrap_or_default())
    }

    /// Turn one of the member's own settings on or off (task T346); returns whether it changed. The revision moves only
    /// on a change. Personal settings change no room event and are accepted in archive rooms too.
    pub fn set_room_setting(&mut self, user: &str, setting: RoomSetting, on: bool) -> Result<bool, ServiceError> {
        let (settings, revision) = self.room_settings(user)?;
        let chosen = settings.with(setting, on);
        if chosen == settings {
            return Ok(false);
        }
        self.settings.insert(user.to_owned(), (chosen, revision.saturating_add(1)));
        Ok(true)
    }

    /// How many `Posted` events still held, not deleted, after the member's read marker, were posted by someone else.
    /// Edits, deletions and membership events never count. `Room(NotMember)` for a non-member.
    pub fn unread(&self, user: &str) -> Result<usize, ServiceError> {
        if self.room.role(user).is_none() {
            return Err(ServiceError::Room(RoomError::NotMember));
        }
        // An archive room never counts towards unread totals (task T350a).
        if self.is_read_only() {
            return Ok(0);
        }
        let all = self.all_events();
        let mut owned: Vec<(u64, String)> = Vec::new();
        for (c, e) in all {
            if matches!(e.kind, EventKind::Posted) && !self.deleted.contains(&c) {
                owned.push((c, e.actor));
            }
        }
        let refs: Vec<(u64, &str)> = owned.iter().map(|(c, a)| (*c, a.as_str())).collect();
        Ok(self.markers.unread(user, ROOM_ID, &refs))
    }

    /// The newest cursor (0 before the first event).
    pub fn head(&self) -> u64 {
        self.log.head()
    }

    /// The user's role in the room; `None` for a non-member.
    pub fn role(&self, user: &str) -> Option<Role> {
        self.room.role(user)
    }

    /// Every member and role, sorted by name (as `Room::members`).
    pub fn members(&self) -> Vec<(String, Role)> {
        self.room.members()
    }

    /// The current membership instance, retained across event eviction and reconstructed by journal replay.
    pub(crate) fn joined_at(&self, user: &str) -> Option<u64> {
        self.joined.get(user).copied()
    }

    /// `text` as a message stores it, or why no message may have it.
    pub(crate) fn check_text(text: &str) -> Result<String, ServiceError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::EmptyText);
        }
        if trimmed.chars().count() > MAX_TEXT_CHARS {
            return Err(ServiceError::TooLong);
        }
        Ok(trimmed.to_string())
    }

    fn find_posted(&self, target: u64) -> Option<Event> {
        if self.deleted.contains(&target) {
            return None;
        }
        let all = self.all_events();
        all.into_iter().find(|(c, e)| *c == target && e.kind == EventKind::Posted).map(|(_, e)| e)
    }

    fn all_events(&self) -> Vec<(u64, Event)> {
        match self.log.since(0) {
            Since::Events(e) => e,
            Since::Gap { oldest } => match self.log.since(oldest.saturating_sub(1)) {
                Since::Events(e) => e,
                Since::Gap { .. } => Vec::new(),
            },
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod pins_saved_tests {
    use super::*;

    #[test]
    fn current_join_instance_survives_tail_eviction_and_does_not_revive_a_missed_call() {
        let mut room = RoomService::new("owner", 2);
        let call_start = room.call_line("owner", 1, false, "started a call");
        let late = room.add_member("owner", "late", Role::Member).unwrap();
        room.post("owner", "later").unwrap();
        room.post("owner", "latest").unwrap();
        assert!(matches!(room.sync("late", 0), Ok(Since::Gap { .. })));
        assert_eq!(room.joined_at("owner"), Some(0));
        assert_eq!(room.joined_at("late"), Some(late));
        assert!(room.joined_at("late").is_some_and(|joined| joined > call_start));
        room.remove_member("owner", "late").unwrap();
        assert_eq!(room.joined_at("late"), None);
        let rejoined = room.add_member("owner", "late", Role::Member).unwrap();
        room.post("owner", "after rejoin").unwrap();
        room.post("owner", "after eviction").unwrap();
        assert!(room.joined_at("late").is_some_and(|joined| joined == rejoined && joined > late && joined > call_start));
    }

    #[test]
    fn validated_old_reactions_keep_guest_read_only_and_bad_code_refusals() {
        let mut room = RoomService::new("owner", 2);
        let old = room.post("owner", "old").unwrap();
        room.add_member("owner", "member", Role::Member).unwrap();
        room.add_member("owner", "guest", Role::Guest).unwrap();
        assert_eq!(room.react("member", old, 1.into(), true), Err(ServiceError::NoSuchMessage));
        room.react_validated("member", Some(old), 1.into(), true).unwrap();
        assert!(room.reactions(old).get(&1.into()).is_some_and(|people| people.contains("member")));
        assert_eq!(room.react_validated("outsider", None, 0.into(), true), Err(ServiceError::Room(RoomError::NotMember)));
        assert_eq!(room.react_validated("guest", None, 0.into(), true), Err(ServiceError::NotAllowed));
        assert_eq!(room.react_validated("member", None, 0.into(), true), Err(ServiceError::BadReaction));
        assert_eq!(room.react_validated("member", None, 1.into(), true), Err(ServiceError::NoSuchMessage));
        room.set_read_only();
        assert_eq!(room.react_validated("member", Some(old), 1.into(), false), Err(ServiceError::NotAllowed));
        assert!(room.reactions(old).get(&1.into()).is_some_and(|people| people.contains("member")));
    }

    #[test]
    fn stale_unpin_and_deleted_targets_cannot_replace_a_newer_pin() {
        let mut room = RoomService::new("owner", 8);
        let first = room.post("owner", "first").unwrap();
        let second = room.post("owner", "second").unwrap();
        room.pin("owner", first, true).unwrap();
        room.pin("owner", second, true).unwrap();
        room.delete("owner", first).unwrap();
        room.pin("owner", first, false).unwrap();
        assert_eq!(room.pinned(), Some(second));
        assert_eq!(room.pin("owner", first, true), Err(ServiceError::NoSuchMessage));
        assert_eq!(room.pinned(), Some(second));
        room.delete("owner", second).unwrap();
        assert_eq!(room.pinned(), None);
        assert_eq!(room.pinned_content(), None);
    }

    #[test]
    fn an_old_pin_keeps_current_text_and_validated_operations_keep_authorization() {
        let mut room = RoomService::new("owner", 2);
        room.add_member("owner", "member", Role::Member).unwrap();
        let old = room.post("owner", "old text").unwrap();
        room.pin("owner", old, true).unwrap();
        room.post("owner", "a later post").unwrap();
        room.post("owner", "another later post").unwrap();
        assert!(matches!(room.sync("owner", 0).unwrap(), Since::Gap { .. }));
        assert_eq!(room.pinned(), Some(old));
        assert_eq!(room.edit_validated("member", old, "owner", "forged"), Err(ServiceError::NotAllowed));
        assert_eq!(room.delete_validated("member", old, "owner"), Err(ServiceError::NotAllowed));
        room.edit_validated("owner", old, "owner", "current text").unwrap();
        let (target, author, html, edited) = room.pinned_content().unwrap();
        assert_eq!((target, author, edited), (old, "owner".to_owned(), true));
        assert!(html.contains("current text"));
        room.delete_validated("owner", old, "owner").unwrap();
        assert_eq!(room.pinned(), None);
    }

    #[test]
    fn many_messages_that_go_push_out_none_that_is_new() {
        let mut room = RoomService::new("owner", 6);
        let old: Vec<u64> = (0..8).map(|n| room.post("owner", &format!("old {n}")).unwrap()).collect();
        let new = [room.post("owner", "new").unwrap(), room.post("owner", "newer").unwrap()];
        let told = old.iter().filter(|cursor| **cursor >= room.oldest_held()).count();
        assert!((1..old.len()).contains(&told));
        let first = room.take_out(&old, told);
        assert_eq!(first, new[1] + 1);
        assert_eq!(room.head(), new[1] + told as u64);
        assert!(new.iter().all(|cursor| room.find_posted(*cursor).is_some()));
        assert!(old.iter().all(|cursor| room.is_deleted(*cursor)));
    }
}
