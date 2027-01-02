//! What each person shows of themself (task T481, REQUIREMENTS 2.3): what they chose, and whether they are there.
//!
//! Owns: `Statuses`, a field of `Server`; the rules for what others see (`Statuses::shown`) and for a change. `durable`
//! journals a choice as `Op::Status`; when a person was last there is not journaled, so after a restart everyone is offline
//! until their app says it is there, within seconds. When they are out of office (task T513) is journaled as `Op::Absence`,
//! and does not change what they do or chose. When they work is kept here too (`work_hours`, task T559). `calls` says who is in a call. Used by `connection` through
//! `DurableServer::here`, `set_status` and `set_absence`.
//!
//! `presence` (T108) counts any heartbeat as the person being there and knows no choice; this is what clients are told.

use std::collections::HashMap;

use crewcraft_proto::presence::{Absence, Choice, MAX_LISTED_ABSENCES, MAX_LISTED_PEOPLE, MAX_STATUS_MINUTES, NOT_HERE, Presence, Shown, State};
use crewcraft_proto::work_hours::Hours;

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::server::{Server, ServerError};

/// A person is offline once none of their devices said for this long that it is there.
pub const CONTACT_MS: u64 = 90_000;
/// They are away once they used none of them for this long.
pub const IDLE_MS: u64 = 300_000;

/// What a person chose, and until when; 0: until they change it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub choice: Choice,
    pub text: String,
    pub until_ms: u64,
}

#[derive(Debug, Clone, Default)]
struct Person {
    /// When a device of theirs last said it is there, and when they last used one.
    seen: Option<(u64, u64)>,
    chosen: Chosen,
    absence: Option<Absence>,
    hours: Option<Hours>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Statuses {
    people: HashMap<String, Person>,
}

impl Statuses {
    fn here(&mut self, user: &str, idle_s: u32, now_ms: u64) {
        let used = now_ms.saturating_sub(u64::from(idle_s) * 1000);
        let person = self.people.entry(user.to_owned()).or_default();
        // Of several devices, the one used last counts.
        let (contact, input) = person.seen.unwrap_or_default();
        person.seen = Some((contact.max(now_ms), input.max(used)));
    }

    pub(crate) fn choose(&mut self, user: &str, chosen: Chosen) {
        self.people.entry(user.to_owned()).or_default().chosen = chosen;
    }

    pub(crate) fn be_absent(&mut self, user: &str, absence: Option<Absence>) {
        self.people.entry(user.to_owned()).or_default().absence = absence;
    }

    pub(crate) fn work_at(&mut self, user: &str, hours: Option<Hours>) {
        self.people.entry(user.to_owned()).or_default().hours = hours;
    }

    /// When `user` works, if they said so.
    pub(crate) fn hours(&self, user: &str) -> Option<Hours> {
        self.people.get(user)?.hours
    }

    /// When everybody works who said so.
    pub(crate) fn all_hours(&self) -> impl Iterator<Item = (&str, Hours)> {
        self.people.iter().filter_map(|(person, shown)| Some((person.as_str(), shown.hours?)))
    }

    /// When `user` is out of office, now or later.
    pub(crate) fn absence(&self, user: &str, now_ms: u64) -> Option<&Absence> {
        self.people.get(user)?.absence.as_ref().filter(|absence| now_ms < absence.until_ms)
    }

    pub(crate) fn chosen(&self, user: &str, now_ms: u64) -> Chosen {
        let chosen = self.people.get(user).map(|person| &person.chosen).filter(|chosen| chosen.until_ms == 0 || chosen.until_ms > now_ms);
        chosen.cloned().unwrap_or_default()
    }

    fn shown(&self, user: &str, in_call: bool, now_ms: u64) -> Shown {
        let Chosen { choice, text, until_ms } = self.chosen(user, now_ms);
        let (contact, input) = self.people.get(user).and_then(|person| person.seen).unwrap_or_default();
        let state = match choice {
            _ if now_ms.saturating_sub(contact) >= CONTACT_MS => State::Offline,
            Choice::Offline => State::Offline,
            Choice::DoNotDisturb => State::DoNotDisturb,
            Choice::BeRightBack => State::BeRightBack,
            Choice::Away => State::Away,
            _ if in_call => State::InCall,
            Choice::Busy => State::Busy,
            Choice::Automatic if now_ms.saturating_sub(input) >= IDLE_MS => State::Away,
            Choice::Automatic | Choice::Available => State::Available,
        };
        Shown { state, text, until_ms }
    }
}

impl DurableServer {
    /// `user` says one of their devices is there and was last used `idle_s` seconds ago, or, with `NOT_HERE`, only asks.
    /// Returns their own choice, and what they and everybody they share a room with show.
    pub fn here(&mut self, user: &str, idle_s: u32, now_ms: u64) -> Presence {
        self.here_with(user, idle_s, &[], now_ms)
    }

    /// As `here`, on a server where `expected` have not signed in yet: those among them who share a room with `user` are
    /// shown so (task T497).
    pub fn here_with(&mut self, user: &str, idle_s: u32, expected: &[&str], now_ms: u64) -> Presence {
        if idle_s != NOT_HERE {
            self.server.statuses.here(user, idle_s, now_ms);
        }
        let in_call = self.calls.present();
        let server = &self.server;
        let rooms: Vec<_> = server.rooms_of(user).into_iter().filter_map(|room| server.room(&room.slug).ok()).collect();
        let show = |person: &str| server.statuses.shown(person, in_call.contains(person), now_ms);
        let others = server.statuses.people.keys().filter(|person| *person != user);
        let mut people: Vec<(String, Shown)> = others
            .filter(|person| rooms.iter().any(|room| room.role(person).is_some()))
            .map(|person| (person.clone(), show(person)))
            .filter(|(_, shown)| shown.state != State::Offline || !shown.text.is_empty())
            .collect();
        let expected = expected.iter().filter(|person| rooms.iter().any(|room| room.role(person).is_some()));
        people.extend(expected.map(|person| ((*person).to_owned(), Shown { state: State::NotYet, text: String::new(), until_ms: 0 })));
        people.sort_by(|a, b| a.0.cmp(&b.0));
        people.truncate(MAX_LISTED_PEOPLE);
        let others = server.statuses.people.keys().filter(|person| *person != user && rooms.iter().any(|room| room.role(person).is_some()));
        let mut absent: Vec<(String, Absence)> = others
            .filter_map(|person| Some((person.clone(), server.statuses.absence(person, now_ms)?.clone())))
            .filter(|(_, absence)| absence.from_ms <= now_ms)
            .collect();
        absent.sort_by(|a, b| a.0.cmp(&b.0));
        absent.truncate(MAX_LISTED_ABSENCES);
        let absence = server.statuses.absence(user, now_ms).cloned();
        Presence { choice: server.statuses.chosen(user, now_ms).choice, own: show(user), people, absence, absent }
    }

    /// What `user` shows from now on, for `minutes` or, with 0, until they change it. Recorded only when it is another than
    /// before, which takes one token from their bucket (`RateLimited`).
    pub fn set_status(&mut self, user: &str, choice: Choice, text: &str, minutes: u32, now_ms: u64) -> Result<(), DurableError> {
        self.check_alive()?;
        let until_ms = if minutes == 0 { 0 } else { now_ms.saturating_add(u64::from(minutes.min(MAX_STATUS_MINUTES)) * 60_000) };
        let wanted =
            if choice == Choice::Automatic && text.is_empty() { Chosen::default() } else { Chosen { choice, text: text.to_owned(), until_ms } };
        if self.server.statuses.chosen(user, now_ms) == wanted {
            return Ok(());
        }
        if !self.server.take_token(user, now_ms) {
            return Err(DurableError::Server(ServerError::RateLimited));
        }
        let Chosen { choice, text, until_ms } = wanted.clone();
        self.record(&Op::Status { user: user.to_owned(), choice, text, until_ms })?;
        self.server.statuses.choose(user, wanted);
        Ok(())
    }

    /// When `user` is out of office from now on, or that they are not (task T513). `false`: these times or this text cannot
    /// be. Recorded only when it is another than before, which takes one token from their bucket (`RateLimited`).
    pub fn set_absence(&mut self, user: &str, absence: Option<Absence>, now_ms: u64) -> Result<bool, DurableError> {
        self.check_alive()?;
        if absence.as_ref().is_some_and(|absence| !absence.valid(now_ms)) {
            return Ok(false);
        }
        if self.server.statuses.absence(user, now_ms) == absence.as_ref() {
            return Ok(true);
        }
        if !self.server.take_token(user, now_ms) {
            return Err(DurableError::Server(ServerError::RateLimited));
        }
        self.record(&Op::Absence { user: user.to_owned(), absence: absence.clone() })?;
        self.server.statuses.be_absent(user, absence);
        Ok(true)
    }
}

impl Server {
    /// Take back what a journal record says `user` chose.
    pub(crate) fn status_again(&mut self, user: &str, choice: Choice, text: String, until_ms: u64) {
        self.statuses.choose(user, Chosen { choice, text, until_ms });
    }
}
