//! Named groups of people (task T520, docs/REQUIREMENTS.md 2.12): `@billing` in a message mentions the people of the group
//! "billing" who are in the room.
//!
//! Owns: the rules of a change to a group, its record (`Op::PeopleGroup`) and which groups someone in a room sees. Called by
//! the server program for its operator and for administrators, who make the groups, and by `connection` for a person's app. Whom a mention names is
//! `crewcraft_proto::mention::resolve_in`, asked by `room_service` and `activity` with the groups `Server` holds.
//!
//! A group is there as long as it has people. It gives nobody access to anything: only people who are in a room are told of
//! what is written there. A message that was sent told the people the group had then, and a restart finds the same ones,
//! because the journal has the changes in their order.

use crewcraft_proto::mention::{self, Groups};
pub use crewcraft_proto::people_groups::MAX_GROUP_PEOPLE;
use crewcraft_proto::people_groups::{Group, GroupsNow, MAX_GROUPS};

use crate::durable::{DurableError, DurableServer};
use crate::new_room::People;
use crate::op::Op;
use crate::server::{Server, ServerError};

/// Why a group was not changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupError {
    /// No group can have this name (`mention::is_group_name`).
    BadName,
    /// Nobody here has that address.
    NoSuchPerson,
    /// There are `MAX_GROUPS` groups, or `MAX_GROUP_PEOPLE` people in this one.
    Full,
    Durable(DurableError),
}

impl DurableServer {
    /// Put `person`, one of `known`, in the group `name`, which is made with its first person. `Ok(false)` when they were in
    /// it already.
    pub fn put_in_group(&mut self, name: &str, person: &str, known: &dyn People) -> Result<bool, GroupError> {
        let goes_in = self.would_put_in_group(name, person, known)?;
        if goes_in {
            self.change_group(name, person, true).map_err(GroupError::Durable)?;
        }
        Ok(goes_in)
    }

    /// What `put_in_group` would say, without doing it.
    pub fn would_put_in_group(&self, name: &str, person: &str, known: &dyn People) -> Result<bool, GroupError> {
        self.check_alive().map_err(GroupError::Durable)?;
        if !mention::is_group_name(name) {
            return Err(GroupError::BadName);
        }
        if !known.includes(person) {
            return Err(GroupError::NoSuchPerson);
        }
        let groups = self.server.groups();
        match groups.get(name) {
            Some(people) if people.contains(person) => Ok(false),
            Some(people) if people.len() >= MAX_GROUP_PEOPLE => Err(GroupError::Full),
            None if groups.len() >= MAX_GROUPS => Err(GroupError::Full),
            _ => Ok(true),
        }
    }

    /// Take `person` out of the group `name`; it is gone with its last person. `Ok(false)` when they were not in it.
    pub fn take_out_of_group(&mut self, name: &str, person: &str) -> Result<bool, DurableError> {
        self.check_alive()?;
        let was_in = self.server.groups().get(name).is_some_and(|people| people.contains(person));
        if was_in {
            self.change_group(name, person, false)?;
        }
        Ok(was_in)
    }

    /// Take someone who left out of every group.
    pub(crate) fn take_out_of_groups(&mut self, person: &str) -> Result<(), DurableError> {
        let theirs = self.server.groups().iter().filter(|(_, people)| people.contains(person)).map(|(name, _)| name.clone());
        for name in theirs.collect::<Vec<_>>() {
            self.change_group(&name, person, false)?;
        }
        Ok(())
    }

    fn change_group(&mut self, name: &str, person: &str, on: bool) -> Result<(), DurableError> {
        self.server.change_group(name, person, on);
        self.record(&Op::PeopleGroup { name: name.to_owned(), person: person.to_owned(), on })
    }

    /// The names of all groups.
    pub fn group_names(&self) -> Vec<String> {
        self.server.groups().keys().cloned().collect()
    }

    /// Every group with how many people it has, or who is in `group`.
    pub fn groups_now(&self, group: Option<&str>) -> GroupsNow {
        let groups = self.server.groups();
        let Some(group) = group else {
            return GroupsNow::All(groups.iter().map(|(name, people)| (name.clone(), u32::try_from(people.len()).unwrap_or(u32::MAX))).collect());
        };
        GroupsNow::One { group: group.to_owned(), people: groups.get(group).into_iter().flatten().cloned().collect() }
    }

    /// The names of the groups that `user` is in.
    pub fn groups_of(&self, user: &str) -> Vec<String> {
        self.server.groups().iter().filter(|(_, people)| people.contains(user)).map(|(name, _)| name.clone()).collect()
    }

    /// The groups with people in `room`, for `user`, who must be in it.
    pub fn groups_in(&self, user: &str, room: &str) -> Result<Vec<Group>, ServerError> {
        in_room(&self.server, user, room)
    }
}

fn in_room(server: &Server, user: &str, slug: &str) -> Result<Vec<Group>, ServerError> {
    let room = server.room(slug)?;
    // As for a room that is not there: whether there is one is not for them to know.
    room.role(user).ok_or(ServerError::NoSuchRoom)?;
    let seen = |(name, people): (&String, &std::collections::BTreeSet<String>)| {
        let here = people.iter().filter(|person| room.role(person).is_some()).count();
        let here = u32::try_from(here).unwrap_or(u32::MAX);
        (here > 0).then(|| Group { name: name.clone(), here, mine: people.contains(user) })
    };
    Ok(server.groups().iter().filter_map(seen).collect())
}

/// One change to `groups`, on a live request and on replay alike.
pub(crate) fn apply(groups: &mut Groups, name: &str, person: &str, on: bool) {
    if on {
        groups.entry(name.to_owned()).or_default().insert(person.to_owned());
    } else if let Some(people) = groups.get_mut(name) {
        people.remove(person);
        if people.is_empty() {
            groups.remove(name);
        }
    }
}
