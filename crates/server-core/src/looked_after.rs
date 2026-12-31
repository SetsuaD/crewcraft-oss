//! An administrator of the server looks after rooms they need not be in (task T574, REQUIREMENTS 2.12; wire:
//! `crewcraft_proto::administration`).
//!
//! Owns: `DurableServer::shared_rooms` and `people_of`, what an administrator sees of a room; `look_after`, which gives
//! somebody in a room another role or takes them out; and the words of the line it writes there. Called by the server program,
//! which asks who is an administrator and writes the audit log first. `members` is the same for the people in the room.
//!
//! Nobody is put in a room this way: an administrator who could do that could read everything through an account of their
//! making. For the same reason direct messages, people's own notes and imported archives are as if they were not there.

use crewcraft_proto::administration::ListedRoom;
use crewcraft_proto::members::{Changes, MAX_LISTED_MEMBERS, MemberChange, MemberRole};
use crewcraft_proto::message::MAX_NAME;

use crate::durable::{DurableError, DurableServer};
use crate::members::{Asked, MemberError, changes_of, remember, role_given, wire};
use crate::new_room::People;
use crate::op::Op;
use crate::room::{Role, RoomError};
use crate::room_service::RoomService;
use crate::server::{Server, ServerError};

/// The owner by whose right the change is made: another than `person`, when there is one.
fn owner_beside(room: &RoomService, person: &str) -> Option<String> {
    let owners: Vec<String> = room.members().into_iter().filter(|(_, role)| *role == Role::Owner).map(|(owner, _)| owner).collect();
    owners.iter().find(|owner| *owner != person).or(owners.first()).cloned()
}

/// Make the change one `LookedAfter` record describes, on a live request and on replay alike. The cursor of its line.
pub(crate) fn apply(server: &mut Server, slug: &str, admin: &str, person: &str, change: MemberChange) -> Result<u64, ServerError> {
    let owner = owner_beside(server.room(slug)?, person).ok_or(ServerError::NoSuchRoom)?;
    let did = match change {
        MemberChange::MakeMember => format!("made {person} a member"),
        MemberChange::MakeAdmin => format!("made {person} an admin"),
        MemberChange::MakeOwner => format!("made {person} an owner"),
        _ => format!("removed {person}"),
    };
    let line = format!("{admin}, an administrator of this server, {did}.");
    let cursor = server.change_member(slug, (&owner, admin), person, change, &line)?;
    remember(server, slug, person, change, false);
    Ok(cursor)
}

impl DurableServer {
    /// The room `slug`, when it is one that administrators look after.
    pub(crate) fn looked_after(&self, slug: &str) -> Result<&RoomService, MemberError> {
        let room = self.server().room(slug).map_err(|_| MemberError::NoSuchRoom)?;
        if changes_of(self.server(), slug) == Changes::Any { Ok(room) } else { Err(MemberError::NoSuchRoom) }
    }

    /// The first `most` rooms after the short name `after` whose name, or the address of somebody in them, contains `words`,
    /// in the order of their short names, and whether there are more. A channel for its whole team is not one of them: its
    /// people are those of the team's General room, which is.
    pub fn shared_rooms(&self, words: &str, after: &str, known: &dyn People, most: usize) -> (Vec<ListedRoom>, bool) {
        let words = words.trim().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&words);
        let mut slugs: Vec<&str> = self.server().every_room().map(|(slug, _)| slug).filter(|slug| *slug > after && slug.len() <= MAX_NAME).collect();
        slugs.sort_unstable();
        let mut rooms = Vec::new();
        for slug in slugs {
            let Ok(room) = self.looked_after(slug) else { continue };
            let (members, name) = (room.members(), self.called_outside(slug));
            if !has(&name) && !members.iter().any(|(person, _)| has(person)) {
                continue;
            }
            if rooms.len() == most {
                return (rooms, true);
            }
            rooms.push(ListedRoom {
                room: slug.to_owned(),
                name,
                people: u32::try_from(members.len()).unwrap_or(u32::MAX),
                archived: room.is_put_away(),
                owner: members
                    .into_iter()
                    .find(|(person, role)| *role == Role::Owner && signs_in(known, person))
                    .map(|(owner, _)| owner)
                    .unwrap_or_default(),
            });
        }
        (rooms, false)
    }

    /// Who is in the room `slug`, by address, and whether there are more than are listed.
    pub fn people_of(&self, slug: &str) -> Result<(Vec<(String, MemberRole)>, bool), MemberError> {
        let people = self.looked_after(slug)?.members();
        let more = people.len() > MAX_LISTED_MEMBERS;
        Ok((people.into_iter().take(MAX_LISTED_MEMBERS).map(|(person, role)| (person, wire(role))).collect(), more))
    }

    /// Take somebody out of a room, or give them another role there, as the administrator `admin`. Returns whether that changes
    /// anything; with `dry_run` it only says so. Checks, in order: the room; the person is in it, and no service; the role
    /// `seen` is still theirs; an owner to be is one of `known` who has signed in; a guest gets no role; and the room keeps an
    /// owner who can sign in, unless it has none now.
    pub fn look_after(&mut self, admin: &str, asked: &Asked<'_>, known: &dyn People, dry_run: bool, now_ms: u64) -> Result<bool, MemberError> {
        let Asked { room: slug, person, change, seen } = *asked;
        self.check_alive().map_err(MemberError::Durable)?;
        let room = self.looked_after(slug)?;
        let has = match room.role(person) {
            None if change == MemberChange::Remove => return Ok(false),
            None => return Err(MemberError::NoSuchPerson),
            Some(has) => has,
        };
        if crewcraft_proto::service::name_of(person).is_some() || (role_given(change).is_none() && change != MemberChange::Remove) {
            return Err(MemberError::NotAllowed);
        }
        if Some(has) == role_given(change) {
            return Ok(false);
        }
        if wire(has) != seen {
            return Err(MemberError::Changed);
        }
        if has == Role::Guest && change != MemberChange::Remove {
            return Err(MemberError::NotAllowed);
        }
        if change == MemberChange::MakeOwner && !signs_in(known, person) {
            return Err(MemberError::NoSuchPerson);
        }
        let owners: Vec<String> = room.members().into_iter().filter(|(_, role)| *role == Role::Owner).map(|(owner, _)| owner).collect();
        if has == Role::Owner && signs_in(known, person) && !owners.iter().any(|owner| owner != person && signs_in(known, owner)) {
            return Err(MemberError::LastOwner);
        }
        let owner = owner_beside(room, person).ok_or(MemberError::NoSuchRoom)?;
        room.may_change_member(&owner, person, change).map_err(|error| match error {
            RoomError::LastOwner => MemberError::LastOwner,
            RoomError::NotMember | RoomError::Forbidden | RoomError::AlreadyMember => MemberError::NotAllowed,
        })?;
        if dry_run {
            return Ok(true);
        }
        if change == MemberChange::Remove {
            self.close_guest_links_with(slug, person, admin, now_ms).map_err(MemberError::Durable)?;
        }
        apply(&mut self.server, slug, admin, person, change).map_err(|error| MemberError::Durable(DurableError::Server(error)))?;
        let record = Op::LookedAfter { slug: slug.to_owned(), actor: admin.to_owned(), person: person.to_owned(), change, now_ms };
        self.record(&record).map_err(MemberError::Durable)?;
        if change == MemberChange::Remove {
            // Out of the room's call at once, as `change_member` has it.
            self.sweep_calls(0).map_err(MemberError::Durable)?;
        }
        Ok(true)
    }
}

/// Whether `person` has signed in and can: a room needs an owner who is there.
fn signs_in(known: &dyn People, person: &str) -> bool {
    known.includes(person) && !known.is_expected(person)
}
