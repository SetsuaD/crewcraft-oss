//! What people do in a call besides speaking (task T510): raised hands, reactions, muting everybody else, and the
//! spotlight.
//!
//! Owns: `Acts`, a field of `calls::Call`, kept in memory only and never journaled: it goes with the call, and after a
//! restart hands are raised again. `DurableServer::call_act` is used by `connection`; `calls` takes a person out who left.
//!
//! The server mutes nobody: it tells each app in the call, and the app mutes its microphone. The sound is end-to-end
//! encrypted, and its person may unmute again. What only presenters may do is kept in `call_roles`, and is enforced.
//!
//! Small groups are kept in `call_groups`, journaled and enforced as well.
//!
//! Whoever has the call on hold (task T649) is in it, and the media server drops them. Their app says so again after a
//! restart. Joining the call, from any of their devices, ends it.
//!
//! Anybody in the call rings somebody else of its room into it (task T650), for `RING_MS`. That person's apps are told with
//! the room's open call (`connection::call_state`). A call with guests is joined through its meeting, so nobody is rung into it.

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_proto::call_acts::{CallAct, CallNow, CallReaction, MAX_CALL_REACTIONS, MAX_HANDS};

use crate::call_groups::told;
use crate::calls::{Call, CallError};
use crate::durable::DurableServer;
use crate::media::MediaEvent;

/// A reaction is shown for this long.
pub const RING_MS: u64 = 30_000;
pub const REACTION_MS: u64 = 5_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Acts {
    /// The number of the last raised hand or reaction.
    last: u64,
    /// Whose hand is up, and its number.
    hands: BTreeMap<String, u64>,
    /// The last reaction of each person: its number, what it is, and when.
    reactions: BTreeMap<String, (u64, u8, u64)>,
    /// When everybody else was last muted, and by whom.
    muted: Option<(u64, String)>,
    spotlight: Option<String>,
    /// Who has the call on hold.
    held: BTreeSet<String>,
    /// Who is rung into it: a number, by whom, and since when.
    rung: BTreeMap<String, (u64, String, u64)>,
}

impl Acts {
    /// `person` joined the call, perhaps again with another device.
    pub(crate) fn joined(&mut self, person: &str) {
        self.held.remove(person);
        self.rung.remove(person);
    }

    /// Who rings `person` into the call, with a number that is larger each time.
    pub(crate) fn rings(&self, person: &str) -> Option<(u64, &str)> {
        self.rung.get(person).map(|(number, by, _)| (*number, by.as_str()))
    }

    /// `person` left the call.
    pub(crate) fn forget(&mut self, person: &str) {
        self.held.remove(person);
        self.hands.remove(person);
        self.reactions.remove(person);
        self.spotlight.take_if(|shown| shown == person);
    }

    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    fn now(&self, leads: bool) -> CallNow {
        let mut hands: Vec<_> = self.hands.iter().collect();
        hands.sort_by_key(|(_, number)| **number);
        let mut reactions: Vec<_> = self
            .reactions
            .iter()
            .map(|(person, (number, reaction, _))| CallReaction { person: person.clone(), reaction: *reaction, number: *number })
            .collect();
        reactions.sort_by_key(|reaction| reaction.number);
        let (muted_ms, muted_by) = self.muted.clone().unwrap_or_default();
        CallNow {
            leads,
            muted_ms,
            muted_by,
            spotlight: self.spotlight.clone(),
            hands: hands.into_iter().take(MAX_HANDS).map(|(person, _)| person.clone()).collect(),
            reactions: reactions.split_off(reactions.len().saturating_sub(MAX_CALL_REACTIONS)),
            roles: None,
            held: self.held.iter().take(MAX_HANDS).cloned().collect(),
            rung: self.rung.keys().take(MAX_HANDS).cloned().collect(),
            groups: None,
        }
    }
}

impl DurableServer {
    /// `actor`, who is in call `call` of `slug`, does `act`; returns how the call is then. It counts as a heartbeat.
    /// `NotAllowed` for what only those who lead the call may do; `NoSuchCall` also when the act names somebody who is not
    /// in the call, and `NoSuchPerson` when it rings somebody who is not in the room.
    pub fn call_act(&mut self, slug: &str, actor: &str, call: u64, act: &CallAct, now_ms: u64) -> Result<CallNow, CallError> {
        self.call_heartbeat(slug, actor, call, now_ms)?;
        let leads = self.call(call).is_some_and(|call| self.who_leads(call)(actor));
        if act.is_about_roles() {
            if !leads {
                return Err(CallError::NotAllowed);
            }
            self.change_call_roles(slug, actor, call, act, now_ms)?;
        }
        if let CallAct::Ring(person) = act {
            if self.is_guest_call(call) {
                return Err(CallError::NotAllowed);
            }
            self.server().room(slug).ok().and_then(|room| room.role(person)).ok_or(CallError::NoSuchPerson)?;
        }
        if act.is_about_groups() {
            self.change_call_groups(slug, (actor, leads), call, act, now_ms)?;
        }
        let record = self.calls.open_in_mut(slug, call).ok_or(CallError::NoSuchCall)?;
        let groups = told(record, now_ms);
        let Call { acts, present, roles, .. } = record;
        acts.reactions.retain(|_, (_, _, at)| now_ms.saturating_sub(*at) < REACTION_MS);
        acts.rung.retain(|_, (_, _, at)| now_ms.saturating_sub(*at) < RING_MS);
        match act {
            _ if act.is_about_roles() || act.is_about_groups() => {}
            CallAct::Look => {}
            CallAct::RaiseHand => {
                // One that is up keeps its place.
                if !acts.hands.contains_key(actor) {
                    let number = acts.next();
                    acts.hands.insert(actor.to_owned(), number);
                }
            }
            CallAct::LowerHand => {
                acts.hands.remove(actor);
            }
            CallAct::Hold => {
                if !acts.held.contains(actor) {
                    acts.forget(actor);
                    acts.held.insert(actor.to_owned());
                    self.media.push(MediaEvent::DropPerson { call, person: actor.to_owned() });
                }
            }
            CallAct::Ring(person) => {
                if !present.contains_key(person) && !acts.rung.contains_key(person) {
                    let number = acts.next();
                    acts.rung.insert(person.clone(), (number, actor.to_owned(), now_ms));
                }
            }
            CallAct::React(reaction) => {
                let number = acts.next();
                acts.reactions.insert(actor.to_owned(), (number, *reaction, now_ms));
            }
            _ if !leads => return Err(CallError::NotAllowed),
            CallAct::LowerHands => acts.hands.clear(),
            CallAct::LowerHandOf(person) => {
                acts.hands.remove(person);
            }
            CallAct::MuteOthers => {
                // Always later than the time before, or the apps take it for the same.
                let before = acts.muted.as_ref().map_or(0, |(at, _)| *at);
                acts.muted = Some((now_ms.max(before + 1), actor.to_owned()));
            }
            CallAct::Spotlight(person) if !present.contains_key(person) => return Err(CallError::NoSuchCall),
            CallAct::Spotlight(person) => acts.spotlight = Some(person.clone()),
            CallAct::EndSpotlight => acts.spotlight = None,
            CallAct::OnlyPresenters(_) | CallAct::Present(_) | CallAct::StopPresenting(_) | CallAct::Split { .. } | CallAct::Place { .. } => {}
        }
        Ok(CallNow { roles: Some(roles.told()), groups, ..acts.now(leads) })
    }
}
