//! Many rooms on one server: creating and finding rooms, one message rate limit per user across all rooms, and who in
//! a room is online. Composed from `room_service` (T120), `room_name` (T106), `rate_limit` (T102) and `presence`
//! (T108). Task T122.

use std::collections::HashMap;

use crate::presence::Presence;
use crate::rate_limit::Limiter;
use crate::room::Role;
use crate::room::RoomError;
use crate::room_name::{self, NameError};
use crate::room_service::{RoomService, ServiceError};
use crewcraft_proto::reaction::Reaction;
use crewcraft_proto::room_settings::RoomSetting;

/// Events each room's log keeps.
pub const ROOM_LOG_CAPACITY: usize = 10_000;
/// Each user's message bucket: `POST_BURST` tokens, refilled at `POST_PER_SEC` a second (`rate_limit::Limiter`). One
/// bucket per user, shared by `post` and `edit` in every room.
pub const POST_BURST: u32 = 20;
pub const POST_PER_SEC: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInfo {
    pub slug: String,
    /// The cleaned display name.
    pub name: String,
    /// The asking user's role in the room.
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerError {
    /// `room_name::validate` refused the name.
    BadName(NameError),
    /// No room has this slug.
    NoSuchRoom,
    /// The user's message bucket is empty; the room is unchanged.
    RateLimited,
    /// What the change was made from is no longer what there is (task T447).
    Changed,
    /// The room refused it (passed through from `RoomService`).
    Service(ServiceError),
}

pub struct Server {
    rooms: HashMap<String, RoomService>,
    room_names: HashMap<String, String>,
    limiter: Limiter<String>,
    presence: Presence,
    /// When each person made their group rooms of the last day (task T317, `new_room`).
    pub(crate) rooms_made: HashMap<String, Vec<u64>>,
    /// Which room each two people have (task T318, `direct`).
    pub(crate) directs: crate::direct::Directs,
    /// By room, the people someone else took out of it who have not been put back since (task T319a, `members`).
    pub(crate) taken_out: HashMap<String, std::collections::BTreeSet<String>>,
    /// The topic of each room that has one (task T319c, `room_details`).
    room_topics: HashMap<String, String>,
    /// Each person's sections of their room list, with their revision (task T447, `sections`).
    pub(crate) sections: HashMap<String, (u64, Vec<crewcraft_proto::sections::Section>)>,
    /// What each person shows of themself (task T481, `status`).
    pub(crate) statuses: crate::status::Statuses,
    /// What is known of each person (task T560, `directory`).
    pub(crate) cards: crate::directory::Cards,
    /// Whose profile picture is which (task T561, `pictures`).
    pub(crate) pictures: crate::pictures::Pictures,
    /// The server's stickers (task T641).
    pub(crate) stickers: crate::stickers::Stickers,
    /// The tabs of every room (task T645).
    pub(crate) tabs: crate::tabs::Tabs,
    /// Who writes a message now, and where (task T483, `writing`).
    pub(crate) writers: crate::writing::Writers,
    /// Who shows nobody what they read (task T485, `receipts`).
    pub(crate) receipts_off: std::collections::BTreeSet<String>,
    /// The polls of every room (task T488).
    pub(crate) polls: crate::polls::Polls,
    /// The messages to be sent later (task T487).
    pub(crate) later: crate::later::Later,
    /// The messages reported to the moderators (task T486).
    pub(crate) reports: crate::reports::Open,
    /// The named groups of people (task T520). Every room has the same, to know whom a message there mentions.
    groups: std::sync::Arc<crewcraft_proto::mention::Groups>,
    /// Which rooms are channels of which team (task T533, `teams`).
    pub(crate) teams: crate::teams::Teams,
}

impl Server {
    /// Whether `other` has the same rooms with the same events, reports and waiting messages (task T578).
    pub(crate) fn says_the_same(&self, other: &Self) -> bool {
        self.rooms == other.rooms
            && self.room_names == other.room_names
            && self.room_topics == other.room_topics
            && self.reports == other.reports
            && self.later.says_the_same(&other.later)
    }
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    /// A server with no rooms.
    pub fn new() -> Self {
        Self {
            rooms: HashMap::new(),
            room_names: HashMap::new(),
            limiter: Limiter::new(POST_BURST, POST_PER_SEC),
            presence: Presence::new(),
            rooms_made: HashMap::new(),
            directs: crate::direct::Directs::default(),
            taken_out: HashMap::new(),
            room_topics: HashMap::new(),
            sections: HashMap::new(),
            statuses: Default::default(),
            cards: Default::default(),
            pictures: Default::default(),
            stickers: Default::default(),
            tabs: Default::default(),
            writers: Default::default(),
            receipts_off: Default::default(),
            reports: Default::default(),
            later: Default::default(),
            polls: Default::default(),
            groups: Default::default(),
            teams: Default::default(),
        }
    }

    /// Create a room named `name`, owned by `owner`, with a log of `ROOM_LOG_CAPACITY`. The name is cleaned by
    /// `room_name::validate` (`BadName` if refused). The slug is `room_name::slug` of the cleaned name; when a room
    /// already has that slug, `-2` is appended, else `-3`, and so on: the first one free (the suffix may take a slug past
    /// 48 characters). Returns the slug.
    pub fn create_room(&mut self, owner: &str, name: &str) -> Result<String, ServerError> {
        let cleaned = room_name::validate(name).map_err(ServerError::BadName)?;
        let slug = self.free_slug(&room_name::slug(&cleaned));
        self.insert_room(&slug, owner, cleaned);
        Ok(slug)
    }

    /// `base`, or the first of `base-2`, `base-3` and so on that no room has.
    pub(crate) fn free_slug(&self, base: &str) -> String {
        room_name::first_free(base, |slug| self.rooms.contains_key(slug))
    }

    /// `create_room` with the slug given, which must be free (`NoSuchRoom` otherwise; task T318).
    pub(crate) fn create_room_as(&mut self, slug: &str, owner: &str, name: &str) -> Result<(), ServerError> {
        let cleaned = room_name::validate(name).map_err(ServerError::BadName)?;
        if self.rooms.contains_key(slug) {
            return Err(ServerError::NoSuchRoom);
        }
        self.insert_room(slug, owner, cleaned);
        Ok(())
    }

    fn insert_room(&mut self, slug: &str, owner: &str, name: String) {
        let mut room = RoomService::new(owner, ROOM_LOG_CAPACITY);
        room.set_groups(self.groups.clone());
        self.rooms.insert(slug.to_owned(), room);
        self.room_names.insert(slug.to_owned(), name);
    }

    /// The named groups of people (task T520).
    pub fn groups(&self) -> &crewcraft_proto::mention::Groups {
        &self.groups
    }

    /// Put `person` in the group `name`, or take them out (task T520, `people_groups`).
    pub(crate) fn change_group(&mut self, name: &str, person: &str, on: bool) {
        crate::people_groups::apply(std::sync::Arc::make_mut(&mut self.groups), name, person, on);
        for room in self.rooms.values_mut() {
            room.set_groups(self.groups.clone());
        }
    }

    /// Create an archive room named `name` (task T350a): owned by `ARCHIVE_OWNER`, which no account can be, and
    /// read-only from the start (`RoomService::set_read_only`). Named and slugged as `create_room`.
    pub fn create_archive_room(&mut self, name: &str) -> Result<String, ServerError> {
        let slug = self.create_room(crate::import::ARCHIVE_OWNER, name)?;
        if let Some(service) = self.rooms.get_mut(&slug) {
            service.set_read_only();
        }
        Ok(slug)
    }

    /// `RoomService::call_line` in the room (task T360a1). `NoSuchRoom` first.
    pub fn call_line(&mut self, slug: &str, actor: &str, call: u64, ended: bool, text: &str) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        Ok(service.call_line(actor, call, ended, text))
    }

    /// `RoomService::continued_line` in the room (task T352). `NoSuchRoom` first.
    pub fn continued_line(&mut self, slug: &str, actor: &str, archive: &str, text: &str) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        Ok(service.continued_line(actor, archive, text))
    }

    /// The cleaned display name of the room with this slug, if there is one (task T352).
    pub fn room_name(&self, slug: &str) -> Option<&str> {
        self.room_names.get(slug).map(String::as_str)
    }

    /// `RoomService::meeting_line` in the room (task T370a). `NoSuchRoom` first.
    pub fn meeting_line(
        &mut self,
        slug: &str,
        actor: &str,
        meeting: u64,
        change: crewcraft_proto::meeting::MeetingChange,
        version: u64,
        text: &str,
    ) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        Ok(service.meeting_line(actor, meeting, change, version, text))
    }

    /// `RoomService::import_post` in the room (task T350a). `NoSuchRoom` first; no rate limit.
    pub fn import_post(&mut self, slug: &str, author: &str, text: &str, deleted: bool) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.import_post(author, text, deleted).map_err(ServerError::Service)
    }

    /// `RoomService::import_edit` in the room (task T350a).
    pub(crate) fn import_edit(&mut self, slug: &str, target: u64, author: &str, text: &str) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.import_edit(target, author, text).map_err(ServerError::Service)
    }

    /// `RoomService::import_delete` in the room, by `ARCHIVE_OWNER` (task T350a).
    pub(crate) fn import_delete(&mut self, slug: &str, target: u64) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.import_delete(crate::import::ARCHIVE_OWNER, target).map_err(ServerError::Service)
    }

    /// `RoomService::import_react` in the room (task T350g).
    pub(crate) fn import_react(&mut self, slug: &str, person: &str, target: u64, reaction: Reaction, on: bool) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.import_react(person, target, reaction, on).map_err(ServerError::Service)
    }

    pub fn room_count(&self) -> usize {
        self.rooms.len()
    }

    /// The room with this slug, for reads (`sync`, `unread`, `head`); `NoSuchRoom` if none.
    pub fn room(&self, slug: &str) -> Result<&RoomService, ServerError> {
        self.rooms.get(slug).ok_or(ServerError::NoSuchRoom)
    }

    /// Every room there is, in no order (task T495).
    pub(crate) fn every_room(&self) -> impl Iterator<Item = (&str, &RoomService)> {
        self.rooms.iter().map(|(slug, room)| (slug.as_str(), room))
    }

    /// The rooms `user` is a member of, sorted by slug.
    pub fn rooms_of(&self, user: &str) -> Vec<RoomInfo> {
        let mut result: Vec<RoomInfo> = Vec::new();
        for (slug, service) in &self.rooms {
            if let Some(role) = service.role(user) {
                result.push(RoomInfo { slug: slug.clone(), name: self.room_names[slug].clone(), role });
            }
        }
        result.sort_by(|a, b| a.slug.cmp(&b.slug));
        result
    }

    /// `RoomService::add_member` in the room. `NoSuchRoom` first. No rate limit.
    pub fn add_member(&mut self, slug: &str, actor: &str, user: &str, role: Role) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        let cursor = service.add_member(actor, user, role).map_err(ServerError::Service)?;
        crate::members::put_back(&mut self.taken_out, slug, user);
        crate::teams::follow(self, slug);
        Ok(cursor)
    }

    /// Give the room the `people` of its team (task T533).
    pub(crate) fn copy_people(&mut self, slug: &str, people: &std::collections::BTreeMap<String, Role>) {
        if let Some(room) = self.rooms.get_mut(slug) {
            room.copy_people(people);
        }
    }

    /// `RoomService::away_with_team` for the room (task T538), if there is one.
    pub(crate) fn away_with_team(&mut self, slug: &str, away: bool) {
        if let Some(room) = self.rooms.get_mut(slug) {
            room.away_with_team(away);
        }
    }

    /// `RoomService::change_member` in the room (task T319a). `NoSuchRoom` first. No rate limit: `take_token` is the
    /// caller's to ask.
    pub(crate) fn change_member(
        &mut self,
        slug: &str,
        (actor, by): (&str, &str),
        person: &str,
        change: crewcraft_proto::members::MemberChange,
        text: &str,
    ) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        let cursor = service.change_member(actor, by, person, change, text).map_err(ServerError::Service)?;
        crate::teams::follow(self, slug);
        Ok(cursor)
    }

    /// Append a line by `actor` to the room `slug`, whose words are `text`, and return its cursor (task T622a).
    pub(crate) fn room_line(&mut self, slug: &str, actor: &str, text: &str) -> Result<u64, ServerError> {
        Ok(self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.room_line(actor, text))
    }

    /// Give the room `slug` the name or the topic `text` (an empty topic: none), and append `line` by `actor`, which
    /// says so (task T319c). `NoSuchRoom` first. No other check and no rate limit: they are `room_details`'s.
    pub(crate) fn describe_room(
        &mut self,
        slug: &str,
        what: crewcraft_proto::room_details::Detail,
        text: &str,
        actor: &str,
        line: &str,
    ) -> Result<u64, ServerError> {
        use crewcraft_proto::room_details::Detail;
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        let cursor = service.room_line(actor, line);
        match what {
            Detail::Name => {
                self.room_names.insert(slug.to_owned(), text.to_owned());
            }
            Detail::Archived => service.put_away(!text.is_empty()),
            Detail::Posting => {
                service.set_posting(crewcraft_proto::posting::Posting::from_text(text).ok_or(ServerError::Service(ServiceError::NotAllowed))?)
            }
            Detail::Topic if text.is_empty() => {
                self.room_topics.remove(slug);
            }
            Detail::Topic => {
                self.room_topics.insert(slug.to_owned(), text.to_owned());
            }
        }
        Ok(cursor)
    }

    /// The topic of the room with this slug; empty when it has none, or there is no such room (task T319c).
    pub fn room_topic(&self, slug: &str) -> &str {
        self.room_topics.get(slug).map_or("", String::as_str)
    }

    /// Take one token from `user`'s message bucket at `now_ms`; false when it is empty.
    pub(crate) fn take_token(&mut self, user: &str, now_ms: u64) -> bool {
        self.limiter.check(&user.to_owned(), now_ms)
    }

    /// `RoomService::remove_member` in the room. `NoSuchRoom` first. No rate limit.
    pub fn remove_member(&mut self, slug: &str, actor: &str, user: &str) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        let cursor = service.remove_member(actor, user).map_err(ServerError::Service)?;
        crate::teams::follow(self, slug);
        Ok(cursor)
    }

    /// Whether `author` has a post left in their rate limit at `now_ms`. Takes nothing from it.
    pub(crate) fn may_post_now(&self, author: &str, now_ms: u64) -> bool {
        self.limiter.ready(&author.to_owned(), now_ms)
    }

    /// `Ok` when `user` is a member of the room. A missing room is `NoSuchRoom`; a room `user` is not in is
    /// `Service(Room(NotMember))`, which the wire answers exactly like `NoSuchRoom`. Checked before any rate-limit
    /// token is taken, so the limiter cannot be used to learn that a room exists.
    fn require_member(&self, slug: &str, user: &str) -> Result<(), ServerError> {
        let service = self.rooms.get(slug).ok_or(ServerError::NoSuchRoom)?;
        if service.members().iter().any(|(member, _)| member == user) {
            Ok(())
        } else {
            Err(ServerError::Service(ServiceError::Room(RoomError::NotMember)))
        }
    }

    /// Post in the room. Checks, in order: `NoSuchRoom`; membership (`Service(Room(NotMember))`, no token used);
    /// then one token is taken from `author`'s bucket at `now_ms` (`RateLimited` if there is none); then
    /// `RoomService::post`. A member's post the room refuses has still used its token.
    pub fn post(&mut self, slug: &str, author: &str, text: &str, now_ms: u64) -> Result<u64, ServerError> {
        self.write(slug, author, now_ms, |service| service.post(author, text))
    }

    /// As `post`, for `RoomService::reply` (task T521).
    pub(crate) fn reply(&mut self, slug: &str, author: &str, text: &str, now_ms: u64) -> Result<u64, ServerError> {
        self.write(slug, author, now_ms, |service| service.reply(author, text))
    }

    fn write(
        &mut self,
        slug: &str,
        author: &str,
        now_ms: u64,
        make: impl FnOnce(&mut RoomService) -> Result<u64, ServiceError>,
    ) -> Result<u64, ServerError> {
        self.require_member(slug, author)?;
        let key = author.to_string();
        if !self.limiter.check(&key, now_ms) {
            return Err(ServerError::RateLimited);
        }
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        let cursor = make(service).map_err(ServerError::Service)?;
        service.keep_sent(cursor, now_ms);
        Ok(cursor)
    }

    /// As `post`, for `RoomService::forward`, from the same bucket (task T440).
    pub(crate) fn forward(&mut self, slug: &str, author: &str, html: &str, now_ms: u64) -> Result<u64, ServerError> {
        self.require_member(slug, author)?;
        if !self.limiter.check(&author.to_owned(), now_ms) {
            return Err(ServerError::RateLimited);
        }
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        let cursor = service.forward(author, html).map_err(ServerError::Service)?;
        service.keep_sent(cursor, now_ms);
        Ok(cursor)
    }

    /// As `post`, for `RoomService::edit`, from the same bucket.
    pub fn edit(&mut self, slug: &str, actor: &str, target: u64, text: &str, now_ms: u64) -> Result<u64, ServerError> {
        self.require_member(slug, actor)?;
        let key = actor.to_string();
        if !self.limiter.check(&key, now_ms) {
            return Err(ServerError::RateLimited);
        }
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.edit(actor, target, text).map_err(ServerError::Service)
    }

    /// Edit a live message whose author was read from the durable full-history projection.
    pub(crate) fn edit_validated(
        &mut self,
        slug: &str,
        actor: &str,
        target: u64,
        author: Option<&str>,
        text: &str,
        now_ms: u64,
    ) -> Result<u64, ServerError> {
        self.require_member(slug, actor)?;
        if !self.limiter.check(&actor.to_owned(), now_ms) {
            return Err(ServerError::RateLimited);
        }
        let author = author.ok_or(ServerError::Service(ServiceError::NoSuchMessage))?;
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.edit_validated(actor, target, author, text).map_err(ServerError::Service)
    }

    /// `RoomService::delete` in the room. `NoSuchRoom` first. No rate limit.
    /// `RoomService::react` in the room (task T341a), rate limited as `edit` is. `NoSuchRoom` first.
    pub fn react(&mut self, slug: &str, actor: &str, target: u64, reaction: Reaction, on: bool, now_ms: u64) -> Result<u64, ServerError> {
        self.require_member(slug, actor)?;
        if !self.limiter.check(&actor.to_string(), now_ms) {
            return Err(ServerError::RateLimited);
        }
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.react(actor, target, reaction, on).map_err(ServerError::Service)
    }

    /// Resolve a target from durable current state without changing reaction authorization or token ordering (T345).
    pub(crate) fn react_validated(
        &mut self,
        slug: &str,
        actor: &str,
        target: Option<u64>,
        reaction: Reaction,
        on: bool,
        now_ms: u64,
    ) -> Result<u64, ServerError> {
        self.require_member(slug, actor)?;
        if !self.limiter.check(&actor.to_string(), now_ms) {
            return Err(ServerError::RateLimited);
        }
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.react_validated(actor, target, reaction, on).map_err(ServerError::Service)
    }

    pub fn delete(&mut self, slug: &str, actor: &str, target: u64) -> Result<u64, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.delete(actor, target).map_err(ServerError::Service)
    }

    /// Delete a live message whose author was read from the durable full-history projection.
    pub(crate) fn delete_validated(&mut self, slug: &str, actor: &str, target: u64, author: &str) -> Result<u64, ServerError> {
        self.require_member(slug, actor)?;
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.delete_validated(actor, target, author).map_err(ServerError::Service)
    }

    /// A moderator deletes a message somebody reported (task T486). They need not be in the room.
    pub(crate) fn delete_reported(&mut self, slug: &str, moderator: &str, target: u64) -> Result<u64, ServerError> {
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.delete_reported(moderator, target).map_err(ServerError::Service)
    }

    /// `RoomService::take_out` in the room (task T577).
    pub(crate) fn take_out(&mut self, slug: &str, targets: &[u64], told: usize) -> Result<u64, ServerError> {
        Ok(self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.take_out(targets, told))
    }

    /// Change the room's pin, with the same membership and rate limit as an edit (task T343).
    pub fn pin(&mut self, slug: &str, actor: &str, target: u64, on: bool, now_ms: u64) -> Result<u64, ServerError> {
        self.require_member(slug, actor)?;
        if !self.limiter.check(&actor.to_owned(), now_ms) {
            return Err(ServerError::RateLimited);
        }
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.pin(actor, target, on).map_err(ServerError::Service)
    }

    /// The durable server has validated a live target using its full-history projection.
    pub(crate) fn pin_validated(&mut self, slug: &str, actor: &str, target: u64, on: bool, now_ms: u64) -> Result<u64, ServerError> {
        self.require_member(slug, actor)?;
        if !self.limiter.check(&actor.to_owned(), now_ms) {
            return Err(ServerError::RateLimited);
        }
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.pin_validated(actor, target, on).map_err(ServerError::Service)
    }

    /// `RoomService::mark_read` in the room. `NoSuchRoom` first.
    pub fn mark_read(&mut self, slug: &str, user: &str, cursor: u64) -> Result<bool, ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        service.mark_read(user, cursor).map_err(ServerError::Service)
    }

    /// The asking member marks a live message as unread (task T344). Personal metadata accepts read-only members.
    pub fn mark_unread(&mut self, slug: &str, user: &str, target: u64) -> Result<u64, ServerError> {
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.mark_unread(user, target).map_err(ServerError::Service)
    }

    /// The durable caller has resolved and checked this target using its complete current-message projection.
    pub(crate) fn mark_unread_validated(&mut self, slug: &str, user: &str, target: u64) -> Result<bool, ServerError> {
        self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?.mark_unread_validated(user, target).map_err(ServerError::Service)
    }

    /// Turn one of `user`'s own settings for the room on or off (task T346) and return their settings revision for it
    /// afterwards, and whether this changed anything (only a change is journalled).
    pub fn set_room_setting(&mut self, slug: &str, user: &str, setting: RoomSetting, on: bool) -> Result<(u64, bool), ServerError> {
        let service = self.rooms.get_mut(slug).ok_or(ServerError::NoSuchRoom)?;
        let changed = service.set_room_setting(user, setting, on).map_err(ServerError::Service)?;
        let (_, revision) = service.room_settings(user).map_err(ServerError::Service)?;
        Ok((revision, changed))
    }

    /// Record a heartbeat from `user` (as `Presence::heartbeat`). Presence is per server, not per room.
    pub fn heartbeat(&mut self, user: &str, now_ms: u64) {
        self.presence.heartbeat(user, now_ms);
    }

    /// The room's members who are `Online` at `now_ms`, sorted. Checks, in order: `NoSuchRoom`; `user` must be a member
    /// (`Service(Room(NotMember))`).
    pub fn online_in(&self, slug: &str, user: &str, now_ms: u64) -> Result<Vec<String>, ServerError> {
        let service = self.rooms.get(slug).ok_or(ServerError::NoSuchRoom)?;
        if service.role(user).is_none() {
            return Err(ServerError::Service(ServiceError::Room(RoomError::NotMember)));
        }
        let members = service.members();
        let member_names: Vec<&str> = members.iter().map(|(name, _)| name.as_str()).collect();
        let online = self.presence.online(now_ms);
        Ok(online.into_iter().filter(|name| member_names.contains(&name.as_str())).collect())
    }
}
