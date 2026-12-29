//! Continuing an archived conversation (docs/REQUIREMENTS.md "Continuing a conversation", docs/IMPORT.md, task T352).
//! An archived one-to-one conversation between two people who both have accounts now continues in their direct
//! message: the one they already have, or a new one, never a second. Any other archive continues in one new group room
//! with the archive's linked people. Either way the room gets a line, built here, that links back to the archive.
//! A continuation never adds anyone to a room that was made as a direct message: when a later import links a third
//! person to such an archive, they get a group room of their own (`Continuations::outside`).
//!
//! Owns: `Continuations` (rebuilt from the journal), the continuation records' replay (`replay`, called by
//! `DurableServer::open`), `DurableServer::continue_archive`, and `DurableServer::mark_direct` (called by the import
//! for each one-to-one conversation). Calls `server::Server` (rooms, members, the line), `direct` (the pair's room)
//! and `durable` (records).
//!
//! An archive's linked people are its members other than `import::ARCHIVE_OWNER`: an import adds only people who have
//! accounts, and a later run adds the rest once they do (deferred author linking). So an author without an account is
//! never a member of the archive, and continuing it never adds them anywhere. Only someone who can read the archive (a
//! member) may continue it.

use std::collections::{HashMap, HashSet};

use crate::direct;
use crate::durable::{DurableError, DurableServer};
use crate::import::ARCHIVE_OWNER;
use crate::op::Op;
use crate::room::Role;
use crate::server::{Server, ServerError};

/// What continuing archives has made, rebuilt from the continuation records on every start.
#[derive(Debug, Clone, Default)]
pub struct Continuations {
    /// Archive rooms that were one-to-one conversations in their source.
    direct: HashSet<String>,
    /// The room each continued archive continues in.
    continued: HashMap<String, String>,
    /// For an archive that continues in a pair's direct message: the group room of the people outside that pair.
    outside: HashMap<String, String>,
}

/// Why an archive was not continued. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinueError {
    /// No such room, or the person is not one who can read it.
    NotReadable,
    /// The room is not an archive.
    NotArchive,
    /// Someone took the person out of the room the archive continues in (task T319a).
    TakenOut,
    /// The room could not be made, or the journal failed (the server is then poisoned).
    Durable(DurableError),
}

/// Apply a continuation record at start-up, as the change that wrote it did: `None` once applied, any other record
/// handed back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, state: &mut Continuations, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::ArchiveDirect { slug } => {
            if !server.room(&slug).is_ok_and(|room| room.is_read_only()) {
                return Err(());
            }
            state.direct.insert(slug);
            Ok(None)
        }
        Op::Continue { archive, actor, direct, people, .. } => {
            apply(server, state, &archive, &actor, direct, &people).map_err(|_| ())?;
            Ok(None)
        }
        other => Ok(Some(other)),
    }
}

/// Make the change one `Continue` record describes, on a live request and on replay alike, and return the room the
/// archive continues in. For a direct conversation that is the pair's direct message, which a `Direct` record before
/// this one made if they had none (task T318; a journal from before that has no such record: the room is made here);
/// otherwise the archive's continuation room, made with `people` the first time and given any of `people` it
/// lacks later. `direct` with one person is somebody outside the pair whose direct message the archive continues in:
/// they are put in the group room for such people, never in the pair's. The room gets the line that links back to the archive the first time it continues that archive.
fn apply(server: &mut Server, state: &mut Continuations, archive: &str, actor: &str, direct: bool, people: &[String]) -> Result<String, ServerError> {
    let name = server.room_name(archive).ok_or(ServerError::NoSuchRoom)?.to_owned();
    let room = match (direct, people) {
        (true, [first, second]) => match server.directs.last_made(first, second).filter(|room| has_all(server, room, people)).map(str::to_owned) {
            Some(room) => room,
            None => {
                let room = server.create_room(first, &direct::name(first, second))?;
                let head = server.add_member(&room, first, second, Role::Owner)?;
                server.directs.keep(first, second, &room, actor, head);
                room
            }
        },
        (true, [person]) => return outside(server, state, archive, person, &name),
        (true, _) => return Err(ServerError::NoSuchRoom),
        (false, _) => match state.continued.get(archive).cloned() {
            Some(room) => {
                let owner = owner_of(server, &room)?;
                for person in people {
                    if server.room(&room)?.role(person).is_none() {
                        server.add_member(&room, &owner, person, Role::Member)?;
                    }
                }
                room
            }
            None => {
                let room = server.create_room(actor, &name)?;
                for person in people.iter().filter(|person| *person != actor) {
                    server.add_member(&room, actor, person, Role::Member)?;
                }
                room
            }
        },
    };
    if state.continued.get(archive) != Some(&room) {
        let text = format!("{actor} continued the archived conversation \"{name}\" here.");
        server.continued_line(&room, actor, archive, &text)?;
        state.continued.insert(archive.to_owned(), room.clone());
    }
    Ok(room)
}

/// Put `person` in the group room of the people an archive links outside the pair it continues with, made for the first.
fn outside(server: &mut Server, state: &mut Continuations, archive: &str, person: &str, name: &str) -> Result<String, ServerError> {
    if let Some(room) = state.outside.get(archive).cloned() {
        if server.room(&room)?.role(person).is_none() {
            let owner = owner_of(server, &room)?;
            server.add_member(&room, &owner, person, Role::Member)?;
        }
        return Ok(room);
    }
    let room = server.create_room(person, name)?;
    let text = format!("{person} continued the archived conversation \"{name}\" here.");
    server.continued_line(&room, person, archive, &text)?;
    state.outside.insert(archive.to_owned(), room.clone());
    Ok(room)
}

/// Whether every one of `people` is a member of `room`.
fn has_all(server: &Server, room: &str, people: &[String]) -> bool {
    server.room(room).is_ok_and(|service| people.iter().all(|person| service.role(person).is_some()))
}

/// An Owner of `room`: every room has one.
fn owner_of(server: &Server, room: &str) -> Result<String, ServerError> {
    let members = server.room(room)?.members();
    members.into_iter().find(|(_, role)| *role == Role::Owner).map(|(member, _)| member).ok_or(ServerError::NoSuchRoom)
}

impl DurableServer {
    /// Continue the archive room `archive` for `actor` (REQUIREMENTS "Continuing a conversation", task T352) and
    /// return the room it continues in. `actor` must be able to read the archive (`NotReadable` otherwise, exactly as
    /// for a room that does not exist). An archived one-to-one conversation whose two people are both linked
    /// continues in their direct message; any other archive in its own group room with its linked people, and a
    /// linked person who continues it later is added to that room, unless it was made as a direct message: then they
    /// get a group room apart from it. Asking again answers the same room and changes
    /// nothing.
    pub fn continue_archive(&mut self, archive: &str, actor: &str, now_ms: u64) -> Result<String, ContinueError> {
        self.check_alive().map_err(ContinueError::Durable)?;
        let service = self.server.room(archive).map_err(|_| ContinueError::NotReadable)?;
        if service.role(actor).is_none() {
            return Err(ContinueError::NotReadable);
        }
        if !service.is_read_only() {
            return Err(ContinueError::NotArchive);
        }
        let linked: Vec<String> = service.members().into_iter().map(|(member, _)| member).filter(|member| member != ARCHIVE_OWNER).collect();
        let one_to_one = linked.len() == 2 && self.continuations.direct.contains(archive);
        let continued = self.continuations.continued.get(archive).cloned();
        // Continuing again is no way back into a room someone took the person out of (task T319a).
        if !one_to_one
            && let Some(room) = &continued
            && crate::members::was_taken_out(&self.server, room, actor)
        {
            return Err(ContinueError::TakenOut);
        }
        let people = if one_to_one || continued.is_none() { linked } else { vec![actor.to_owned()] };
        // The room is a pair's own and `actor` is not in it: nobody is ever added there.
        let outside =
            !one_to_one && continued.as_ref().is_some_and(|room| self.server.directs.made_as_direct(room) && !has_all(&self.server, room, &people));
        let continued = if outside { self.continuations.outside.get(archive).cloned() } else { continued };
        if outside
            && let Some(room) = &continued
            && crate::members::was_taken_out(&self.server, room, actor)
        {
            return Err(ContinueError::TakenOut);
        }
        // Already done: the same room, and nobody to add.
        let settled = match people.as_slice() {
            [first, second] if one_to_one => direct::room_of(&self.server, first, second),
            _ => continued.clone(),
        };
        if let Some(room) = settled
            && continued.as_deref() == Some(room.as_str())
            && has_all(&self.server, &room, &people)
        {
            return Ok(room);
        }
        if let [first, second] = people.as_slice()
            && one_to_one
            && direct::room_of(&self.server, first, second).is_none()
        {
            let person = if first == actor { second } else { first };
            self.make_direct(actor, person, now_ms).map_err(ContinueError::Durable)?;
        }
        let room = apply(&mut self.server, &mut self.continuations, archive, actor, one_to_one || outside, &people)
            .map_err(|error| ContinueError::Durable(DurableError::Server(error)))?;
        self.record(&Op::Continue { archive: archive.to_owned(), actor: actor.to_owned(), direct: one_to_one || outside, people, now_ms })
            .map_err(ContinueError::Durable)?;
        Ok(room)
    }

    /// The room the archive room `archive` continues in, once someone has continued it (task T352).
    pub fn continued_in(&self, archive: &str) -> Option<&str> {
        self.continuations.continued.get(archive).map(String::as_str)
    }

    /// Whether the archive room `slug` was a one-to-one conversation in its source.
    pub(crate) fn was_one_to_one(&self, slug: &str) -> bool {
        self.continuations.direct.contains(slug)
    }

    /// Note that the archive room `slug` was a one-to-one conversation in its source (task T352), once: a later
    /// import of the same conversation records nothing.
    pub(crate) fn mark_direct(&mut self, slug: &str) -> Result<(), DurableError> {
        if self.continuations.direct.contains(slug) {
            return Ok(());
        }
        self.record(&Op::ArchiveDirect { slug: slug.to_owned() })?;
        self.continuations.direct.insert(slug.to_owned());
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::import::{Bundle, BundleRoom, RoomKind};

    /// An earlier version wrote a `Continue` record that put a third person in the pair's room. What was said there
    /// since depends on it, so the journal still opens to the same rooms.
    #[test]
    fn a_record_that_added_a_third_person_still_replays_as_it_did() {
        let path = std::env::temp_dir().join(format!("crewcraft-t352c-record-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (ana, bo, cy) = ("ana@example.org", "bo@example.org", "cy@example.org");
        let mut server = DurableServer::open(&path).unwrap();
        let bundle = |members: &[&str]| Bundle {
            source: "old".into(),
            rooms: vec![BundleRoom {
                key: "chat".into(),
                kind: RoomKind::Direct,
                name: String::new(),
                members: members.iter().map(|member| (*member).to_owned()).collect(),
            }],
            messages: Vec::new(),
        };
        assert!(server.import(&bundle(&[ana, bo]), &|_| true, false).unwrap().ok());
        let archive = server.archive_room("old", "chat").unwrap().to_owned();
        let pair = server.continue_archive(&archive, ana, 1).unwrap();
        assert!(server.import(&bundle(&[ana, cy]), &|_| true, false).unwrap().ok());
        let people = vec![cy.to_owned()];
        assert_eq!(apply(&mut server.server, &mut server.continuations, &archive, cy, false, &people).unwrap(), pair);
        server.record(&Op::Continue { archive: archive.clone(), actor: cy.into(), direct: false, people, now_ms: 2 }).unwrap();
        server.post(&pair, cy, "hello", 3).unwrap();
        drop(server);

        let mut server = DurableServer::open(&path).unwrap();
        assert!(server.server.room(&pair).unwrap().role(cy).is_some());
        assert_eq!(server.continue_archive(&archive, cy, 4).unwrap(), pair);
        drop(server);
        let _ = std::fs::remove_file(&path);
    }
}
