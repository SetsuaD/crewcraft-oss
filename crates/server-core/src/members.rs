//! Who is in a room: its people and roles, and adding, removing, leaving and changing a role (T319a, REQUIREMENTS 2.2
//! "Group rooms"), and letting a member post where only admins may (T540).
//!
//! Owns: `DurableServer::members_of` and `DurableServer::change_member`, the replay of the change's record (`replay`,
//! called by `DurableServer::open`), the words of the line a change writes in the room, and who was taken out of a
//! room by someone else (`Server::taken_out`, which `continuation` asks). Called by `connection`. The roles' own rules
//! are `room::Room`'s. The wire is `crewcraft_proto::members`.
//!
//! Every refusal that is not a rule of the roles is made here, on the live request only, so a journal written under
//! other rules still replays: a room whose people are fixed, a person without an account, a full room, a role the
//! asker did not see, and a room left without an owner who can still sign in.

use std::collections::{BTreeSet, HashMap};

use crewcraft_proto::members::{Changes, MAX_LISTED_MEMBERS, MemberChange, MemberRole, Members};
use crewcraft_proto::posting::Posting;
use crewcraft_proto::teams::ChannelKind;

use crate::direct;
use crate::durable::{DurableError, DurableServer};
use crate::import::ARCHIVE_OWNER;
use crate::new_room::People;
use crate::op::Op;
use crate::room::{Role, RoomError};
use crate::server::{Server, ServerError};

/// The most people a room is filled to by adding: as many as a new room can have, with its maker.
pub const MAX_ROOM_MEMBERS: usize = crewcraft_proto::new_room::MAX_ROOM_PEOPLE + 1;

/// Why a room's people were not listed or changed. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberError {
    /// No such room, or the asker is not in it.
    NoSuchRoom,
    /// The room does not allow this change at all: a direct message, someone's notes, an archive, or a room that was
    /// a direct message and takes nobody new.
    Fixed,
    /// The asker's role does not allow it.
    NotAllowed,
    /// The person to add or to make an owner has no account they can use, the person to add to a private channel is not in
    /// its team, or the person to change is not in the room.
    NoSuchPerson,
    /// The person has another role than the asker saw. Or everyone can write in the room by now, so nobody needs to be let
    /// post (task T540).
    Changed,
    /// The room would be left without an owner who can sign in.
    LastOwner,
    /// The room has as many people as one may be filled to.
    Full,
    /// The asker's message bucket is empty.
    RateLimited,
    /// The journal failed (the server is then poisoned), or the room refused what the checks let through.
    Durable(DurableError),
}

pub(crate) fn wire(role: Role) -> MemberRole {
    match role {
        Role::Guest => MemberRole::Guest,
        Role::Member => MemberRole::Member,
        Role::Admin => MemberRole::Admin,
        Role::Owner => MemberRole::Owner,
    }
}

/// The role a change gives; none for adding and removing.
pub(crate) fn role_given(change: MemberChange) -> Option<Role> {
    match change {
        MemberChange::Add | MemberChange::Remove | MemberChange::AllowPosts | MemberChange::StopPosts => None,
        MemberChange::MakeMember => Some(Role::Member),
        MemberChange::MakeAdmin => Some(Role::Admin),
        MemberChange::MakeOwner => Some(Role::Owner),
    }
}

/// What `slug` allows to be changed, whoever asks. A direct message and someone's notes are their people; an archive is
/// who was in the conversation. A room that was a direct message and has someone else in it by now takes nobody new and
/// keeps its roles, so neither of the two can show their conversation to more people.
///
/// A channel other than General has the people of its team, who are changed in General (task T533). A private one has
/// people of its own (task T536).
pub(crate) fn changes_of(server: &Server, slug: &str) -> Changes {
    match crate::teams::kind_of(server, slug) {
        Some(ChannelKind::Whole) => Changes::Fixed,
        Some(ChannelKind::General | ChannelKind::Private) | None => own_changes(server, slug),
    }
}

/// `changes_of` were the room in no team: whether it is a room with roles of its own, in which admins and owners do more
/// than others, or a conversation of the people in it.
pub(crate) fn own_changes(server: &Server, slug: &str) -> Changes {
    if server.room(slug).is_ok_and(|room| room.is_imported()) {
        return Changes::Fixed;
    }
    match direct::made_direct(server, slug) {
        Some(true) => Changes::Fixed,
        Some(false) => Changes::RemovalOnly,
        None => Changes::Any,
    }
}

/// The words of the line for `change`, made by `actor` to `person`.
fn line(actor: &str, person: &str, change: MemberChange) -> String {
    if let Some(name) = crewcraft_proto::service::name_of(person) {
        match change {
            MemberChange::AllowPosts => return format!("{actor} let the service {name} post in this room."),
            MemberChange::StopPosts => {
                return format!("{actor} let the service {name} only suggest messages in this room, which somebody here sends or not.");
            }
            _ => {}
        }
    }
    let role = match change {
        MemberChange::Add => return format!("{actor} added {person}."),
        MemberChange::Remove if actor == person => return format!("{person} left."),
        MemberChange::Remove => return format!("{actor} removed {person}."),
        MemberChange::AllowPosts => return format!("{actor} allowed {person} to post in this room."),
        MemberChange::StopPosts => return format!("{actor} no longer allows {person} to post in this room."),
        MemberChange::MakeMember => "a member",
        MemberChange::MakeAdmin => "an admin",
        MemberChange::MakeOwner => "an owner",
    };
    if actor == person { format!("{person} is now {role}.") } else { format!("{actor} made {person} {role}.") }
}

/// `person` is in `slug` again: whoever took them out no longer keeps them out.
pub(crate) fn put_back(taken_out: &mut HashMap<String, BTreeSet<String>>, slug: &str, person: &str) {
    if let Some(people) = taken_out.get_mut(slug) {
        people.remove(person);
        if people.is_empty() {
            taken_out.remove(slug);
        }
    }
}

/// Whether someone else took `person` out of `slug` and nobody has put them back since.
pub(crate) fn was_taken_out(server: &Server, slug: &str, person: &str) -> bool {
    server.taken_out.get(slug).is_some_and(|people| people.contains(person))
}

/// Apply a `Member` or `LookedAfter` record at start-up, as the change that wrote it did: `None` once applied, any other record handed
/// back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::Member { slug, actor, person, change, .. } => apply(server, &slug, &actor, &person, change).map(|_| None).map_err(|_| ()),
        Op::LookedAfter { slug, actor, person, change, .. } => {
            crate::looked_after::apply(server, &slug, &actor, &person, change).map(|_| None).map_err(|_| ())
        }
        other => Ok(Some(other)),
    }
}

/// Make the change one `Member` record describes, on a live request and on replay alike, and return the cursor of its
/// line.
pub(crate) fn apply(server: &mut Server, slug: &str, actor: &str, person: &str, change: MemberChange) -> Result<u64, ServerError> {
    let cursor = server.change_member(slug, (actor, actor), person, change, &line(actor, person, change))?;
    remember(server, slug, person, change, actor == person);
    Ok(cursor)
}

/// Remember whom somebody else took out, and forget it once they are back.
pub(crate) fn remember(server: &mut Server, slug: &str, person: &str, change: MemberChange, own: bool) {
    match change {
        MemberChange::Add => put_back(&mut server.taken_out, slug, person),
        MemberChange::Remove if !own => {
            server.taken_out.entry(slug.to_owned()).or_default().insert(person.to_owned());
        }
        MemberChange::Remove
        | MemberChange::MakeMember
        | MemberChange::MakeAdmin
        | MemberChange::MakeOwner
        | MemberChange::AllowPosts
        | MemberChange::StopPosts => {}
    }
}

/// One change to who is in a room, as a client asks for it.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    pub room: &'a str,
    pub person: &'a str,
    pub change: MemberChange,
    /// The role the asker last saw `person` hold.
    pub seen: MemberRole,
}

impl DurableServer {
    /// The people in the room `slug` and their roles, for `user`, who is one of them (`NoSuchRoom` otherwise, exactly
    /// as for a room that does not exist). At most `MAX_LISTED_MEMBERS`, `user` always among them. An archive's
    /// stand-in owner is not a person and is left out.
    pub fn members_of(&self, user: &str, slug: &str) -> Result<Members, MemberError> {
        self.check_alive().map_err(MemberError::Durable)?;
        let room = self.server.room(slug).map_err(|_| MemberError::NoSuchRoom)?;
        let mine = wire(room.role(user).ok_or(MemberError::NoSuchRoom)?);
        let stand_in = |member: &str| room.is_imported() && member == ARCHIVE_OWNER;
        let mut people: Vec<(String, MemberRole)> =
            room.members().into_iter().filter(|(member, _)| !stand_in(member)).map(|(member, role)| (member, wire(role))).collect();
        let more = people.len() > MAX_LISTED_MEMBERS;
        if more {
            people.truncate(MAX_LISTED_MEMBERS);
            // Cut off, `user` sorts after everyone kept, so the order holds with them last.
            if !people.iter().any(|(member, _)| member == user) {
                people.pop();
                people.push((user.to_owned(), mine));
            }
        }
        Ok(Members { mine, changes: changes_of(&self.server, slug), more, people })
    }

    /// Whom of the people `members_of` lists the room `slug` lets post though only admins may (task T540), and its services
    /// that may post and not only suggest messages (task T555), in their order.
    pub(crate) fn posters_of(&self, slug: &str, listed: &Members) -> Vec<String> {
        let Ok(room) = self.server.room(slug) else { return Vec::new() };
        listed.people.iter().map(|(person, _)| person).filter(|person| room.is_poster(person)).cloned().collect()
    }

    /// Let `person` post in the room `slug` though only admins may, or no longer (task T540): `change_member`, for a change
    /// that is about what the person may do here and not about who is in the room, so that it is made in a channel of a
    /// whole team too. Checks, in order: `actor` is in the room; it is a room with a rule of its own to except someone
    /// from, but for a service, which may only suggest messages after it (task T555); `actor` is an admin or an owner;
    /// `person` is in it, and no guest; and `actor`'s message bucket.
    fn change_poster(&mut self, actor: &str, asked: &Asked<'_>, now_ms: u64) -> Result<u64, MemberError> {
        let Asked { room: slug, person, change, .. } = *asked;
        let room = self.server.room(slug).map_err(|_| MemberError::NoSuchRoom)?;
        let mine = room.role(actor).ok_or(MemberError::NoSuchRoom)?;
        if own_changes(&self.server, slug) != Changes::Any {
            return Err(MemberError::Fixed);
        }
        if mine < Role::Admin {
            return Err(MemberError::NotAllowed);
        }
        let rule = room.rule_for(person);
        let service = crewcraft_proto::service::name_of(person).is_some();
        match room.role(person) {
            None => return Err(MemberError::NoSuchPerson),
            Some(Role::Guest) => return Err(MemberError::NotAllowed),
            Some(_) if service && room.is_poster(person) == (change == MemberChange::AllowPosts) => return Ok(room.head()),
            Some(_) if service => {}
            // An admin posts anyway.
            Some(Role::Admin | Role::Owner) => return Ok(room.head()),
            Some(Role::Member) if rule.free == (change == MemberChange::AllowPosts) => return Ok(room.head()),
            Some(Role::Member) if rule.posting == Posting::Everyone => return Err(MemberError::Changed),
            Some(Role::Member) => {}
        }
        if !self.server.take_token(actor, now_ms) {
            return Err(MemberError::RateLimited);
        }
        self.change_and_record(slug, actor, person, change, now_ms).map_err(MemberError::Durable)
    }

    /// Let the service at `address` post in the room `slug` (`on`), or only suggest messages there, as `owner` (task T555).
    /// Returns whether anything changed: it did not when it was so already. It can be said before the service is in the room,
    /// so that it never posts there. The room gets one line that says it. Checks, in order: the room, which is no
    /// conversation of its people; and `owner` is one of its owners.
    pub fn let_service_post(&mut self, slug: &str, owner: &str, address: &str, on: bool, now_ms: u64) -> Result<bool, MemberError> {
        self.check_alive().map_err(MemberError::Durable)?;
        let room = self.server.room(slug).map_err(|_| MemberError::NoSuchRoom)?;
        if own_changes(&self.server, slug) != Changes::Any {
            return Err(MemberError::Fixed);
        }
        if room.role(owner) != Some(Role::Owner) || crewcraft_proto::service::name_of(address).is_none() {
            return Err(MemberError::NotAllowed);
        }
        if room.is_poster(address) == on {
            return Ok(false);
        }
        let change = if on { MemberChange::AllowPosts } else { MemberChange::StopPosts };
        self.change_and_record(slug, owner, address, change, now_ms).map_err(MemberError::Durable)?;
        Ok(true)
    }

    /// Make one `change` to `person` in the room `slug` as `actor`, and return the cursor of the line it wrote there,
    /// or the room's head when there was nothing to change (someone added who is in, a role they have). Checks, in
    /// order: `actor` is in the room; the room allows the change; `actor`'s role may make it at all; `person` is in the
    /// room, for anything but adding; the role `seen` is still theirs, for a role change; someone added or made an
    /// owner is one of `known` (an owner also has signed in before), and the room has space; the roles' rules; an owner who leaves or steps down leaves
    /// another owner who is one of `known`; and `actor`'s message bucket, which is asked last and only for a change the
    /// rest allows. Someone taken out is out of the room's call at once, and the guest links of the meetings they made
    /// there close.
    pub fn change_member(&mut self, actor: &str, asked: &Asked<'_>, known: &dyn People, now_ms: u64) -> Result<u64, MemberError> {
        let Asked { room: slug, person, change, seen } = *asked;
        self.check_alive().map_err(MemberError::Durable)?;
        if matches!(change, MemberChange::AllowPosts | MemberChange::StopPosts) {
            return self.change_poster(actor, asked, now_ms);
        }
        let room = self.server.room(slug).map_err(|_| MemberError::NoSuchRoom)?;
        let mine = room.role(actor).ok_or(MemberError::NoSuchRoom)?;
        let own = actor == person;
        // A room needs an owner who is there: not one who has yet to sign in for the first time (task T497).
        let signs_in = |person: &str| known.includes(person) && !known.is_expected(person);
        match changes_of(&self.server, slug) {
            Changes::Fixed => return Err(MemberError::Fixed),
            Changes::RemovalOnly if change != MemberChange::Remove => return Err(MemberError::Fixed),
            Changes::RemovalOnly | Changes::Any => {}
        }
        if mine < Role::Admin && !(own && change == MemberChange::Remove) {
            return Err(MemberError::NotAllowed);
        }
        match (change, room.role(person)) {
            (MemberChange::Add, Some(_)) => return Ok(room.head()),
            (MemberChange::Add, None) => {
                if !known.includes(person) || crate::teams::outside(&self.server, slug, person).is_some() {
                    return Err(MemberError::NoSuchPerson);
                }
                if room.members().len() >= MAX_ROOM_MEMBERS || crate::teams::full_with(&self.server, slug, person) {
                    return Err(MemberError::Full);
                }
            }
            // Already gone: nothing to take out, as adding someone who is in adds nothing.
            (MemberChange::Remove, None) => return Ok(room.head()),
            (_, None) => return Err(MemberError::NoSuchPerson),
            (MemberChange::Remove, Some(_)) => {}
            (_, Some(has)) => {
                if Some(has) == role_given(change) {
                    return Ok(room.head());
                }
                if wire(has) != seen {
                    return Err(MemberError::Changed);
                }
                if change == MemberChange::MakeOwner && !signs_in(person) {
                    return Err(MemberError::NoSuchPerson);
                }
            }
        }
        room.may_change_member(actor, person, change).map_err(|error| match error {
            RoomError::LastOwner => MemberError::LastOwner,
            RoomError::NotMember | RoomError::Forbidden | RoomError::AlreadyMember => MemberError::NotAllowed,
        })?;
        // An owner who cannot sign in any more owns nothing: the room must keep one who can.
        if own && mine == Role::Owner && !room.members().iter().any(|(member, role)| *role == Role::Owner && member != actor && signs_in(member)) {
            return Err(MemberError::LastOwner);
        }
        if !self.server.take_token(actor, now_ms) {
            return Err(MemberError::RateLimited);
        }
        if change == MemberChange::Remove {
            self.close_guest_links_with(slug, person, actor, now_ms).map_err(MemberError::Durable)?;
        }
        let cursor = apply(&mut self.server, slug, actor, person, change).map_err(|error| MemberError::Durable(DurableError::Server(error)))?;
        let record = Op::Member { slug: slug.to_owned(), actor: actor.to_owned(), person: person.to_owned(), change, now_ms };
        self.record(&record).map_err(MemberError::Durable)?;
        if change == MemberChange::Remove {
            // Removed means removed: out of the room's call at once, at their last heartbeat (task T360a1).
            self.sweep_calls(0).map_err(MemberError::Durable)?;
        }
        Ok(cursor)
    }
}
