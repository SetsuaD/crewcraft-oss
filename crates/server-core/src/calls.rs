//! Calls on the chat server, the control plane (docs/CALLS.md "Call records and liveness", task T360a1): who started
//! and joined each call, who is in it now, liveness, the room's history lines, and missed calls. No media: that is the
//! media server's (later tasks).
//!
//! Owns: `Calls` (the state, rebuilt from the journal), the call journal records' replay (`replay`, called by
//! `DurableServer::open`), and `DurableServer::call_start/join/heartbeat/leave`, `sweep_calls`, `drop_from_calls`,
//! `open_call`, `missed_calls`, `past_calls`. `attendance` reads each call's `stays`. Calls `server::Server` (membership,
//! history lines), `durable` (records) and `media` (every leave and end is a `MediaEvent` for the media server, task T360b2).
//!
//! Heartbeats are not journaled (one every 20 seconds per person would fill the journal); after a restart each person
//! still in an open call counts from their last journaled join, so a call nobody returns to is closed then.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crewcraft_proto::call_history::{MAX_LISTED_CALLS, PastCall};

use crate::durable::{DurableError, DurableServer};
use crate::media::MediaEvent;
use crate::op::Op;
use crate::server::Server;

/// A person with no heartbeat for this long has left the call, at their last heartbeat (REQUIREMENTS 2.5).
pub const HEARTBEAT_TIMEOUT_MS: u64 = 75_000;

/// One call, open or ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub id: u64,
    pub room: String,
    pub video: bool,
    pub started_by: String,
    pub started_ms: u64,
    /// The cursor of the room's "started a call" line.
    pub start_cursor: u64,
    pub ended_ms: Option<u64>,
    /// Everyone who was ever in it.
    pub joined: BTreeSet<String>,
    /// Who was in it when, in the order they came; somebody who came back has several (task T557).
    pub stays: Vec<Stay>,
    /// Who is in it now, with their last heartbeat.
    pub present: BTreeMap<String, u64>,
    /// The guests who are in it now, with when they last asked (task T370k). They keep no call open. Not journaled.
    pub guests: BTreeMap<String, u64>,
    /// The call key each present person and guest published (task T360d2). Not journaled: after a restart clients publish again.
    pub keys: BTreeMap<String, [u8; 32]>,
    /// Sealed sender keys waiting for their recipient, by (recipient, sender, kid) (task T360d2).
    pub sealed: BTreeMap<(String, String, u64), Vec<u8>>,
    /// Raised hands and what else people do in it (task T510). Not journaled either.
    pub acts: crate::call_acts::Acts,
    /// Who may be heard and seen in it (task T565).
    pub roles: crate::call_roles::Roles,
    /// The small groups it is split into (task T652).
    pub groups: crate::call_groups::Groups,
}

/// One time that a person was in a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stay {
    pub person: String,
    pub from_ms: u64,
    /// `None` while they are in it.
    pub until_ms: Option<u64>,
}

/// The most key ids a sender keeps sealed for one recipient: older ones are dropped as new ones arrive (rotation).
pub const MAX_KIDS_PER_PAIR: usize = 8;

/// Every call, by id, and each room's open call.
#[derive(Debug, Clone, Default)]
pub struct Calls {
    pub(crate) next: u64,
    calls: BTreeMap<u64, Call>,
    open: HashMap<String, u64>,
}

/// One of a sender's keys sealed to one participant of a call (task T360d2): who it is for, its key id, and the sealed
/// bytes only that participant can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedKey<'a> {
    pub to: &'a str,
    pub kid: u64,
    pub sealed: Vec<u8>,
}

/// A call I missed (REQUIREMENTS 2.5): dated by when it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissedCall {
    pub room: String,
    pub call: u64,
    pub started_by: String,
    pub ended_ms: u64,
}

/// Why a call request was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// Not a member of the room, or no such room.
    NotMember,
    /// A Guest starting a call, or an archive room.
    NotAllowed,
    /// No such open call in this room, or the person is not in it (for a heartbeat or leave): the client leaves.
    NoSuchCall,
    /// Somebody to be rung is not in the room.
    NoSuchPerson,
    /// A media credential could not be issued (a name too long to carry, or the media key failed); task T360b2.
    MediaUnusable,
    Durable(DurableError),
}

impl Calls {
    /// Everybody who is in a call now.
    pub(crate) fn present(&self) -> BTreeSet<&str> {
        self.open.values().filter_map(|call| self.calls.get(call)).flat_map(|call| call.present.keys().map(String::as_str)).collect()
    }

    /// Every call there was, oldest first.
    pub(crate) fn every(&self) -> impl Iterator<Item = &Call> {
        self.calls.values()
    }

    pub(crate) fn get(&self, call: u64) -> Option<&Call> {
        self.calls.get(&call)
    }

    pub(crate) fn start(&mut self, room: &str, actor: &str, video: bool, now_ms: u64, start_cursor: u64) -> u64 {
        self.next += 1;
        let id = self.next;
        let call = Call {
            id,
            room: room.to_owned(),
            video,
            started_by: actor.to_owned(),
            started_ms: now_ms,
            start_cursor,
            ended_ms: None,
            joined: BTreeSet::from([actor.to_owned()]),
            stays: vec![Stay { person: actor.to_owned(), from_ms: now_ms, until_ms: None }],
            present: BTreeMap::from([(actor.to_owned(), now_ms)]),
            guests: BTreeMap::new(),
            keys: BTreeMap::new(),
            sealed: BTreeMap::new(),
            acts: Default::default(),
            roles: Default::default(),
            groups: Default::default(),
        };
        self.calls.insert(id, call);
        self.open.insert(room.to_owned(), id);
        id
    }

    pub(crate) fn open_in(&self, room: &str, call: u64) -> Option<&Call> {
        self.open.get(room).filter(|id| **id == call).and_then(|id| self.calls.get(id))
    }

    pub(crate) fn has_open(&self, room: &str) -> bool {
        self.open.contains_key(room)
    }

    pub(crate) fn open_in_mut(&mut self, room: &str, call: u64) -> Option<&mut Call> {
        let id = *self.open.get(room).filter(|id| **id == call)?;
        self.calls.get_mut(&id)
    }

    fn end(&mut self, call: u64, ended_ms: u64) {
        if let Some(record) = self.calls.get_mut(&call) {
            record.ended_ms = Some(ended_ms);
            record.present.clear();
            record.guests.clear();
            record.keys.clear();
            record.sealed.clear();
            record.acts = Default::default();
            // With them, a call that is over would still have limits to tell.
            record.roles = Default::default();
            record.groups = Default::default();
            self.open.remove(&record.room);
        }
    }
}

/// How long a call lasted, as the history line says it: "under a minute", "1 min", "12 min", "1 h 5 min".
pub fn duration_text(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        0 => "under a minute".to_owned(),
        1..=59 => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

fn end_line(call: &Call, ended_ms: u64) -> String {
    let people: Vec<&str> = call.joined.iter().map(String::as_str).collect();
    format!("call ended after {}: {}", duration_text(ended_ms.saturating_sub(call.started_ms)), people.join(", "))
}

/// `person` is in `call` from `now_ms`.
fn enter(call: &mut Call, person: String, now_ms: u64) {
    call.joined.insert(person.clone());
    call.stays.push(Stay { person: person.clone(), from_ms: now_ms, until_ms: None });
    call.present.insert(person, now_ms);
}

impl Call {
    /// `person` has the call key `key`. Another one than before means another device, or the same one again after it left:
    /// sealed keys to and from the one before are of no more use, and the key ids start again.
    pub(crate) fn publish(&mut self, person: &str, key: [u8; 32]) {
        if self.keys.insert(person.to_owned(), key).is_some_and(|before| before != key) {
            self.sealed.retain(|(to, from, _), _| to != person && from != person);
        }
    }

    /// Keep `from`'s sealed key for `to`, and at most `MAX_KIDS_PER_PAIR` of them, the oldest dropped first.
    pub(crate) fn leave_sealed(&mut self, to: &str, from: &str, kid: u64, sealed: Vec<u8>) {
        self.sealed.insert((to.to_owned(), from.to_owned(), kid), sealed);
        let kept: Vec<u64> = self.sealed.keys().filter(|(t, f, _)| t == to && f == from).map(|(_, _, k)| *k).collect();
        for old in kept.iter().take(kept.len().saturating_sub(MAX_KIDS_PER_PAIR)) {
            self.sealed.remove(&(to.to_owned(), from.to_owned(), *old));
        }
    }
}

/// Take `person` out of `call` at `at_ms`, with their key and every sealed key to or from them (task T360d2).
fn forget(call: &mut Call, person: &str, at_ms: u64) {
    call.present.remove(person);
    call.guests.remove(person);
    if let Some(stay) = call.stays.iter_mut().rev().find(|stay| stay.person == person) {
        stay.until_ms.get_or_insert(at_ms);
    }
    call.keys.remove(person);
    call.acts.forget(person);
    call.sealed.retain(|(to, from, _), _| to != person && from != person);
}

/// The result of `replay`: a call record applied, or any other record, handed back untouched.
pub(crate) enum Replayed {
    Done,
    NotCall(Op),
}

/// Apply a call record at start-up, as the call that wrote it did. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, calls: &mut Calls, op: Op) -> Result<Replayed, ()> {
    match op {
        Op::CallStart { slug, call, actor, video, now_ms } => {
            let cursor = server.call_line(&slug, &actor, call, false, "started a call").map_err(|_| ())?;
            if calls.start(&slug, &actor, video, now_ms, cursor) != call {
                return Err(());
            }
            Ok(Replayed::Done)
        }
        Op::CallJoin { slug, call, actor, now_ms } => {
            enter(calls.open_in_mut(&slug, call).ok_or(())?, actor, now_ms);
            Ok(Replayed::Done)
        }
        Op::CallLeave { slug, call, actor, now_ms } => {
            forget(calls.open_in_mut(&slug, call).ok_or(())?, &actor, now_ms);
            Ok(Replayed::Done)
        }
        Op::CallEnd { slug, call, ended_ms } => {
            let record = calls.open_in(&slug, call).ok_or(())?.clone();
            server.call_line(&slug, &record.started_by, call, true, &end_line(&record, ended_ms)).map_err(|_| ())?;
            calls.end(call, ended_ms);
            Ok(Replayed::Done)
        }
        Op::CallRoles { slug, call, only, presenters, .. } => {
            calls.open_in_mut(&slug, call).ok_or(())?.roles.set(only, &presenters);
            Ok(Replayed::Done)
        }
        Op::CallGroups { slug, call, ends_ms, places, .. } => {
            calls.open_in_mut(&slug, call).ok_or(())?.groups.set(ends_ms, &places);
            Ok(Replayed::Done)
        }
        other => Ok(Replayed::NotCall(other)),
    }
}

impl DurableServer {
    /// Start a call in `slug`, or join its open call (task T360a1). A member who may post starts one; an archive room
    /// has none. Returns the call's id.
    pub fn call_start(&mut self, slug: &str, actor: &str, video: bool, now_ms: u64) -> Result<u64, CallError> {
        self.check_alive().map_err(CallError::Durable)?;
        self.sweep_calls(now_ms).map_err(CallError::Durable)?;
        let room = self.server.room(slug).map_err(|_| CallError::NotMember)?;
        if room.role(actor).is_none() {
            return Err(CallError::NotMember);
        }
        if let Some(&open) = self.calls.open.get(slug) {
            if self.is_guest_call(open) {
                return Err(CallError::NotAllowed);
            }
            return self.call_join(slug, actor, open, now_ms).map(|()| open);
        }
        if room.is_read_only() || room.role(actor) == Some(crate::room::Role::Guest) {
            return Err(CallError::NotAllowed);
        }
        let call = self.calls.next + 1;
        let cursor = self.server.call_line(slug, actor, call, false, "started a call").map_err(|e| CallError::Durable(DurableError::Server(e)))?;
        self.record(&Op::CallStart { slug: slug.to_owned(), call, actor: actor.to_owned(), video, now_ms }).map_err(CallError::Durable)?;
        self.calls.start(slug, actor, video, now_ms, cursor);
        Ok(call)
    }

    /// Join the open call `call` of `slug` (task T360a1). Joining a call one is already in is a heartbeat.
    pub fn call_join(&mut self, slug: &str, actor: &str, call: u64, now_ms: u64) -> Result<(), CallError> {
        self.check_alive().map_err(CallError::Durable)?;
        self.member(slug, actor)?;
        let record = self.calls.open_in(slug, call).ok_or(CallError::NoSuchCall)?;
        if self.is_guest_call(call) && !record.present.contains_key(actor) {
            return Err(CallError::NotAllowed);
        }
        self.call_join_for_meeting(slug, actor, call, now_ms)
    }

    pub(crate) fn call_join_for_meeting(&mut self, slug: &str, actor: &str, call: u64, now_ms: u64) -> Result<(), CallError> {
        self.check_alive().map_err(CallError::Durable)?;
        self.member(slug, actor)?;
        let record = self.calls.open_in(slug, call).ok_or(CallError::NoSuchCall)?;
        if record.present.contains_key(actor) {
            self.call_heartbeat(slug, actor, call, now_ms)?;
            if let Some(record) = self.calls.open_in_mut(slug, call) {
                record.acts.joined(actor);
            }
            return Ok(());
        }
        self.record(&Op::CallJoin { slug: slug.to_owned(), call, actor: actor.to_owned(), now_ms }).map_err(CallError::Durable)?;
        if let Some(record) = self.calls.open_in_mut(slug, call) {
            enter(record, actor.to_owned(), now_ms);
            record.acts.joined(actor);
        }
        Ok(())
    }

    /// A heartbeat from `actor` in call `call` of `slug` (task T360a1). `NoSuchCall` when the call ended or the person
    /// is no longer in it; `NotMember` when they are no longer in the room. Either way the client leaves and says why.
    pub fn call_heartbeat(&mut self, slug: &str, actor: &str, call: u64, now_ms: u64) -> Result<(), CallError> {
        self.check_alive().map_err(CallError::Durable)?;
        self.sweep_calls(now_ms).map_err(CallError::Durable)?;
        self.member(slug, actor)?;
        let record = self.calls.open_in_mut(slug, call).ok_or(CallError::NoSuchCall)?;
        let seen = record.present.get_mut(actor).ok_or(CallError::NoSuchCall)?;
        *seen = (*seen).max(now_ms);
        Ok(())
    }

    /// `actor` leaves call `call` of `slug` at `now_ms` (task T360a1). The call ends when the last person leaves.
    pub fn call_leave(&mut self, slug: &str, actor: &str, call: u64, now_ms: u64) -> Result<(), CallError> {
        self.check_alive().map_err(CallError::Durable)?;
        let record = self.calls.open_in(slug, call).ok_or(CallError::NoSuchCall)?;
        if !record.present.contains_key(actor) {
            return Err(CallError::NoSuchCall);
        }
        self.leave_at(slug, actor, call, now_ms).map_err(CallError::Durable)
    }

    fn leave_at(&mut self, slug: &str, actor: &str, call: u64, at_ms: u64) -> Result<(), DurableError> {
        self.record(&Op::CallLeave { slug: slug.to_owned(), call, actor: actor.to_owned(), now_ms: at_ms })?;
        let Some(record) = self.calls.open_in_mut(slug, call) else { return Ok(()) };
        forget(record, actor, at_ms);
        let ended = record.present.is_empty().then(|| record.clone());
        // Out of the call means out of its media at once (task T360b2).
        self.media.push(MediaEvent::DropPerson { call, person: actor.to_owned() });
        if let Some(record) = ended {
            self.server.call_line(slug, &record.started_by, call, true, &end_line(&record, at_ms)).map_err(DurableError::Server)?;
            self.record(&Op::CallEnd { slug: slug.to_owned(), call, ended_ms: at_ms })?;
            self.calls.end(call, at_ms);
            self.media.push(MediaEvent::EndCall { call });
        }
        Ok(())
    }

    /// Take everyone whose last heartbeat is older than `HEARTBEAT_TIMEOUT_MS` out of their call, at that heartbeat;
    /// a call left empty ends at its last heartbeat (REQUIREMENTS 2.5). Also takes out anyone no longer in the room.
    pub fn sweep_calls(&mut self, now_ms: u64) -> Result<(), DurableError> {
        self.sweep_guest_links(now_ms)?;
        let mut gone: Vec<(String, String, u64, u64)> = Vec::new();
        for call in self.calls.calls.values().filter(|call| call.ended_ms.is_none()) {
            let room = self.server.room(&call.room).ok();
            for (person, seen) in &call.present {
                let left_room = room.is_none_or(|room| room.role(person).is_none());
                if left_room || now_ms.saturating_sub(*seen) > HEARTBEAT_TIMEOUT_MS {
                    gone.push((call.room.clone(), person.clone(), call.id, *seen));
                }
            }
        }
        // Oldest first, so a call's end is the last heartbeat of the last to go.
        gone.sort_by_key(|(_, _, _, seen)| *seen);
        for (slug, person, call, seen) in gone {
            self.leave_at(&slug, &person, call, seen)?;
        }
        self.end_call_groups(now_ms)?;
        // A guest who no longer asks is out of the call, and still let in: they can come back (task T370k).
        let open = self.calls.calls.values().filter(|call| call.ended_ms.is_none());
        let away = |seen: &u64| now_ms.saturating_sub(*seen) > HEARTBEAT_TIMEOUT_MS;
        let silent: Vec<(u64, String)> =
            open.flat_map(|call| call.guests.iter().filter(|(_, seen)| away(seen)).map(|(guest, _)| (call.id, guest.clone()))).collect();
        for (call, guest) in silent {
            self.drop_guest(call, guest);
        }
        Ok(())
    }

    /// Take a guest out of `call` and its media, and everybody's sender keys for them with it (task T370k).
    pub(crate) fn drop_guest(&mut self, call: u64, guest: String) {
        if let Some(record) = self.calls.calls.get_mut(&call) {
            // A guest has no stay here, so there is no time to say: `guests` knows when they came and went.
            forget(record, &guest, 0);
        }
        self.media.push(MediaEvent::DropPerson { call, person: guest });
    }

    /// Take `person` out of every open call now (task T360b2): they lost the right to be in any, such as when their
    /// devices are revoked or the authorizer withdraws their access. Returns how many calls they left.
    pub fn drop_from_calls(&mut self, person: &str, now_ms: u64) -> Result<usize, DurableError> {
        self.check_alive()?;
        let calls: Vec<(String, u64)> = self
            .calls
            .calls
            .values()
            .filter(|call| call.ended_ms.is_none() && call.present.contains_key(person))
            .map(|call| (call.room.clone(), call.id))
            .collect();
        for (slug, call) in &calls {
            self.leave_at(slug, person, *call, now_ms)?;
        }
        Ok(calls.len())
    }

    /// Publish `actor`'s call key for `call` (task T360d2): only someone in the call.
    pub fn call_key(&mut self, slug: &str, actor: &str, call: u64, public: [u8; 32], now_ms: u64) -> Result<(), CallError> {
        self.call_heartbeat(slug, actor, call, now_ms)?;
        if let Some(record) = self.calls.open_in_mut(slug, call) {
            record.publish(actor, public);
        }
        Ok(())
    }

    /// Leave `actor`'s sealed key for its recipient to collect (task T360d2). Both must be in the call; the recipient may
    /// be a guest (task T370k).
    pub fn call_seal(&mut self, slug: &str, actor: &str, call: u64, key: SealedKey<'_>, now_ms: u64) -> Result<(), CallError> {
        let SealedKey { to, kid, sealed } = key;
        self.call_heartbeat(slug, actor, call, now_ms)?;
        let record = self.calls.open_in_mut(slug, call).ok_or(CallError::NoSuchCall)?;
        if !(record.present.contains_key(to) || record.guests.contains_key(to)) || to == actor {
            return Err(CallError::NoSuchCall);
        }
        record.leave_sealed(to, actor, kid, sealed);
        Ok(())
    }

    /// The open call of `slug`, if any.
    pub fn open_call(&self, slug: &str) -> Option<&Call> {
        self.calls.open.get(slug).and_then(|id| self.calls.calls.get(id))
    }

    /// The call with this id, open or ended.
    pub fn call(&self, call: u64) -> Option<&Call> {
        self.calls.calls.get(&call)
    }

    /// Every call there was in `slug`, the oldest first.
    pub(crate) fn calls_in<'a>(&'a self, slug: &'a str) -> impl Iterator<Item = &'a Call> {
        self.calls.calls.values().filter(move |call| call.room == slug)
    }

    /// The calls `user` missed (REQUIREMENTS 2.5), newest end first: in a room they are still in, started by someone
    /// else after they joined the room, ended, and never joined by them.
    pub fn missed_calls(&self, user: &str) -> Vec<MissedCall> {
        let mut missed: Vec<MissedCall> = self
            .calls
            .calls
            .values()
            .filter(|call| self.missed(call, user))
            .filter_map(|call| {
                Some(MissedCall { room: call.room.clone(), call: call.id, started_by: call.started_by.clone(), ended_ms: call.ended_ms? })
            })
            .collect();
        missed.sort_by(|a, b| b.ended_ms.cmp(&a.ended_ms).then(a.call.cmp(&b.call)));
        missed
    }

    fn missed(&self, call: &Call, user: &str) -> bool {
        let started_since = || self.joined_room_at(&call.room, user).is_some_and(|joined| joined < call.start_cursor);
        call.ended_ms.is_some() && !call.joined.contains(user) && !self.is_guest_call(call.id) && started_since()
    }

    /// The calls of `user`'s rooms that started before call `before` (0: the newest), newest first, and whether there are
    /// older ones (task T480): every call they were in, and every other one that started since they came to the room.
    /// With `missed`, only those they missed. A guest meeting's call is listed for those who were in it.
    pub fn past_calls(&self, user: &str, missed: bool, before: u64) -> (Vec<PastCall>, bool) {
        let below = if before == 0 { u64::MAX } else { before };
        let theirs = |call: &&Call| {
            let joined = call.joined.contains(user) && self.joined_room_at(&call.room, user).is_some();
            self.missed(call, user) || !missed && (joined || self.goes_on(call, user))
        };
        let mut calls: Vec<PastCall> = self
            .calls
            .calls
            .range(..below)
            .rev()
            .map(|(_, call)| call)
            .filter(theirs)
            .take(MAX_LISTED_CALLS + 1)
            .map(|call| PastCall {
                call: call.id,
                room: call.room.clone(),
                started_by: call.started_by.clone(),
                video: call.video,
                joined: call.joined.contains(user),
                missed: self.missed(call, user),
                started_ms: call.started_ms,
                ended_ms: call.ended_ms,
                people: u16::try_from(call.joined.len()).unwrap_or(u16::MAX),
            })
            .collect();
        let more = calls.len() > MAX_LISTED_CALLS;
        calls.truncate(MAX_LISTED_CALLS);
        (calls, more)
    }

    /// A call of one of `user`'s rooms that they can still join.
    fn goes_on(&self, call: &Call, user: &str) -> bool {
        call.ended_ms.is_none() && !self.is_guest_call(call.id) && self.joined_room_at(&call.room, user).is_some()
    }

    /// The current membership's durable join cursor, unaffected by event-tail eviction (T347).
    fn joined_room_at(&self, slug: &str, user: &str) -> Option<u64> {
        let room = self.server.room(slug).ok()?;
        room.joined_at(user)
    }

    fn member(&self, slug: &str, actor: &str) -> Result<(), CallError> {
        match self.server.room(slug) {
            Ok(room) if room.role(actor).is_some() => Ok(()),
            _ => Err(CallError::NotMember),
        }
    }
}
