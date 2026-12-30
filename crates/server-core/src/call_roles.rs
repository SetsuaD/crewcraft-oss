//! Who may be heard and seen in a call (task T565): everybody, or only presenters and those who lead it.
//!
//! Owns: `Roles`, a field of `calls::Call`, with its journal record (`Op::CallRoles`), so a restart opens no call to
//! everybody; and `DurableServer::call_limits`, what the media server is told. The server binary's media link tells it,
//! because only there is it enforced: the media server passes nothing on that is not allowed. `call_acts` calls
//! `change_call_roles`, `calls::replay` applies the record.
//!
//! A guest of a meeting (`guests`) is no presenter and leads nothing: what only presenters may do, a guest may not.

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::call_roles::{CallRoles, MAX_PRESENTERS};
use crewcraft_proto::media_control::MAX_ALLOWED;

use crate::calls::{Call, CallError};
use crate::durable::DurableServer;
use crate::op::Op;
use crate::room::Role;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roles {
    /// What only presenters may do, as bits of `crewcraft_proto::call_roles`.
    only: u8,
    /// Whether only presenters may do something, or once could: the media server may still have that.
    limited: bool,
    presenters: BTreeSet<String>,
}

impl Roles {
    /// What the journal says of a call whose roles were `self`.
    pub(crate) fn set(&mut self, only: u8, presenters: &[String]) {
        *self = Self { only, limited: self.limited || only != 0, presenters: presenters.iter().cloned().collect() };
    }

    pub(crate) fn told(&self) -> CallRoles {
        CallRoles { only: self.only, presenters: self.presenters.iter().cloned().collect() }
    }
}

/// What the media server passes on in a call only from some.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallLimits {
    /// Bits of `crewcraft_proto::call_roles`; none when everybody may do everything again.
    pub what: u8,
    /// Everybody in the call who may do it, when it is only some.
    pub people: Vec<String>,
}

impl DurableServer {
    /// Who leads `call`: whoever started it, the room's admins and owners, and whoever called the meeting it is for.
    pub(crate) fn who_leads<'a>(&'a self, call: &'a Call) -> impl Fn(&str) -> bool + 'a {
        let room = self.server.room(&call.room).ok();
        let hosts: Vec<&str> =
            self.meetings.meetings.values().filter(|meeting| meeting.calls.contains(&call.id)).map(|meeting| meeting.owner.as_str()).collect();
        move |person| {
            let admin = room.and_then(|room| room.role(person)).is_some_and(|role| role >= Role::Admin);
            admin || call.started_by == person || hosts.contains(&person)
        }
    }

    /// `actor`, who leads the open call `call` of `slug`, changes who may do what there. `NoSuchCall` for somebody who is
    /// not in the call, `NotAllowed` for one presenter too many.
    pub(crate) fn change_call_roles(&mut self, slug: &str, actor: &str, call: u64, act: &CallAct, now_ms: u64) -> Result<(), CallError> {
        let record = self.calls.open_in(slug, call).ok_or(CallError::NoSuchCall)?;
        let mut roles = record.roles.clone();
        match act {
            CallAct::OnlyPresenters(what) => roles.only = *what,
            CallAct::Present(person) if !record.present.contains_key(person) => return Err(CallError::NoSuchCall),
            CallAct::Present(person) => {
                roles.presenters.insert(person.clone());
            }
            CallAct::StopPresenting(person) => {
                roles.presenters.remove(person);
            }
            _ => {}
        }
        if roles == record.roles {
            return Ok(());
        }
        if roles.presenters.len() > MAX_PRESENTERS {
            return Err(CallError::NotAllowed);
        }
        let told = roles.told();
        let op = Op::CallRoles { slug: slug.to_owned(), call, actor: actor.to_owned(), only: told.only, presenters: told.presenters, now_ms };
        self.record(&op).map_err(CallError::Durable)?;
        if let (Some(record), Op::CallRoles { only, presenters, .. }) = (self.calls.open_in_mut(slug, call), &op) {
            record.roles.set(*only, presenters);
        }
        Ok(())
    }

    /// The open calls in which not everybody may do everything, by number, and those in which that was so (task T565).
    pub fn call_limits(&self) -> BTreeMap<u64, CallLimits> {
        let limited = self.calls.every().filter(|call| call.roles.limited);
        limited
            .map(|call| {
                let leads = self.who_leads(call);
                let what = call.roles.only;
                let may = call.present.keys().filter(|person| what != 0 && (call.roles.presenters.contains(*person) || leads(person)));
                (call.id, CallLimits { what, people: may.take(MAX_ALLOWED).cloned().collect() })
            })
            .collect()
    }
}
