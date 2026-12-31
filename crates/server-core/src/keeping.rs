//! How long messages are kept, and what may not go (task T577, REQUIREMENTS 2.6 "Retention", 2.12 "Policies"): the operator
//! says after how many days messages go, for the whole server and for single rooms, and holds what a legal case needs.
//!
//! Owns: `Keeping` (the periods and the holds, rebuilt from the journal), its records `Op::Keep`, `Op::Hold` and `Op::Old`, which
//! messages are old, and taking them out of everything that has them. `retention` says what an age is, and that pinned
//! messages stay. The server program asks `look_for_old` again and again (`later` in `crewcraft-server`), writes the audit
//! log, and then calls `remove_old`. Calls `room_service`, `import` and `service_reads` to forget them; `activity` and `polls`
//! keep a number, and show nothing of a message that is not there.
//!
//! The most specific period wins: a room's own one goes before the server's. Kept in any case: what a hold names, a message
//! somebody reported until a moderator has seen to it, one whose time is not known, and people's own notes. Nothing goes
//! within a day of the last change here, so that a slip can be put right.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crewcraft_proto::keeping::{Keep, Kept};

use crate::durable::{DurableError, DurableServer, StoredFile};
use crate::forward::Forwards;
use crate::import::{CurrentMessages, Imports};
use crate::library::Library;
use crate::members::MemberError;
use crate::op::Op;
use crate::retention::{DAY_MS, Msg, Policy, removed_by};
use crate::room_search::RoomSearch;
use crate::server::Server;
use crate::service_reads::ServiceReads;

/// How often the messages are looked at.
pub const LOOK_MS: u64 = 60 * 60 * 1000;
/// How long after a change of the rules nothing goes.
pub const WAIT_MS: u64 = DAY_MS;
pub use crewcraft_proto::keeping::MAX_DAYS;
/// The most messages that go at once. More go at the next look, which is then at once.
pub const MAX_AT_ONCE: usize = 1000;
/// The longest name of a case, in bytes, and the most things held together.
pub const MAX_CASE: usize = 64;
pub const MAX_HELD: usize = 1000;

/// How long messages are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Period {
    #[default]
    Forever,
    /// From 1 to `MAX_DAYS`.
    Days(u32),
}

impl From<Period> for Keep {
    fn from(period: Period) -> Self {
        match period {
            Period::Forever => Self::Forever,
            Period::Days(days) => Self::Days(days),
        }
    }
}

/// What a case holds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Held {
    Everything,
    /// What the person wrote, wherever that is, and all of their direct messages and archived one-to-one conversations.
    Person(String),
    Room(String),
}

/// Why a rule was not changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepError {
    NoSuchRoom,
    /// The period is not from 1 to `MAX_DAYS` days.
    BadPeriod,
    /// A case is called by 1 to `MAX_CASE` bytes without spaces.
    BadCase,
    /// `MAX_HELD` things are held.
    Full,
    Durable(DurableError),
}

impl From<DurableError> for KeepError {
    fn from(error: DurableError) -> Self {
        Self::Durable(error)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Keeping {
    server: Period,
    /// The rooms with a period of their own.
    rooms: BTreeMap<String, Period>,
    /// What is held, by case.
    holds: BTreeMap<String, BTreeSet<Held>>,
    changed_ms: u64,
    looked_ms: Option<u64>,
}

impl Keeping {
    pub fn server(&self) -> Period {
        self.server
    }

    pub fn rooms(&self) -> &BTreeMap<String, Period> {
        &self.rooms
    }

    pub fn holds(&self) -> &BTreeMap<String, BTreeSet<Held>> {
        &self.holds
    }

    /// When messages may go again after the last change.
    pub fn from_ms(&self) -> u64 {
        self.changed_ms.saturating_add(WAIT_MS)
    }

    /// Make the change `op` records, now or at start-up. Any other `op` changes nothing.
    pub(crate) fn apply(&mut self, op: &Op) {
        match op {
            Op::Keep { room, period, now_ms } => {
                match period {
                    _ if room.is_empty() => self.server = period.unwrap_or_default(),
                    Some(period) => drop(self.rooms.insert(room.clone(), *period)),
                    None => drop(self.rooms.remove(room)),
                }
                self.changed_ms = *now_ms;
            }
            Op::Hold { case, what, now_ms } => {
                match what {
                    Some(what) => drop(self.holds.entry(case.clone()).or_default().insert(what.clone())),
                    None => drop(self.holds.remove(case)),
                }
                self.changed_ms = *now_ms;
            }
            _ => {}
        }
    }

    /// How long `room` keeps its messages: its own period goes before the server's.
    fn period_of(&self, room: &str) -> Period {
        self.rooms.get(room).copied().unwrap_or(self.server)
    }

    fn held(&self) -> impl Iterator<Item = &Held> {
        self.holds.values().flatten()
    }

    pub(crate) fn holds_people(&self) -> bool {
        self.held().any(|held| matches!(held, Held::Person(_)))
    }

    pub(crate) fn holds_author(&self, person: &str) -> bool {
        self.held().any(|held| matches!(held, Held::Person(held) if held == person))
    }
}

/// Old messages of one room, by number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Old {
    pub room: String,
    pub messages: Vec<u64>,
}

/// Everything that has something of a message.
pub(crate) struct Stores<'a> {
    pub(crate) server: &'a mut Server,
    pub(crate) search: &'a mut RoomSearch,
    pub(crate) messages: &'a mut CurrentMessages,
    pub(crate) files: &'a mut HashMap<[u8; 16], StoredFile>,
    pub(crate) attached: &'a mut HashMap<[u8; 16], (String, u64)>,
    pub(crate) attachments: &'a mut HashMap<(String, u64), Vec<[u8; 16]>>,
    pub(crate) imports: &'a mut Imports,
    pub(crate) forwards: &'a mut Forwards,
    pub(crate) reads: &'a mut ServiceReads,
}

/// Take the messages at `targets` out of `slug`, now or at start-up, and return the hashes of their files' bytes. The room
/// gets a `Deleted` event for the last `told` of them. `Err`: there is no such room.
pub(crate) fn take_out(stores: Stores<'_>, slug: &str, targets: &[u64], told: usize) -> Result<Vec<[u8; 32]>, ()> {
    let mut gone = Vec::new();
    let first = stores.server.take_out(slug, targets, told).map_err(|_| ())?;
    let quiet = targets.len().saturating_sub(told);
    for (at, target) in targets.iter().enumerate() {
        let place = (slug.to_owned(), *target);
        let files = stores.attachments.remove(&place).unwrap_or_default().into_iter().chain(stores.imports.take_out(&place));
        for file in files {
            stores.attached.remove(&file);
            gone.extend(stores.files.remove(&file).map(|stored| stored.sha256));
        }
        stores.search.take_out(slug, *target);
        if let Some(messages) = stores.messages.get_mut(slug) {
            messages.remove(target);
        }
        stores.forwards.remove(&place);
        stores.reads.take_out(slug, *target, at.checked_sub(quiet).map(|nth| first + nth as u64));
    }
    Ok(gone)
}

impl DurableServer {
    pub fn keeping(&self) -> &Keeping {
        &self.keeping
    }

    /// Whether an operator may name this room: there is one, and it is not somebody's own notes.
    fn is_nameable(&self, slug: &str) -> bool {
        self.server.room(slug).is_ok() && !crate::direct::is_notes(&self.server, slug)
    }

    /// Keep messages for `period`, in the room `room` or, without one, wherever no room has a period of its own. A room without a
    /// `period` is kept like the server again. `Ok(false)` when it was so already.
    pub fn keep_for(&mut self, room: Option<&str>, period: Option<Period>, now_ms: u64) -> Result<bool, KeepError> {
        self.check_alive()?;
        if room.is_some_and(|room| !self.is_nameable(room)) {
            return Err(KeepError::NoSuchRoom);
        }
        if matches!(period, Some(Period::Days(days)) if !(1..=MAX_DAYS).contains(&days)) {
            return Err(KeepError::BadPeriod);
        }
        let so_already = match room {
            Some(room) => self.keeping.rooms.get(room).copied() == period,
            None => self.keeping.server == period.unwrap_or_default(),
        };
        if so_already {
            return Ok(false);
        }
        let change = Op::Keep { room: room.unwrap_or_default().to_owned(), period, now_ms };
        self.record(&change)?;
        self.keeping.apply(&change);
        Ok(true)
    }

    /// Which of the `listed` rooms do not keep their messages forever, in their order, and for how many days they do.
    pub fn kept_rooms(&self, listed: &[String]) -> Vec<(String, u32)> {
        let days = |slug: &String| match self.keeping.period_of(slug) {
            Period::Days(days) if !crate::direct::is_notes(&self.server, slug) => Some((slug.clone(), days)),
            _ => None,
        };
        listed.iter().filter_map(days).collect()
    }

    /// How long messages are kept in `room`, one that administrators look after, or without a name on the whole server: as it
    /// is, or as it would be with `keep`.
    ///
    /// Every message that is older counts, also one that stays. An administrator learns neither from this number nor in any
    /// other way that something is held for a case, which can be about themselves.
    pub fn kept(&self, room: &str, keep: Option<Keep>, now_ms: u64) -> Result<Kept, MemberError> {
        if !room.is_empty() {
            self.looked_after(room)?;
        }
        let own = self.keeping.rooms.get(room).map_or(Keep::AsServer, |period| Keep::from(*period));
        let mut kept = Kept { server: self.keeping.server.into(), room: own, older: 0 };
        match keep {
            Some(keep) if room.is_empty() => kept.server = keep,
            Some(keep) => kept.room = keep,
            None => {}
        }
        if let Keep::Days(days) = kept.period() {
            let before = now_ms.saturating_sub(u64::from(days) * DAY_MS);
            let is_meant = |slug: &str| if room.is_empty() { !self.keeping.rooms.contains_key(slug) } else { slug == room };
            let meant = self.previews.iter().filter(|(slug, _)| is_meant(slug) && !crate::direct::is_notes(&self.server, slug));
            let old =
                meant.flat_map(|(slug, messages)| messages.keys().filter(|cursor| self.sent_ms(slug, **cursor).is_some_and(|sent| sent <= before)));
            kept.older = u32::try_from(old.count()).unwrap_or(u32::MAX);
        }
        Ok(kept)
    }

    /// Hold `what` for the case `case`, or with none end that case. `Ok(false)` when it was so already.
    pub fn hold(&mut self, case: &str, what: Option<Held>, now_ms: u64) -> Result<bool, KeepError> {
        self.check_alive()?;
        if case.is_empty() || case.len() > MAX_CASE || case.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(KeepError::BadCase);
        }
        let holds = &self.keeping.holds;
        let so_already = match &what {
            Some(what) => holds.get(case).is_some_and(|held| held.contains(what)),
            None => !holds.contains_key(case),
        };
        if so_already {
            return Ok(false);
        }
        if matches!(&what, Some(Held::Room(room)) if !self.is_nameable(room)) {
            return Err(KeepError::NoSuchRoom);
        }
        if what.is_some() && self.keeping.held().count() >= MAX_HELD {
            return Err(KeepError::Full);
        }
        let change = Op::Hold { case: case.to_owned(), what, now_ms };
        self.record(&change)?;
        self.keeping.apply(&change);
        Ok(true)
    }

    /// Whether all of `slug` is held: by itself, with everything, or as a conversation of a person who is held.
    pub(crate) fn is_held(&self, slug: &str) -> bool {
        let one_to_one = self.is_direct(slug) || self.was_one_to_one(slug);
        self.keeping.held().any(|held| match held {
            Held::Everything => true,
            Held::Room(room) => room == slug,
            Held::Person(person) => one_to_one && self.server.room(slug).is_ok_and(|room| room.role(person).is_some()),
        })
    }

    /// Whether the bin of this library is not emptied: its room is held, or somebody who is held saved something in it.
    pub(crate) fn holds_bin(&self, slug: &str, library: &Library) -> bool {
        self.is_held(slug) || library.exported().any(|(_, version, _)| self.keeping.holds_author(&version.by))
    }

    /// The messages older than their period at `now_ms`, at most `most` of them, by room.
    pub fn old_messages(&self, now_ms: u64, most: usize) -> Vec<Old> {
        let mut found: Vec<Old> = Vec::new();
        let mut left = most;
        for (slug, messages) in &self.previews {
            let Period::Days(days) = self.keeping.period_of(slug) else { continue };
            let Ok(room) = self.server.room(slug) else { continue };
            if self.is_held(slug) || crate::direct::is_notes(&self.server, slug) {
                continue;
            }
            let reported = self.server.reports.reported_in(slug);
            // A room's messages are in the order of their time; those of an archive can come in any order.
            let age = u64::from(days) * DAY_MS;
            let mut looked_at = Vec::new();
            for (cursor, message) in messages {
                let Some(posted_ms) = self.sent_ms(slug, *cursor) else { continue };
                if posted_ms.saturating_add(age) > now_ms && !room.is_imported() {
                    break;
                }
                if !reported.contains(cursor) && !self.keeping.holds_author(&message.author) {
                    looked_at.push(Msg { cursor: *cursor, posted_ms, pinned: room.pinned() == Some(*cursor) });
                }
            }
            let mut messages = removed_by(Policy::MaxAgeDays(days), &looked_at, now_ms);
            messages.truncate(left);
            left -= messages.len();
            if !messages.is_empty() {
                found.push(Old { room: slug.clone(), messages });
            }
            if left == 0 {
                break;
            }
        }
        found
    }

    /// The messages to remove now. Asked again and again: it looks every `LOOK_MS`, and not within `WAIT_MS` of the last change
    /// of the rules.
    pub fn look_for_old(&mut self, now_ms: u64) -> Vec<Old> {
        let no_rules = self.keeping.server == Period::Forever && self.keeping.rooms.is_empty();
        if no_rules || now_ms < self.keeping.from_ms() || self.keeping.looked_ms.is_some_and(|looked| now_ms.saturating_sub(looked) < LOOK_MS) {
            return Vec::new();
        }
        self.keeping.looked_ms = Some(now_ms);
        self.old_messages(now_ms, MAX_AT_ONCE)
    }

    /// Remove what `look_for_old` found, under the same lock. As with other files, the record goes first and the bytes after
    /// it: what a crash in between leaves goes when the server starts.
    pub fn remove_old(&mut self, found: &[Old]) -> Result<(), DurableError> {
        self.check_alive()?;
        let mut gone = Vec::new();
        for Old { room: slug, messages } in found {
            let room = self.server.room(slug).map_err(DurableError::Server)?;
            // Only what the room's log still has can be on its way to an app, and only for that the log gets an event: many
            // old messages that go at once must not push out what is new.
            let since = room.oldest_held();
            let told = messages.iter().filter(|cursor| **cursor >= since).count();
            self.record(&Op::Old { slug: slug.clone(), told: u32::try_from(told).unwrap_or(u32::MAX), messages: messages.clone() })?;
            let stores = Stores {
                server: &mut self.server,
                search: &mut self.search,
                messages: &mut self.previews,
                files: &mut self.files,
                attached: &mut self.attached,
                attachments: &mut self.attachments,
                imports: &mut self.imports,
                forwards: &mut self.forwards,
                reads: &mut self.service_reads,
            };
            gone.extend(take_out(stores, slug, messages, told).unwrap_or_default());
        }
        if found.iter().map(|old| old.messages.len()).sum::<usize>() >= MAX_AT_ONCE {
            self.keeping.looked_ms = None;
        }
        if !gone.is_empty()
            && let Some(store) = self.file_store()
        {
            let still = self.referenced_hashes();
            for sha256 in gone.iter().filter(|sha256| !still.contains(*sha256)) {
                store.remove(sha256);
            }
        }
        Ok(())
    }
}
