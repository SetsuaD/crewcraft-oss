//! A service account's notice to one person, in a room of that person's own (docs/REQUIREMENTS.md 2.11 "post a notice
//! into a person's own room", task T621). Another program names the person, the room ("After Action") and a key; the
//! room is made the first time, and the message is made once for the key, as `service_post` makes any.
//!
//! Owns: `NoticeRooms`, which room each service has for each person and name (rebuilt from the journal on every start),
//! the replay of its record (`replay`, called by `DurableServer::open`), `DurableServer::service_notify` and
//! `DurableServer::notice_room_ahead`. Calls
//! `service_post` (the key and the message) and `new_room::People` (who has an account here). Called by `connection`,
//! for a service account's connection only.
//!
//! The room is the person's: they own it, may share it, and may take the service out of it, which ends its notices
//! there. The service is a member, so it can post and nothing else. A room is one service's: another service that asks
//! for the same person and name gets a room of its own, and learns nothing of the first. It is an ordinary room and no
//! direct message: a direct message is one only while its two people are alone in it (`direct`).
//!
//! An operator can have the room made before the first notice, and pinned to the top of the person's list
//! (`notice_room_ahead`, task T519).
//!
//! The room's short name has a `.`, which `room_name::slug` never makes, so no group can take it or learn of it.

use std::collections::{BTreeMap, HashMap};

use crewcraft_proto::room_settings::RoomSetting;
use crewcraft_proto::service_post::valid_key;
use sha2::{Digest, Sha256};

use crate::durable::{DurableError, DurableServer};
use crate::new_room::People;
use crate::op::Op;
use crate::room::Role;
use crate::room_name::{self, NameError};
use crate::room_service::RoomService;
use crate::server::{Server, ServerError};
use crate::service_post::{Posted, ServicePostError, text_print};

/// The most rooms, by name, one service makes for one person. A service needs one or two; the bound keeps a program
/// that puts a date in the name from filling the person's room list.
pub const MAX_NOTICE_ROOMS: usize = 8;

/// Which rooms each service has made for each person: by service and person, then by the name asked for. The last of a
/// name is the one in use; the ones before it the person has left, and their keys still count.
#[derive(Debug, Clone, Default)]
pub struct NoticeRooms {
    rooms: HashMap<(String, String), BTreeMap<String, Vec<String>>>,
}

impl NoticeRooms {
    fn of(&self, service: &str, person: &str) -> Option<&BTreeMap<String, Vec<String>>> {
        self.rooms.get(&(service.to_owned(), person.to_owned()))
    }
}

/// What a service asks for: `text` for `person`, in their room `room_name`, once for `key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notice<'a> {
    pub person: &'a str,
    pub room_name: &'a str,
    pub key: &'a str,
    pub text: &'a str,
}

/// Why a notice was not posted. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeError {
    BadName(NameError),
    /// The person has no account here they can use.
    NoSuchPerson,
    /// The service has `MAX_NOTICE_ROOMS` rooms for this person, none of them with this name.
    TooManyRooms,
    /// The person took the service out of the room. For a direct message, also: people may not write to the service, so
    /// it does not write to them either (task T552).
    TakenOut,
    /// The message was refused, or the journal failed (the server is then poisoned).
    Post(ServicePostError),
}

/// What `notice_room_ahead` found or did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ahead {
    pub room: String,
    pub made: bool,
    /// It was pinned now.
    pub pinned: bool,
}

/// Apply a `NoticeRoom` record at start-up, as the change that wrote it did: `None` once applied, any other record
/// handed back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, rooms: &mut NoticeRooms, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::NoticeRoom { service, person, name } => apply(server, rooms, &service, &person, &name).map(|_| None).map_err(|_| ()),
        other => Ok(Some(other)),
    }
}

/// Make the room one `NoticeRoom` record describes, in place of any the service had for this person and name, on a
/// live request and on replay alike.
fn apply(server: &mut Server, rooms: &mut NoticeRooms, service: &str, person: &str, name: &str) -> Result<String, ServerError> {
    let room = (0u32..).map(|n| slug(service, person, name, n)).find(|slug| server.room(slug).is_err()).ok_or(ServerError::NoSuchRoom)?;
    server.create_room_as(&room, person, name)?;
    server.add_member(&room, person, service, Role::Member)?;
    rooms.rooms.entry((service.to_owned(), person.to_owned())).or_default().entry(name.to_owned()).or_default().push(room.clone());
    Ok(room)
}

/// The `n`th short name to try, such as `notices.after-action.1f3c5b7d9e0a2c4e`: at most 45 bytes, and the same
/// whenever the journal is replayed.
fn slug(service: &str, person: &str, name: &str, n: u32) -> String {
    let readable = room_name::slug(&room_name::slug(name).chars().take(20).collect::<String>());
    let digest: [u8; 32] = Sha256::digest(format!("{service}\n{person}\n{name}\n{n}")).into();
    let mark: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    format!("notices.{readable}.{mark}")
}

impl DurableServer {
    /// Post `notice` as the service account `service`, once for its key, making the person's room if there is none.
    /// `known` is who has an account here.
    ///
    /// Checked in this order: the key's form and the room's name; then the key, so that asking again finds the first
    /// message whatever has happened to the person or the room since; then the person. If the person has left the room,
    /// it is no longer theirs, and a new one is made: what is meant for them must not go to whoever stayed. If they
    /// took the service out, that is their answer, and nothing is posted. No room is made for a message that would be
    /// refused.
    pub fn service_notify(&mut self, service: &str, notice: Notice<'_>, known: &dyn People, now_ms: u64) -> Result<Posted, NoticeError> {
        let Notice { person, room_name, key, text } = notice;
        self.check_alive().map_err(|error| NoticeError::Post(ServicePostError::Durable(error)))?;
        if !valid_key(key) {
            return Err(NoticeError::Post(ServicePostError::BadKey));
        }
        let name = room_name::validate(room_name).map_err(NoticeError::BadName)?;
        let had = self.notice_rooms.of(service, person);
        let kept = had.and_then(|rooms| rooms.get(&name)).map_or(&[][..], Vec::as_slice);
        let full = had.is_some_and(|rooms| rooms.len() >= MAX_NOTICE_ROOMS);
        if let Some(answer) = kept.iter().find_map(|room| self.service_posts.answer(room, service, key, &text_print(text))) {
            return answer.map_err(NoticeError::Post);
        }
        if !known.includes(person) {
            return Err(NoticeError::NoSuchPerson);
        }
        let is_in = |room: &str, user: &str| self.server.room(room).is_ok_and(|room| room.role(user).is_some());
        let room = match kept.last() {
            Some(room) if is_in(room, person) => {
                if !is_in(room, service) {
                    return Err(NoticeError::TakenOut);
                }
                room.clone()
            }
            None if full => return Err(NoticeError::TooManyRooms),
            _ => self.make_notice_room(service, person, &name, text, now_ms).map_err(|error| NoticeError::Post(ServicePostError::Durable(error)))?,
        };
        self.service_post(&room, service, key, text, now_ms).map_err(NoticeError::Post)
    }

    /// Make the room in which `service` will post notices for `person` under `room_name`, before there is one (task T519).
    /// With `pin` it goes to the top of the person's list, unless they ever changed one of their own settings for it:
    /// then the place is their choice. `Ok(None)`: the person has left the room, so none is made until there is
    /// something to tell them.
    pub fn notice_room_ahead(
        &mut self,
        service: &str,
        person: &str,
        room_name: &str,
        pin: bool,
        known: &dyn People,
    ) -> Result<Option<Ahead>, NoticeError> {
        let durable = |error| NoticeError::Post(ServicePostError::Durable(error));
        self.check_alive().map_err(durable)?;
        let name = room_name::validate(room_name).map_err(NoticeError::BadName)?;
        if !known.includes(person) {
            return Err(NoticeError::NoSuchPerson);
        }
        let had = self.notice_rooms.of(service, person);
        let (room, made) = match had.and_then(|rooms| rooms.get(&name)).and_then(|rooms| rooms.last()) {
            Some(room) => (room.clone(), false),
            None if had.is_some_and(|rooms| rooms.len() >= MAX_NOTICE_ROOMS) => return Err(NoticeError::TooManyRooms),
            None => (self.record_notice_room(service, person, &name).map_err(durable)?, true),
        };
        let Ok((_, changes)) = self.server.room(&room).and_then(|room| room.room_settings(person).map_err(ServerError::Service)) else {
            return Ok(None);
        };
        let pinned = pin && changes == 0;
        if pinned {
            self.set_room_setting(&room, person, RoomSetting::Pinned, true).map_err(durable)?;
        }
        Ok(Some(Ahead { room, made, pinned }))
    }

    /// Make the person's room for a first message `text`, and record it.
    fn make_notice_room(&mut self, service: &str, person: &str, name: &str, text: &str, now_ms: u64) -> Result<String, DurableError> {
        RoomService::check_text(text).map_err(|error| DurableError::Server(ServerError::Service(error)))?;
        if !self.server.may_post_now(service, now_ms) {
            return Err(DurableError::Server(ServerError::RateLimited));
        }
        self.record_notice_room(service, person, name)
    }

    fn record_notice_room(&mut self, service: &str, person: &str, name: &str) -> Result<String, DurableError> {
        let room = apply(&mut self.server, &mut self.notice_rooms, service, person, name).map_err(DurableError::Server)?;
        self.record(&Op::NoticeRoom { service: service.to_owned(), person: person.to_owned(), name: name.to_owned() })?;
        Ok(room)
    }
}
