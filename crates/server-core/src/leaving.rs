//! Taking a person who left out of the rooms they are in (task T507).
//!
//! Owns: `DurableServer::leave_every_room`: which rooms that means, and who owns a room after its last owner left. Called
//! by the server program's `person_admin`, which ends the person's sign-in first. The changes themselves are those of
//! `members`: the same records, lines and call and guest link rules, written in the person's own name, since every member
//! may leave. They are also taken out of the named groups (`people_groups`).

use crewcraft_proto::members::{Changes, MemberChange};
use crewcraft_proto::teams::ChannelKind;

use crate::durable::{DurableError, DurableServer};
use crate::members::{self, changes_of};
use crate::new_room::People;
use crate::op::Op;
use crate::room::Role;
use crate::teams;

/// What `leave_every_room` did, or would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Left {
    /// Rooms the person was taken out of. A team is one of them, whatever its channels but the private ones, which count.
    pub rooms: usize,
    /// Of those, the rooms that got another owner, with that person's address.
    pub handed: Vec<(String, String)>,
    /// Rooms the person still owns, because nobody else there can sign in and become the owner.
    pub kept: Vec<String>,
    /// Direct messages, their own notes and archives, which stay as they are.
    pub conversations: usize,
}

impl DurableServer {
    /// Take `person` out of every room whose people can change. A room that would be left without an owner among `known`
    /// first gets one: `successor` when they are a member there, otherwise an admin, otherwise a member, the first by
    /// address. A guest never becomes an owner. A private channel nobody else can own is left with the team, and then has whom
    /// `teams::follow` leaves in it. With `dry_run` nothing changes. `person` need not be one of `known`.
    pub fn leave_every_room(
        &mut self,
        person: &str,
        successor: Option<&str>,
        known: &dyn People,
        dry_run: bool,
        now_ms: u64,
    ) -> Result<Left, DurableError> {
        self.check_alive()?;
        let mut left = Left::default();
        let mut rooms: Vec<String> = self.server.rooms_of(person).into_iter().map(|room| room.slug).collect();
        // Private channels before the teams, which take the person out of them too (task T536).
        rooms.sort_by_key(|slug| teams::kind_of(&self.server, slug) != Some(ChannelKind::Private));
        for slug in rooms {
            // Whoever leaves a team's General room, which is one of these rooms too, leaves its channels (task T533).
            let kind = teams::kind_of(&self.server, &slug);
            if kind == Some(ChannelKind::Whole) {
                continue;
            }
            let changes = changes_of(&self.server, &slug);
            if changes == Changes::Fixed {
                left.conversations += 1;
                continue;
            }
            let room = self.server.room(&slug).map_err(DurableError::Server)?;
            let others: Vec<(String, Role)> =
                room.members().into_iter().filter(|(member, _)| member != person && known.includes(member) && !known.is_expected(member)).collect();
            let mut next = None;
            if room.role(person) == Some(Role::Owner) && !others.iter().any(|(_, role)| *role == Role::Owner) {
                let may_own = |role: Role| others.iter().filter(move |(_, has)| *has == role).map(|(member, _)| member);
                let mut named =
                    others.iter().filter(|(member, role)| *role != Role::Guest && Some(member.as_str()) == successor).map(|(member, _)| member);
                next = named.next().or_else(|| may_own(Role::Admin).min()).or_else(|| may_own(Role::Member).min()).cloned();
                // A room that was a direct message keeps its roles, and so its owner.
                if next.is_none() || changes == Changes::RemovalOnly {
                    left.kept.extend((kind != Some(ChannelKind::Private)).then_some(slug));
                    continue;
                }
            }
            left.rooms += 1;
            if !dry_run {
                self.close_guest_links_with(&slug, person, person, now_ms)?;
                if let Some(next) = &next {
                    self.change_and_record(&slug, person, next, MemberChange::MakeOwner, now_ms)?;
                }
                self.change_and_record(&slug, person, person, MemberChange::Remove, now_ms)?;
            }
            left.handed.extend(next.map(|next| (slug, next)));
        }
        if !dry_run {
            // Out of the calls of those rooms, and of a direct message that stays.
            self.drop_from_calls(person, now_ms)?;
            self.take_out_of_groups(person)?;
        }
        Ok(left)
    }

    /// Make a change to who is in a room, or what they may do there, and record it. The cursor of its line.
    pub(crate) fn change_and_record(
        &mut self,
        slug: &str,
        actor: &str,
        person: &str,
        change: MemberChange,
        now_ms: u64,
    ) -> Result<u64, DurableError> {
        let cursor = members::apply(&mut self.server, slug, actor, person, change).map_err(DurableError::Server)?;
        self.record(&Op::Member { slug: slug.to_owned(), actor: actor.to_owned(), person: person.to_owned(), change, now_ms })?;
        Ok(cursor)
    }
}
