//! Direct messages: the one room of each two people, and each person's private notes (T318, REQUIREMENTS 2.1 "Direct
//! messages").
//!
//! Owns: `Directs`, which room each pair has (rebuilt from the journal, kept in `server::Server`),
//! `DurableServer::open_direct` and the replay of its record (`replay`, called by `DurableServer::open`). Called by
//! `connection`; by `dispatch`, for what the room list shows; and by `continuation`, which continues an archived
//! one-to-one conversation in the pair's room. The wire is `crewcraft_proto::direct`.
//!
//! A room is a pair's direct message while its members are exactly the two. With anyone else in it, it is an ordinary
//! room, and the pair's next one is new.
//!
//! A service account can be one of the two (T552), when its operator lets people write to it: `People::takes_messages`.
//! Then the person owns the room and may take the service out of it, and the service reads there from the start, because
//! what is written there is written to it. The room gets the line that says so. A service writes first with
//! `DurableServer::service_direct`.
//!
//! The room's short name has a `.`, which `room_name::slug` never makes. So no group can ask for the same name, get a
//! number after it, and learn from that that the two talk to each other.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crewcraft_proto::direct::Direct;
use crewcraft_proto::service_post::valid_key;
use sha2::{Digest, Sha256};

use crate::durable::{DurableError, DurableServer};
use crate::new_room::{NewRoomError, People, count_in_last_day};
use crate::op::Op;
use crate::room::Role;
use crate::room_name;
use crate::room_service::RoomService;
use crate::server::{Server, ServerError};
use crate::service;
use crate::service_notice::NoticeError;
use crate::service_post::{Posted, ServicePostError, text_print};
use crate::service_reads::{self, ServiceReads};

/// The most direct messages one person starts in a day. The other person only sees one once something is in it, so this
/// bounds how many rooms one account can make, and is far above what anyone needs.
pub const MAX_DIRECTS_A_DAY: usize = 200;

/// Which room each pair of people has.
#[derive(Debug, Clone, Default)]
pub(crate) struct Directs {
    /// By the pair's two addresses in order; a person's notes are the pair of them and themselves.
    by_pair: BTreeMap<(String, String), PairRoom>,
    /// The pair of each room in `by_pair`.
    by_room: HashMap<String, (String, String)>,
    /// When each person started their direct messages of the last day.
    made: HashMap<String, Vec<u64>>,
    /// Every room ever kept as a pair's, also one a newer room has replaced since.
    ever: std::collections::HashSet<String>,
}

#[derive(Debug, Clone)]
struct PairRoom {
    room: String,
    /// Who opened it, themselves.
    opened: BTreeSet<String>,
    /// The room's head when it was made: nothing is in it until the head moves on.
    empty_head: u64,
}

fn pair(a: &str, b: &str) -> (String, String) {
    if a <= b { (a.to_owned(), b.to_owned()) } else { (b.to_owned(), a.to_owned()) }
}

impl Directs {
    /// The room last made for these two, whoever has joined or left it since: what a `Continue` record goes by.
    pub(crate) fn last_made(&self, a: &str, b: &str) -> Option<&str> {
        self.by_pair.get(&pair(a, b)).map(|kept| kept.room.as_str())
    }

    /// Whether `room` was made as a direct message, whoever has joined or left it since.
    pub(crate) fn made_as_direct(&self, room: &str) -> bool {
        self.ever.contains(room)
    }

    /// Remember that `room`, just made, is the direct message of `a` and `b`, in place of any they had.
    pub(crate) fn keep(&mut self, a: &str, b: &str, room: &str, opened_by: &str, empty_head: u64) {
        let pair = pair(a, b);
        let kept = PairRoom { room: room.to_owned(), opened: BTreeSet::from([opened_by.to_owned()]), empty_head };
        if let Some(before) = self.by_pair.insert(pair.clone(), kept) {
            self.by_room.remove(&before.room);
        }
        self.by_room.insert(room.to_owned(), pair);
        self.ever.insert(room.to_owned());
    }
}

/// The pair's room, while its members are exactly the two.
fn current<'a>(server: &'a Server, pair: &(String, String)) -> Option<&'a PairRoom> {
    let kept = server.directs.by_pair.get(pair)?;
    let members = server.room(&kept.room).ok()?.members();
    let people = BTreeSet::from([pair.0.as_str(), pair.1.as_str()]);
    let exactly = members.len() == people.len() && members.iter().all(|(member, _)| people.contains(member.as_str()));
    exactly.then_some(kept)
}

/// For a room made as a direct message or as someone's notes: whether it still is one. `None` for any other room.
pub(crate) fn made_direct(server: &Server, room: &str) -> Option<bool> {
    server.directs.ever.contains(room).then(|| server.directs.by_room.get(room).is_some_and(|pair| current(server, pair).is_some()))
}

/// The direct message `a` and `b` have now.
pub(crate) fn room_of(server: &Server, a: &str, b: &str) -> Option<String> {
    current(server, &pair(a, b)).map(|kept| kept.room.clone())
}

/// Whether `room` is a direct message now: someone's own notes, or two people's room with exactly the two in it.
pub(crate) fn is_direct(server: &Server, room: &str) -> bool {
    server.directs.by_room.get(room).is_some_and(|pair| current(server, pair).is_some())
}

/// Whether `room` was made as somebody's own notes, which nobody else may know of (task T495).
pub(crate) fn is_notes(server: &Server, room: &str) -> bool {
    match server.directs.by_room.get(room) {
        Some((one, other)) => one == other,
        // Notes that others took the place of are nobody else's either.
        None => server.directs.ever.contains(room) && server.room(room).is_ok_and(|service| service.members().len() < 2),
    }
}

/// Whether `room` is a direct message someone else opened for `user` and nothing is in it yet: `user` is not shown it.
pub(crate) fn still_empty_for(server: &Server, room: &str, user: &str) -> bool {
    let kept = server.directs.by_room.get(room).and_then(|pair| current(server, pair));
    kept.is_some_and(|kept| !kept.opened.contains(user) && server.room(room).is_ok_and(|service| service.head() == kept.empty_head))
}

/// Which of `rooms`, all of them `user`'s, are direct messages, ordered by room, and with whom.
pub(crate) fn among(server: &Server, user: &str, mut rooms: Vec<String>) -> Vec<Direct> {
    rooms.sort();
    rooms.dedup();
    let person_in = |room: &String| {
        let pair = server.directs.by_room.get(room).filter(|pair| current(server, pair).is_some())?;
        let (first, second) = pair;
        let other = if first == user { second } else { first };
        Some(if first == second { String::new() } else { other.clone() })
    };
    rooms.into_iter().filter_map(|room| person_in(&room).map(|person| Direct { room, person })).collect()
}

/// Apply a `Direct` record at start-up, as the change that wrote it did: `None` once applied, any other record handed
/// back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, reads: &mut ServiceReads, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::Direct { actor, person, now_ms } => apply(server, reads, &actor, &person, now_ms).map(|_| None).map_err(|_| ()),
        other => Ok(Some(other)),
    }
}

/// Open the direct message one `Direct` record describes, on a live request and on replay alike: the one the two have,
/// or a new one.
fn apply(server: &mut Server, reads: &mut ServiceReads, actor: &str, person: &str, now_ms: u64) -> Result<String, ServerError> {
    let pair = pair(actor, person);
    if let Some(room) = current(server, &pair).map(|kept| kept.room.clone()) {
        if let Some(kept) = server.directs.by_pair.get_mut(&pair) {
            kept.opened.insert(actor.to_owned());
        }
        return Ok(room);
    }
    let (first, second) = &pair;
    let slug = (0u32..).map(|n| slug(first, second, n)).find(|slug| server.room(slug).is_err()).ok_or(ServerError::NoSuchRoom)?;
    let service = [first, second].into_iter().find(|address| service::name_of(address).is_some());
    let owner = if service == Some(first) { second } else { first };
    server.create_room_as(&slug, owner, &name(first, second))?;
    if first != second {
        let (other, role) = if owner == first { (second, service.map_or(Role::Owner, |_| Role::Member)) } else { (first, Role::Member) };
        server.add_member(&slug, owner, other, role)?;
        server.directs.made.entry(actor.to_owned()).or_default().push(now_ms);
    }
    if let Some(service) = service {
        service_reads::begin(server, reads, &slug, owner, service)?;
    }
    let empty_head = server.room(&slug)?.head();
    server.directs.keep(first, second, &slug, actor, empty_head);
    Ok(slug)
}

/// A direct message's name: its two people, by the part of their address before the `@`.
pub(crate) fn name(first: &str, second: &str) -> String {
    if first == second {
        return "Notes".to_owned();
    }
    let name: String = format!("{} and {}", local(first), local(second)).chars().take(64).collect();
    if room_name::validate(&name).is_ok() { name } else { "Direct message".to_owned() }
}

fn local(email: &str) -> &str {
    service::name_of(email).or_else(|| email.split('@').next()).unwrap_or(email)
}

/// The `n`th short name to try for the pair's room, such as `ana.bo.1f3c5b7d9e0a2c4e`: readable where an older app
/// shows it, at most 58 bytes, and the same whenever the journal is replayed.
fn slug(first: &str, second: &str, n: u32) -> String {
    let readable = |email: &str| room_name::slug(&room_name::slug(local(email)).chars().take(20).collect::<String>());
    let digest: [u8; 32] = Sha256::digest(format!("{first}\n{second}\n{n}")).into();
    let mark: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    if first == second { format!("notes.{mark}") } else { format!("{}.{}.{mark}", readable(first), readable(second)) }
}

impl DurableServer {
    /// Find or make the direct message of `actor` and `person` and return its short name; an empty `person`, or
    /// `actor`, is for `actor`'s own notes. The one they have opens whatever has happened to the other person since. A
    /// new one needs `person` to be one of `known`, and counts towards what `actor` may start in a day.
    pub fn open_direct(&mut self, actor: &str, person: &str, known: &dyn People, now_ms: u64) -> Result<String, NewRoomError> {
        self.check_alive().map_err(NewRoomError::Durable)?;
        let person = if person.is_empty() { actor } else { person };
        if let Some(room) = room_of(&self.server, actor, person) {
            // Nothing to remember when they opened it before, or are shown it anyway.
            if !still_empty_for(&self.server, &room, actor) {
                return Ok(room);
            }
        } else if person != actor {
            if !known.includes(person) && !known.takes_messages(person) {
                return Err(NewRoomError::NoSuchPerson);
            }
            if count_in_last_day(&mut self.server.directs.made, actor, now_ms) >= MAX_DIRECTS_A_DAY {
                return Err(NewRoomError::TooMany);
            }
        }
        self.make_direct(actor, person, now_ms).map_err(NewRoomError::Durable)
    }

    /// Open the direct message of `actor` and `person`, making it if they have none, and record it.
    pub(crate) fn make_direct(&mut self, actor: &str, person: &str, now_ms: u64) -> Result<String, DurableError> {
        let room = apply(&mut self.server, &mut self.service_reads, actor, person, now_ms).map_err(DurableError::Server)?;
        self.record(&Op::Direct { actor: actor.to_owned(), person: person.to_owned(), now_ms })?;
        Ok(room)
    }

    /// Post `text` in the direct message of the service account `service` and `person`, once for `key` (T552). It is made
    /// if they have none, when people may write to the service.
    ///
    /// Checked in this order: the key's form; the key in the last room the two had, so that asking again finds the first
    /// message; the person. If they took the service out, that is their answer until they open a direct message with it
    /// again. No room is made for a message that would be refused.
    pub fn service_direct(
        &mut self,
        service: &str,
        person: &str,
        key: &str,
        text: &str,
        known: &dyn People,
        now_ms: u64,
    ) -> Result<Posted, NoticeError> {
        let durable = |error| NoticeError::Post(ServicePostError::Durable(error));
        self.check_alive().map_err(durable)?;
        if !valid_key(key) {
            return Err(NoticeError::Post(ServicePostError::BadKey));
        }
        let last = self.server.directs.last_made(service, person).map(str::to_owned);
        if let Some(answer) = last.as_ref().and_then(|room| self.service_posts.answer(room, service, key, &text_print(text))) {
            return answer.map_err(NoticeError::Post);
        }
        if !known.includes(person) {
            return Err(NoticeError::NoSuchPerson);
        }
        let is_in = |user: &str| last.as_ref().and_then(|room| self.server.room(room).ok()).is_some_and(|room| room.role(user).is_some());
        if is_in(person) && !is_in(service) {
            return Err(NoticeError::TakenOut);
        }
        let room = match room_of(&self.server, service, person) {
            Some(room) => room,
            None => {
                if !known.takes_messages(service) {
                    return Err(NoticeError::TakenOut);
                }
                let refused = |error| durable(DurableError::Server(error));
                RoomService::check_text(text).map_err(|error| refused(ServerError::Service(error)))?;
                if !self.server.may_post_now(service, now_ms) {
                    return Err(refused(ServerError::RateLimited));
                }
                if count_in_last_day(&mut self.server.directs.made, service, now_ms) >= MAX_DIRECTS_A_DAY {
                    return Err(NoticeError::TooManyRooms);
                }
                self.make_direct(service, person, now_ms).map_err(durable)?
            }
        };
        self.service_post(&room, service, key, text, now_ms).map_err(NoticeError::Post)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::import::{Bundle, BundleRoom, RoomKind};
    use crate::new_room::Nobody;

    /// Before T318 a `Continue` record alone made the pair's direct message. Such a journal still gives them that room.
    #[test]
    fn a_direct_message_from_a_journal_without_its_record_is_still_the_pairs() {
        let path = std::env::temp_dir().join(format!("crewcraft-t318-old-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let people = ["ana@example.org".to_owned(), "bo@example.org".to_owned()];
        let mut server = DurableServer::open(&path).unwrap();
        let room = BundleRoom { key: "chat-1".into(), kind: RoomKind::Direct, name: String::new(), members: people.to_vec() };
        let bundle = Bundle { source: "old".into(), rooms: vec![room], messages: Vec::new() };
        assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
        let archive = server.archive_room("old", "chat-1").unwrap().to_owned();
        let record = Op::Continue { archive: archive.clone(), actor: people[0].clone(), direct: true, people: people.to_vec(), now_ms: 1 };
        server.record(&record).unwrap();
        drop(server);

        let mut server = DurableServer::open(&path).unwrap();
        let room = server.continued_in(&archive).unwrap().to_owned();
        assert_eq!(server.open_direct(&people[1], &people[0], &Nobody, 2).unwrap(), room);
        assert_eq!(server.continue_archive(&archive, &people[1], 3).unwrap(), room);
        assert_eq!(among(server.server(), &people[0], vec![room.clone()]), [Direct { room, person: people[1].clone() }]);
        drop(server);
        let _ = std::fs::remove_file(&path);
    }
}
