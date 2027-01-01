//! What people do in a call besides speaking (task T510): raised hands, reactions, muting everybody else, and the
//! spotlight.
//!
//! Owns: `Acts`, a field of `calls::Call`, kept in memory only and never journaled: it goes with the call, and after a
//! restart hands are raised again. `DurableServer::call_act` is used by `connection`; `calls` takes a person out who left.
//!
//! The server mutes nobody: it tells each app in the call, and the app mutes its microphone. The sound is end-to-end
//! encrypted, and its person may unmute again. What only presenters may do is kept in `call_roles`, and is enforced.
//!
//! Whoever has the call on hold (task T649) is in it, and the media server drops them. Their app says so again after a
//! restart. Joining the call, from any of their devices, ends it.

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_proto::call_acts::{CallAct, CallNow, CallReaction, MAX_CALL_REACTIONS, MAX_HANDS};

use crate::calls::{Call, CallError};
use crate::durable::DurableServer;
use crate::media::MediaEvent;

/// A reaction is shown for this long.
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
}

impl Acts {
    /// `person` joined the call again, perhaps with another device.
    pub(crate) fn back(&mut self, person: &str) {
        self.held.remove(person);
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
        }
    }
}

impl DurableServer {
    /// `actor`, who is in call `call` of `slug`, does `act`; returns how the call is then. It counts as a heartbeat.
    /// `NotAllowed` for what only those who lead the call may do; `NoSuchCall` also when the act names somebody who is not
    /// in the call.
    pub fn call_act(&mut self, slug: &str, actor: &str, call: u64, act: &CallAct, now_ms: u64) -> Result<CallNow, CallError> {
        self.call_heartbeat(slug, actor, call, now_ms)?;
        let leads = self.call(call).is_some_and(|call| self.who_leads(call)(actor));
        if act.is_about_roles() {
            if !leads {
                return Err(CallError::NotAllowed);
            }
            self.change_call_roles(slug, actor, call, act, now_ms)?;
        }
        let record = self.calls.open_in_mut(slug, call).ok_or(CallError::NoSuchCall)?;
        let Call { acts, present, roles, .. } = record;
        acts.reactions.retain(|_, (_, _, at)| now_ms.saturating_sub(*at) < REACTION_MS);
        match act {
            CallAct::Look | CallAct::OnlyPresenters(_) | CallAct::Present(_) | CallAct::StopPresenting(_) => {}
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
        }
        Ok(CallNow { roles: Some(roles.told()), ..acts.now(leads) })
    }
}
