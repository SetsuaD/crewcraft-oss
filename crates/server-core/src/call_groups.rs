//! Small groups in a call (task T652): whoever leads the call splits it, for some minutes or until they end it.
//!
//! Owns: `Groups`, a field of `calls::Call`, with its journal record (`Op::CallGroups`), so that a restart brings nobody
//! together who was apart. Only the media server keeps the groups apart: `call_roles::DurableServer::call_limits` says what it
//! is told. `call_acts` calls `change_call_groups`, `calls::sweep_calls` ends groups whose time is up, `calls::replay` applies
//! the record.
//!
//! Somebody who leaves the call and comes back is in their group again. Who comes later waits outside the groups until
//! somebody who leads the call puts them into one. Anybody may leave their group for good, so nobody is stuck in one when
//! whoever leads the call is gone.

use std::collections::BTreeMap;

use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::call_groups::{CallGroups, MAX_MINUTES, MAX_PLACED};

use crate::calls::{Call, CallError};
use crate::durable::{DurableError, DurableServer};
use crate::op::Op;

const MINUTE_MS: u64 = 60_000;

/// The groups of a call; none while everybody is together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Groups {
    places: BTreeMap<String, u8>,
    /// When everybody comes back; 0 for when somebody says so.
    ends_ms: u64,
    /// Whether the call is split, or once was: the media server may still have that.
    used: bool,
}

impl Groups {
    /// What the journal says of a call whose groups were `self`.
    pub(crate) fn set(&mut self, ends_ms: u64, places: &[(String, u8)]) {
        *self = Self { places: places.iter().cloned().collect(), ends_ms, used: self.used || !places.is_empty() };
    }

    /// The group of `person`, 0 for none.
    pub(crate) fn of(&self, person: &str) -> u8 {
        self.places.get(person).copied().unwrap_or(0)
    }

    /// Who is in which group, for the media server; `None` for a call that was never split.
    pub(crate) fn enforced(&self) -> Option<Vec<(String, u8)>> {
        self.used.then(|| self.listed())
    }

    fn listed(&self) -> Vec<(String, u8)> {
        self.places.iter().map(|(person, group)| (person.clone(), *group)).collect()
    }
}

/// What everybody in `call` is told of its groups.
pub(crate) fn told(call: &Call, now_ms: u64) -> Option<CallGroups> {
    let places: Vec<_> = call.groups.listed().into_iter().filter(|(person, _)| is_in(call, person)).collect();
    let left = call.groups.ends_ms.saturating_sub(now_ms).div_ceil(MINUTE_MS);
    let minutes = if call.groups.ends_ms == 0 { 0 } else { u16::try_from(left).unwrap_or(MAX_MINUTES).clamp(1, MAX_MINUTES) };
    (!places.is_empty()).then_some(CallGroups { minutes, places })
}

fn is_in(call: &Call, person: &str) -> bool {
    call.present.contains_key(person) || call.guests.contains_key(person)
}

impl DurableServer {
    /// `actor`, who is in the open call `call` of `slug` and may lead it, splits it or puts somebody elsewhere. Who is not in the
    /// call is left out of a split. `NotAllowed` for what only those who lead the call may do, and for a move while the call
    /// is not split; `NoSuchCall` for somebody who is not in it.
    pub(crate) fn change_call_groups(
        &mut self,
        slug: &str,
        (actor, leads): (&str, bool),
        call: u64,
        act: &CallAct,
        now_ms: u64,
    ) -> Result<(), CallError> {
        let record = self.calls.open_in(slug, call).ok_or(CallError::NoSuchCall)?;
        let (ends_ms, places) = match act {
            CallAct::Split { minutes, places } if leads => {
                let there = places.iter().filter(|(person, _)| is_in(record, person)).cloned().collect();
                (if *minutes == 0 { 0 } else { now_ms.saturating_add(u64::from(*minutes) * MINUTE_MS) }, there)
            }
            CallAct::Place { person, group } if !record.groups.places.is_empty() && (leads || (person == actor && *group == 0)) => {
                if !is_in(record, person) {
                    return Err(CallError::NoSuchCall);
                }
                let mut places = record.groups.places.clone();
                match *group {
                    0 => places.remove(person),
                    group => places.insert(person.clone(), group),
                };
                (record.groups.ends_ms, places)
            }
            _ => return Err(CallError::NotAllowed),
        };
        if places.len() > MAX_PLACED {
            return Err(CallError::NotAllowed);
        }
        let ends_ms = if places.is_empty() { 0 } else { ends_ms };
        if (ends_ms, &places) == (record.groups.ends_ms, &record.groups.places) {
            return Ok(());
        }
        self.write_groups(slug, call, actor, (ends_ms, places.into_iter().collect()), now_ms).map_err(CallError::Durable)
    }

    fn write_groups(&mut self, slug: &str, call: u64, actor: &str, groups: (u64, Vec<(String, u8)>), now_ms: u64) -> Result<(), DurableError> {
        let (ends_ms, places) = groups;
        let op = Op::CallGroups { slug: slug.to_owned(), call, actor: actor.to_owned(), ends_ms, places, now_ms };
        self.record(&op)?;
        if let (Some(record), Op::CallGroups { ends_ms, places, .. }) = (self.calls.open_in_mut(slug, call), &op) {
            record.groups.set(*ends_ms, places);
        }
        Ok(())
    }

    /// Bring everybody together again in the calls whose groups' time is up.
    pub(crate) fn end_call_groups(&mut self, now_ms: u64) -> Result<(), DurableError> {
        let over = self.calls.every().filter(|call| call.groups.ends_ms != 0 && now_ms >= call.groups.ends_ms);
        let over: Vec<_> = over.map(|call| (call.room.clone(), call.id, call.started_by.clone())).collect();
        over.into_iter().try_for_each(|(slug, call, by)| self.write_groups(&slug, call, &by, (0, Vec::new()), now_ms))
    }
}
