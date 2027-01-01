//! Making a group room and finding the people to put in it (T317, REQUIREMENTS 2.2 "Group rooms").
//!
//! Owns: `People`, who has an account here (`account_store::AccountStore` answers it), `DurableServer::create_group`,
//! and the replay of its record (`replay`, called by `DurableServer::open`). Called by `connection`. Calls
//! `server::Server` (rooms, members) and `durable` (records). The wire is `crewcraft_proto::new_room`.
//!
//! The room and its members are one record, so a restart never finds a room without its people.

use std::collections::{BTreeSet, HashMap};

use crewcraft_proto::new_room::{FoundPeople, MAX_PEOPLE};

use crate::account_store::{AccountStore, AppendLog};
use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::room::Role;
use crate::room_name::{self, NameError};
use crate::server::{Server, ServerError};
use crate::service;

/// The most group rooms one person makes in a day. Nobody is asked before they are put in a room, so this bounds how
/// far one account can fill the others' room lists.
pub const MAX_ROOMS_A_DAY: usize = 30;
const DAY_MS: u64 = 86_400_000;

/// The people who can be put in a room: those with an account who can still use the server, and those who were named
/// before their first sign-in (task T497).
pub trait People {
    /// Whether the person with exactly this address is one of them.
    fn includes(&self, email: &str) -> bool;
    /// Those whose address contains `query`, ignoring case, in order: at most `MAX_PEOPLE`, without `asking`.
    fn find(&self, query: &str, asking: &str) -> FoundPeople;
    /// All of them, in order.
    fn everyone(&self) -> Vec<&str> {
        Vec::new()
    }
    /// Whether the person with exactly this address was named and has no account yet (task T497). Nobody can make them the
    /// owner of a room.
    fn is_expected(&self, _email: &str) -> bool {
        false
    }
    /// All of those.
    fn expected(&self) -> Vec<&str> {
        Vec::new()
    }
    /// Whether this is the address of a service people may write to directly (task T552). It is not one of the people:
    /// nobody can put it in a room, though a search finds it.
    fn takes_messages(&self, _address: &str) -> bool {
        false
    }
    /// Whether this is the address of a service that may read rooms it is not in (task T554).
    fn service_looks(&self, _address: &str) -> bool {
        false
    }
    /// Whether any service may, which people are told (task T554).
    fn any_service_looks(&self) -> bool {
        false
    }
    /// Whether the person with exactly this address is a moderator of the server (task T486).
    fn moderates(&self, _email: &str) -> bool {
        false
    }
    /// Whether the person with exactly this address is an administrator of the server (task T572).
    fn administers(&self, _email: &str) -> bool {
        false
    }
    /// Whether anybody is a moderator.
    fn anyone_moderates(&self) -> bool {
        false
    }
}

/// Nobody, for a server run without accounts.
pub struct Nobody;

impl People for Nobody {
    fn includes(&self, _: &str) -> bool {
        false
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

/// Everyone who was named before their first sign-in, and everyone with an account but for those whose every device was revoked and, on a server with an external authorizer,
/// those it denied or gave no use. A refusal stays stored when the authorizer is taken away, but then keeps nobody out.
pub struct Accounts<'a, L: AppendLog> {
    pub store: &'a AccountStore<L>,
    pub authorizer: bool,
}

impl<L: AppendLog> People for Accounts<'_, L> {
    fn includes(&self, email: &str) -> bool {
        self.store.can_take_part(email, self.authorizer) || self.is_expected(email)
    }

    fn find(&self, query: &str, asking: &str) -> FoundPeople {
        let query = query.trim().to_lowercase();
        let services: Vec<String> = self.store.services().into_iter().map(|(name, _)| service::address(&name)).collect();
        let everyone = self.store.emails().chain(self.store.expected()).chain(services.iter().map(String::as_str));
        let everyone: BTreeSet<&str> = everyone.collect();
        let is_one = |address: &str| self.includes(address) || self.takes_messages(address);
        let mut matching = everyone.into_iter().filter(|email| *email != asking && email.contains(&query) && is_one(email));
        let mut people: Vec<String> = matching.by_ref().take(MAX_PEOPLE).map(str::to_owned).collect();
        let more = matching.next().is_some();
        // Someone's whole address finds them, however many longer ones contain it. Not among the first, it comes after
        // them, so the order holds.
        if more && query != asking && is_one(&query) && !people.contains(&query) {
            people.pop();
            people.push(query);
        }
        FoundPeople { people, more }
    }

    fn everyone(&self) -> Vec<&str> {
        let everyone: BTreeSet<&str> = self.store.emails().chain(self.store.expected()).filter(|email| self.includes(email)).collect();
        everyone.into_iter().collect()
    }

    fn is_expected(&self, email: &str) -> bool {
        self.store.expects(email)
    }

    fn expected(&self) -> Vec<&str> {
        self.store.expected().collect()
    }

    fn takes_messages(&self, address: &str) -> bool {
        self.store.takes_messages(address)
    }

    fn service_looks(&self, address: &str) -> bool {
        self.store.service_looks(address)
    }

    fn any_service_looks(&self) -> bool {
        self.store.any_service_looks()
    }

    fn moderates(&self, email: &str) -> bool {
        self.store.moderates(email, self.authorizer)
    }

    fn administers(&self, email: &str) -> bool {
        self.store.administers(email, self.authorizer)
    }

    fn anyone_moderates(&self) -> bool {
        self.store.emails().any(|email| self.moderates(email))
    }
}

/// Why a room was not made. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewRoomError {
    BadName(NameError),
    /// Someone named is not one of the server's people.
    NoSuchPerson,
    /// They made `MAX_ROOMS_A_DAY` rooms, or started `direct::MAX_DIRECTS_A_DAY` direct messages, in the last day.
    TooMany,
    /// The room could not be made, or the journal failed (the server is then poisoned).
    Durable(DurableError),
}

/// Apply a `CreateGroup` record at start-up, as the change that wrote it did: `None` once applied, any other record
/// handed back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::CreateGroup { owner, name, people, now_ms } => apply(server, &owner, &name, &people, now_ms).map(|_| None).map_err(|_| ()),
        other => Ok(Some(other)),
    }
}

/// Make the room one `CreateGroup` record describes, on a live request and on replay alike.
fn apply(server: &mut Server, owner: &str, name: &str, people: &[String], now_ms: u64) -> Result<String, ServerError> {
    let room = server.create_room(owner, name)?;
    for person in people {
        server.add_member(&room, owner, person, Role::Member)?;
    }
    server.rooms_made.entry(owner.to_owned()).or_default().push(now_ms);
    Ok(room)
}

/// How many of the times in `made` for `person` are in the day before `now_ms`, forgetting the older ones.
pub(crate) fn count_in_last_day(made: &mut HashMap<String, Vec<u64>>, person: &str, now_ms: u64) -> usize {
    let Some(times) = made.get_mut(person) else { return 0 };
    times.retain(|at| now_ms.saturating_sub(*at) < DAY_MS);
    times.len()
}

/// `people` in order, each once and without `owner`; `NoSuchPerson` when one is not among `known`.
pub(crate) fn others(owner: &str, people: &[String], known: &dyn People) -> Result<Vec<String>, NewRoomError> {
    let people: BTreeSet<&String> = people.iter().filter(|person| *person != owner).collect();
    if people.iter().all(|person| known.includes(person)) { Ok(people.into_iter().cloned().collect()) } else { Err(NewRoomError::NoSuchPerson) }
}

impl DurableServer {
    /// Make a group room named `name`, owned by `owner`, with `people` as members, and return its slug. Repeated people
    /// and `owner` count once. Checks, in order: the name, that everyone is one of `known`, and how many rooms `owner`
    /// made in the last day.
    pub fn create_group(&mut self, owner: &str, name: &str, people: &[String], known: &dyn People, now_ms: u64) -> Result<String, NewRoomError> {
        self.check_alive().map_err(NewRoomError::Durable)?;
        // Asked of the live request only, so a journal written before this rule still replays (task T319c).
        if name.chars().any(crewcraft_proto::room_details::hidden) {
            return Err(NewRoomError::BadName(NameError::ControlCharacter));
        }
        let name = room_name::validate(name).map_err(NewRoomError::BadName)?;
        let people = others(owner, people, known)?;
        if count_in_last_day(&mut self.server.rooms_made, owner, now_ms) >= MAX_ROOMS_A_DAY {
            return Err(NewRoomError::TooMany);
        }
        let room = apply(&mut self.server, owner, &name, &people, now_ms).map_err(|error| NewRoomError::Durable(DurableError::Server(error)))?;
        self.record(&Op::CreateGroup { owner: owner.to_owned(), name, people, now_ms }).map_err(NewRoomError::Durable)?;
        Ok(room)
    }
}
