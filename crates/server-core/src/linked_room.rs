//! A room for a record in another system, such as a ticket (docs/REQUIREMENTS.md 2.2 "Linked rooms", 2.11 "make sure a
//! room exists for a record in another system", task T494). Another program names the record, a name for the room and
//! the people; the room is made the first time, and asking again finds it and puts in whoever is newly named.
//!
//! Owns: `LinkedRooms`, which room each service has for each record (rebuilt from the journal on every start), the
//! replay of its record (`replay`, called by `DurableServer::open`) and `DurableServer::service_room`. Calls `members`
//! (putting someone in, with the line that says so) and `new_room::People` (who has an account here). Called by
//! `connection`, for a service account's connection only.
//!
//! The first person named owns the room. The service is an admin of it, which is what lets it put people in; an owner
//! who makes it a member, or takes it out, ends that. The room is the people's own: they may rename it, and someone the
//! service has put in once and who left, or was taken out, is not put back.
//!
//! A record belongs to one service: another service that names the same record gets a room of its own, and learns
//! nothing of the first. The room's short name has a `.`, which `room_name::slug` never makes, so no group can take it.

use std::collections::{BTreeSet, HashMap};

use crewcraft_proto::linked_room::LinkedRoom;
use crewcraft_proto::members::MemberChange;
use crewcraft_proto::service_post::valid_key;
use sha2::{Digest, Sha256};

use crate::durable::{DurableError, DurableServer};
use crate::members::{self, MAX_ROOM_MEMBERS};
use crate::new_room::{People, count_in_last_day};
use crate::op::Op;
use crate::room::Role;
use crate::room_name::{self, NameError};
use crate::server::{Server, ServerError};

/// The most rooms one service makes in a day. A program that makes a new record's name on every try is stopped here
/// and not by a full disk.
pub const MAX_LINKED_ROOMS_A_DAY: usize = 200;

/// The room of one record, and everyone the service has ever put in it.
#[derive(Debug, Clone)]
struct Linked {
    room: String,
    put_in: BTreeSet<String>,
}

/// Which room each service has for each record: by service and record.
#[derive(Debug, Clone, Default)]
pub struct LinkedRooms {
    rooms: HashMap<(String, String), Linked>,
}

/// What a service asks for: the room of `record`, called `name` when it is made, with `people` in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted<'a> {
    pub record: &'a str,
    pub name: &'a str,
    pub people: &'a [String],
}

/// Why there is no room for the record. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedError {
    /// The record's name is not one `valid_key` allows.
    BadRecord,
    BadName(NameError),
    /// None of the people named has an account here they can use, so nobody would own the room.
    NobodyToOwn,
    /// The service made `MAX_LINKED_ROOMS_A_DAY` rooms in the last day.
    TooMany,
    /// The people took the service out of the room.
    TakenOut,
    /// The room has no space for everyone named.
    Full,
    /// The service asked for too much in a short time.
    RateLimited,
    /// The journal failed (the server is then poisoned), or the room refused what the checks let through.
    Durable(DurableError),
}

/// Apply a `LinkedRoom` record at start-up, as the change that wrote it did: `None` once applied, any other record
/// handed back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, rooms: &mut LinkedRooms, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::LinkedRoom { service, record, name, people, now_ms } => {
            apply(server, rooms, &service, &record, &name, &people, now_ms).map(|_| None).map_err(|_| ())
        }
        other => Ok(Some(other)),
    }
}

/// Put `people` in the room of `record`, making it when there is none, on a live request and on replay alike.
fn apply(
    server: &mut Server,
    rooms: &mut LinkedRooms,
    service: &str,
    record: &str,
    name: &str,
    people: &[String],
    now_ms: u64,
) -> Result<String, ServerError> {
    let key = (service.to_owned(), record.to_owned());
    if let Some(linked) = rooms.rooms.get_mut(&key) {
        for person in people {
            members::apply(server, &linked.room, service, person, MemberChange::Add)?;
            linked.put_in.insert(person.clone());
        }
        return Ok(linked.room.clone());
    }
    let (owner, others) = people.split_first().ok_or(ServerError::NoSuchRoom)?;
    let room = (0u32..).map(|n| slug(service, record, name, n)).find(|slug| server.room(slug).is_err()).ok_or(ServerError::NoSuchRoom)?;
    server.create_room_as(&room, owner, name)?;
    server.add_member(&room, owner, service, Role::Admin)?;
    for person in others {
        server.add_member(&room, service, person, Role::Member)?;
    }
    server.rooms_made.entry(service.to_owned()).or_default().push(now_ms);
    rooms.rooms.insert(key, Linked { room: room.clone(), put_in: people.iter().cloned().collect() });
    Ok(room)
}

/// The `n`th short name to try, such as `records.ticket-118.1f3c5b7d9e0a2c4e`: at most 45 bytes, and the same whenever
/// the journal is replayed.
fn slug(service: &str, record: &str, name: &str, n: u32) -> String {
    let readable = room_name::slug(&room_name::slug(name).chars().take(20).collect::<String>());
    let digest: [u8; 32] = Sha256::digest(format!("{service}\n{record}\n{n}")).into();
    let mark: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    format!("records.{readable}.{mark}")
}

impl DurableServer {
    /// The room of `wanted.record` for the service account `service`, made when there is none, with everyone named in
    /// it who can be. `known` is who has an account here.
    ///
    /// Checked in this order: the record's form; then, for a room that is there, that the service is still in it and
    /// that it has space; for a new one, its name, that someone named has an account, and how many the service made in
    /// the last day; and last the service's message bucket, only when something changes. Who is named and not in the
    /// room afterwards is in the answer, never an error: a program that opens a ticket should not fail because one of
    /// five people has no account yet, and must not take it that they are all there.
    pub fn service_room(&mut self, service: &str, wanted: Wanted<'_>, known: &dyn People, now_ms: u64) -> Result<LinkedRoom, LinkedError> {
        let Wanted { record, name, people } = wanted;
        self.check_alive().map_err(LinkedError::Durable)?;
        if !valid_key(record) {
            return Err(LinkedError::BadRecord);
        }
        let kept = self.linked_rooms.rooms.get(&(service.to_owned(), record.to_owned()));
        let found = kept.is_some();
        let (new, name) = match kept {
            Some(linked) => {
                let room = self.server.room(&linked.room).map_err(|error| LinkedError::Durable(DurableError::Server(error)))?;
                let role = room.role(service).ok_or(LinkedError::TakenOut)?;
                let may = |person: &&String| {
                    role >= Role::Admin && !linked.put_in.contains(*person) && !members::was_taken_out(&self.server, &linked.room, person)
                };
                let new = distinct(people, |person| room.role(person).is_none() && known.includes(person) && may(&person));
                if room.members().len() + new.len() > MAX_ROOM_MEMBERS {
                    return Err(LinkedError::Full);
                }
                (new, String::new())
            }
            None => {
                if name.chars().any(crewcraft_proto::room_details::hidden) {
                    return Err(LinkedError::BadName(NameError::ControlCharacter));
                }
                let name = room_name::validate(name).map_err(LinkedError::BadName)?;
                let new = distinct(people, |person| known.includes(person));
                if new.is_empty() {
                    return Err(LinkedError::NobodyToOwn);
                }
                if count_in_last_day(&mut self.server.rooms_made, service, now_ms) >= MAX_LINKED_ROOMS_A_DAY {
                    return Err(LinkedError::TooMany);
                }
                (new, name)
            }
        };
        let room = match kept_room(&self.linked_rooms, service, record) {
            Some(room) if new.is_empty() => room,
            _ => {
                if !self.server.take_token(service, now_ms) {
                    return Err(LinkedError::RateLimited);
                }
                let room = apply(&mut self.server, &mut self.linked_rooms, service, record, &name, &new, now_ms)
                    .map_err(|error| LinkedError::Durable(DurableError::Server(error)))?;
                let (service, record) = (service.to_owned(), record.to_owned());
                self.record(&Op::LinkedRoom { service, record, name, people: new, now_ms }).map_err(LinkedError::Durable)?;
                room
            }
        };
        let inside = |person: &String| self.server.room(&room).is_ok_and(|room| room.role(person).is_some());
        let absent = distinct(people, |person| !inside(person));
        Ok(LinkedRoom { room, found, absent })
    }
}

fn kept_room(rooms: &LinkedRooms, service: &str, record: &str) -> Option<String> {
    rooms.rooms.get(&(service.to_owned(), record.to_owned())).map(|linked| linked.room.clone())
}

/// Those of `people` whom `wanted` lets through, each once, in the order they were named.
fn distinct(people: &[String], wanted: impl Fn(&String) -> bool) -> Vec<String> {
    let mut seen = BTreeSet::new();
    people.iter().filter(|person| seen.insert(*person) && wanted(person)).cloned().collect()
}
