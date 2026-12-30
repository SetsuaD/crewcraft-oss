//! Room membership and what each role may do. Task T111.

use std::collections::BTreeMap;

/// Roles in increasing power: `Guest < Member < Admin < Owner`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Guest,
    Member,
    Admin,
    Owner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomError {
    /// The actor, or the user acted on, is not in the room.
    NotMember,
    Forbidden,
    AlreadyMember,
    /// The room would be left without an Owner.
    LastOwner,
}

#[derive(PartialEq, Eq)]
pub struct Room {
    members: BTreeMap<String, Role>,
}

impl Room {
    /// A new room whose only member is `owner`, as Owner.
    pub fn new(owner: &str) -> Self {
        let mut members = BTreeMap::new();
        members.insert(owner.to_string(), Role::Owner);
        Self { members }
    }

    pub fn role(&self, user: &str) -> Option<Role> {
        self.members.get(user).copied()
    }

    /// `actor` adds `user` with `role`. Checks, in order: actor not a member is `NotMember`; user already in is
    /// `AlreadyMember`; then the actor must be an Admin or Owner and may only grant a role below its own (an Owner may
    /// also grant Owner), else `Forbidden`.
    pub fn add(&mut self, actor: &str, user: &str, role: Role) -> Result<(), RoomError> {
        self.may_add(actor, user, role)?;
        self.members.insert(user.to_string(), role);
        Ok(())
    }

    /// Whether `add` would accept this, changing nothing.
    pub fn may_add(&self, actor: &str, user: &str, role: Role) -> Result<(), RoomError> {
        let actor_role = *self.members.get(actor).ok_or(RoomError::NotMember)?;
        if self.members.contains_key(user) {
            return Err(RoomError::AlreadyMember);
        }
        if actor_role < Role::Admin {
            return Err(RoomError::Forbidden);
        }
        if actor_role != Role::Owner && role >= actor_role {
            return Err(RoomError::Forbidden);
        }
        Ok(())
    }

    /// `actor` removes `user`. Checks, in order: either one not a member is `NotMember`. Anyone may remove themselves
    /// (leave). Otherwise the actor must be an Admin or Owner and outrank the user (an Owner may remove another Owner),
    /// else `Forbidden`. Removing the room's only Owner is `LastOwner`, whoever asks.
    pub fn remove(&mut self, actor: &str, user: &str) -> Result<(), RoomError> {
        self.may_remove(actor, user)?;
        self.members.remove(user);
        Ok(())
    }

    /// Whether `remove` would accept this, changing nothing.
    pub fn may_remove(&self, actor: &str, user: &str) -> Result<(), RoomError> {
        let actor_role = *self.members.get(actor).ok_or(RoomError::NotMember)?;
        let user_role = *self.members.get(user).ok_or(RoomError::NotMember)?;

        if actor == user {
            if user_role == Role::Owner && self.owner_count() == 1 {
                return Err(RoomError::LastOwner);
            }
            return Ok(());
        }

        if actor_role < Role::Admin {
            return Err(RoomError::Forbidden);
        }
        if actor_role != Role::Owner && user_role >= actor_role {
            return Err(RoomError::Forbidden);
        }
        Ok(())
    }

    /// `actor` changes `user`'s role. Checks, in order: either one not a member is `NotMember`; the actor must be an
    /// Admin or Owner; an Admin must outrank both the user's current role and the new one (an Owner may set any role),
    /// else `Forbidden`; demoting the room's only Owner is `LastOwner`.
    pub fn set_role(&mut self, actor: &str, user: &str, role: Role) -> Result<(), RoomError> {
        self.may_set_role(actor, user, role)?;
        self.members.insert(user.to_string(), role);
        Ok(())
    }

    /// Whether `set_role` would accept this, changing nothing.
    pub fn may_set_role(&self, actor: &str, user: &str, role: Role) -> Result<(), RoomError> {
        let actor_role = *self.members.get(actor).ok_or(RoomError::NotMember)?;
        let user_role = *self.members.get(user).ok_or(RoomError::NotMember)?;

        if actor_role < Role::Admin {
            return Err(RoomError::Forbidden);
        }

        if actor_role == Role::Admin && (user_role >= actor_role || role >= actor_role) {
            return Err(RoomError::Forbidden);
        }

        if user_role == Role::Owner && role < Role::Owner && self.owner_count() == 1 {
            return Err(RoomError::LastOwner);
        }

        Ok(())
    }

    /// Make `people`, with their roles, the members of this channel in place of those it has, but for the ones `apart`
    /// stay in it (task T533). No role is asked: they are the people of the team, whose own room has the rules.
    pub(crate) fn copy(&mut self, people: &BTreeMap<String, Role>, apart: impl Fn(&str) -> bool) {
        self.members.retain(|member, _| apart(member));
        self.members.extend(people.iter().map(|(person, role)| (person.clone(), *role)));
    }

    fn owner_count(&self) -> usize {
        self.members.values().filter(|r| **r == Role::Owner).count()
    }

    /// Members and above may post; Guests may only read; non-members may do neither.
    pub fn can_post(&self, user: &str) -> bool {
        self.role(user).is_some_and(|r| r >= Role::Member)
    }

    /// Every member and role, sorted by name.
    pub fn members(&self) -> Vec<(String, Role)> {
        self.members.iter().map(|(k, v)| (k.clone(), *v)).collect()
    }
}
