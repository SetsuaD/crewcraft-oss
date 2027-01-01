//! A guest in the call of their meeting (docs/MEETINGS.md "Guests in the call", task T370k): their call key, the sender
//! keys they seal, and what they are told of the call.
//!
//! Owns: `GuestView`, the whole of what a guest is told at one moment, and `GuestAccess::publish_key`, `seal_keys` and
//! `view`, with `DurableServer::guest_view` for asking again without a rate token. Calls `calls` (keys, sealed keys, who
//! is there) and `guests` (the proof, admission). Called by the guest listener.
//!
//! A guest is told no address of anybody in the organization: a colleague is known to them by their call key, and by
//! the name their address begins with. Their being there is not journaled: after a restart they publish their key again.

use std::net::IpAddr;

use crewcraft_proto::guest::{GuestState, key_name, person, shown};
use crewcraft_proto::request::MAX_SEALED;

use crate::calls::Call;
use crate::durable::DurableServer;
use crate::guests::{GuestAccess, GuestError, GuestProof};

/// The most sender keys a guest seals in one request: more than there are people in a guest meeting's call.
pub const MAX_SEALS: usize = 64;

/// One of a guest's sender keys, sealed to somebody in the call.
pub struct GuestSeal {
    /// Who it is for, as `GuestPerson::id` says.
    pub to: String,
    pub kid: u64,
    pub sealed: Vec<u8>,
}

/// Somebody else in the call who published a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestPerson {
    /// `guest:<id>`, or the name of a colleague's call key: never an address.
    pub id: String,
    pub name: String,
    pub key: [u8; 32],
    /// In another small group than the guest (task T652).
    pub apart: bool,
}

/// A sender key sealed to the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestBox {
    pub from: String,
    pub kid: u64,
    pub sealed: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestCall {
    pub call: u64,
    pub video: bool,
    /// The guest's own key, while they are in the call: without it they publish one.
    pub mine: Option<[u8; 32]>,
    /// The small group the guest is in, 0 for none (task T652).
    pub group: u8,
    pub people: Vec<GuestPerson>,
    pub boxes: Vec<GuestBox>,
}

/// All that a guest is told at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestView {
    /// Who the guest is in the call.
    pub me: String,
    pub state: GuestState,
    /// The call, for a guest who was let in, once a colleague started it.
    pub call: Option<GuestCall>,
}

/// What a guest is told a colleague is called: the part of the address before the @, as a name.
fn spoken(address: &str) -> String {
    let words = address.split('@').next().unwrap_or_default().split(['.', '_', '-', '+']).filter(|word| !word.is_empty());
    let capital = |word: &str| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>())
    };
    words.filter_map(capital).collect::<Vec<_>>().join(" ")
}

fn id(person: &str, key: &[u8; 32]) -> String {
    if crewcraft_proto::guest::is_guest(person) { person.to_owned() } else { key_name(key) }
}

impl DurableServer {
    /// The guests in `call` with the names they gave; `None` for a call that is not of a guest meeting (task T370k2).
    pub(crate) fn guests_in(&self, call: &Call) -> Option<Vec<(u64, String)>> {
        let visitors = self.guest_names(call.id)?;
        Some(visitors.filter(|(id, _)| call.guests.contains_key(&person(*id))).map(|(id, name)| (id, name.to_owned())).collect())
    }

    /// What the guest of `proof` is told now. Asking says that they are still there, so the listener asks on while they wait.
    pub fn guest_view(&mut self, proof: &GuestProof, now_ms: u64) -> Result<GuestView, GuestError> {
        self.sweep_calls(now_ms).map_err(GuestError::Durable)?;
        let me = person(proof.guest);
        let state = self.guest_state(proof, now_ms)?;
        let Ok((room, call)) = self.guest_call(proof, now_ms).map(|(call, _)| (call.room.clone(), call.id)) else {
            return Ok(GuestView { me, state, call: None });
        };
        let host = self.guest_host(proof.meeting);
        if let Some(seen) = self.calls.open_in_mut(&room, call).and_then(|record| record.guests.get_mut(&me)) {
            *seen = (*seen).max(now_ms);
        }
        let Some(record) = self.calls.open_in(&room, call) else { return Ok(GuestView { me, state, call: None }) };
        let boxes = record.sealed.iter().filter(|((to, _, _), _)| *to == me).filter_map(|((_, from, kid), sealed)| {
            let key = record.keys.get(from)?;
            Some(GuestBox { from: id(from, key), kid: *kid, sealed: sealed.clone() })
        });
        let boxes = boxes.collect();
        let named = |person: &str| match (&host, self.guest_name(proof.meeting, person)) {
            (_, Some(guest)) => shown(guest),
            (Some((owner, name)), None) if owner == person => name.clone(),
            _ => spoken(person),
        };
        let others = record.keys.iter().filter(|(person, _)| **person != me);
        let group = record.groups.of(&me);
        let people =
            others.map(|(person, key)| GuestPerson { id: id(person, key), name: named(person), key: *key, apart: record.groups.of(person) != group });
        let people = people.collect();
        let mine = record.keys.get(&me).copied();
        Ok(GuestView { me, state, call: Some(GuestCall { call, video: record.video, mine, group, people, boxes }) })
    }
}

impl<C: Fn() -> u64> GuestAccess<'_, C> {
    /// Come into the open call with `key`, or say that it is another one now.
    pub fn publish_key(&mut self, peer: IpAddr, proof: &GuestProof, key: [u8; 32]) -> Result<(), GuestError> {
        let now_ms = self.begin(peer)?;
        self.with_call(proof, now_ms, |call, me| {
            call.guests.insert(me.to_owned(), now_ms);
            call.publish(me, key);
            Ok(())
        })
    }

    /// Leave sender keys for others in the call. One for somebody who left meanwhile is dropped: the guest is told who is
    /// there and seals again.
    pub fn seal_keys(&mut self, peer: IpAddr, proof: &GuestProof, seals: Vec<GuestSeal>) -> Result<(), GuestError> {
        if seals.len() > MAX_SEALS || seals.iter().any(|seal| seal.sealed.is_empty() || seal.sealed.len() > MAX_SEALED) {
            return Err(GuestError::BadText);
        }
        let now_ms = self.begin(peer)?;
        self.with_call(proof, now_ms, |call, me| {
            *call.guests.get_mut(me).ok_or(GuestError::NotAllowed)? = now_ms;
            for GuestSeal { to, kid, sealed } in seals {
                let there = call.keys.iter().find(|(person, key)| *person != me && id(person, key) == to).map(|(person, _)| person.clone());
                if let Some(there) = there {
                    call.leave_sealed(&there, me, kid, sealed);
                }
            }
            Ok(())
        })
    }

    /// What the guest is told now, once per request; `DurableServer::guest_view` asks again.
    pub fn view(&mut self, peer: IpAddr, proof: &GuestProof) -> Result<GuestView, GuestError> {
        let now_ms = self.begin(peer)?;
        self.server.guest_view(proof, now_ms)
    }

    fn with_call(
        &mut self,
        proof: &GuestProof,
        now_ms: u64,
        change: impl FnOnce(&mut Call, &str) -> Result<(), GuestError>,
    ) -> Result<(), GuestError> {
        let (room, call) = self.server.guest_call(proof, now_ms).map(|(call, _)| (call.room.clone(), call.id))?;
        change(self.server.calls.open_in_mut(&room, call).ok_or(GuestError::LinkClosed)?, &person(proof.guest))
    }
}

#[cfg(test)]
mod tests {
    use super::spoken;

    #[test]
    fn a_colleague_is_named_by_what_stands_before_the_at_sign() {
        assert_eq!(spoken("ana.van-dijk@example.org"), "Ana Van Dijk");
        assert_eq!(spoken("bo@example.org"), "Bo");
    }
}
