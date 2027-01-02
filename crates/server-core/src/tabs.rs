//! The tabs of a room (task T645): a web page, a document of its library, or notes that everybody in the room writes together.
//!
//! Owns: `Tabs`, a field of `Server`, with the notes that go with a tab; the rules for a tab; `DurableServer::tabs`,
//! `change_tabs`, `tab_notes` and `tabs_to_export`; and the journal's record of a change (`Op::Tab`), which `durable` replays.
//! Called by `connection` and `export`. The wire is `crewcraft_proto::tabs`.
//!
//! Who may write in the room may change its tabs; everybody in it sees them. Somebody who saves notes says which version their
//! text took the place of: when that is not the last one nothing changes, as with the notes of a meeting (`meeting_notes`).

use std::collections::BTreeMap;

use crewcraft_proto::meeting_notes::Notes;
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::tabs::{Document, MAX_TABS, Shows, Tab, TabAsk, Tabs as Listed, Target, address_of, name_of};

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::server::{Server, ServerError};

/// Why the tabs were not read or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabError {
    /// There is no such room, or the person is not in it.
    NoSuchRoom,
    /// There is no such tab, or it has no notes.
    NoSuchTab,
    /// The document is not in the room's library.
    NoSuchDocument,
    BadName,
    BadAddress,
    BadText,
    /// The room has as many as it can.
    Full,
    /// The person cannot write in the room.
    NotAllowed,
    /// Somebody else saved the notes since.
    Conflict,
    Durable(DurableError),
}

/// One tab, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) by: String,
    /// When it was added.
    pub(crate) at_ms: u64,
    pub(crate) target: Target,
    /// Version 0 when nobody wrote any.
    pub(crate) notes: Notes,
}

/// Those of one room, in their order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OfRoom {
    /// The number the last one got: none is used twice.
    last: u32,
    tabs: Vec<Kept>,
}

/// Those of every room, by its short name.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tabs(BTreeMap<String, OfRoom>);

impl OfRoom {
    fn place(&self, tab: u32) -> Result<usize, TabError> {
        self.tabs.iter().position(|kept| kept.id == tab).ok_or(TabError::NoSuchTab)
    }

    /// Make the change: what the answer says, and the line the room gets, if any.
    fn change(&mut self, actor: &str, now_ms: u64, ask: &TabAsk) -> Result<(u64, Option<String>), TabError> {
        let named = |name: &str| name_of(name).map(str::to_owned).ok_or(TabError::BadName);
        Ok(match ask {
            TabAsk::List | TabAsk::Read { .. } => (0, None),
            TabAsk::Add { name, target } => {
                let name = named(name)?;
                if self.tabs.len() >= MAX_TABS {
                    return Err(TabError::Full);
                }
                let target = match target {
                    Target::Page(address) => Target::Page(address_of(address).ok_or(TabError::BadAddress)?),
                    target => target.clone(),
                };
                self.last += 1;
                let line = format!("added a tab: {name}");
                self.tabs.push(Kept { id: self.last, name, by: actor.to_owned(), at_ms: now_ms, target, notes: Notes::default() });
                (self.last.into(), Some(line))
            }
            TabAsk::Rename { tab, name } => {
                let (place, name) = (self.place(*tab)?, named(name)?);
                let before = std::mem::replace(&mut self.tabs[place].name, name.clone());
                (0, (before != name).then(|| format!("renamed the tab {before}: {name}")))
            }
            TabAsk::Move { tab, place } => {
                let kept = self.tabs.remove(self.place(*tab)?);
                self.tabs.insert(usize::from(*place).min(self.tabs.len()), kept);
                (0, None)
            }
            TabAsk::Remove { tab } => {
                let kept = self.tabs.remove(self.place(*tab)?);
                (0, Some(format!("removed a tab: {}", kept.name)))
            }
            TabAsk::Save { tab, version, text } => {
                let place = self.place(*tab)?;
                let kept = &mut self.tabs[place];
                if kept.target != Target::Notes {
                    return Err(TabError::NoSuchTab);
                }
                if text.len() > MAX_BODY || text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
                    return Err(TabError::BadText);
                }
                if *version != kept.notes.version {
                    return Err(TabError::Conflict);
                }
                if *text != kept.notes.text {
                    kept.notes = Notes { version: version + 1, by: actor.to_owned(), at_ms: now_ms, text: text.clone() };
                }
                (kept.notes.version, None)
            }
        })
    }
}

/// Make a change that was recorded. What `change` refuses must stay allowed here once a journal can have it.
pub(crate) fn replay(server: &mut Server, slug: &str, actor: &str, now_ms: u64, ask: &TabAsk) -> Result<u64, ServerError> {
    let (answer, line) = server.tabs.0.entry(slug.to_owned()).or_default().change(actor, now_ms, ask).map_err(|_| ServerError::NoSuchRoom)?;
    if let Some(line) = line {
        server.room_line(slug, actor, &line)?;
    }
    Ok(answer)
}

impl DurableServer {
    fn tabs_of(&self, user: &str, room: &str) -> Result<&[Kept], TabError> {
        if !self.server().room(room).is_ok_and(|room| room.role(user).is_some()) {
            return Err(TabError::NoSuchRoom);
        }
        Ok(self.tabs_to_export(room))
    }

    /// Every tab of `room` as it is kept.
    pub(crate) fn tabs_to_export(&self, room: &str) -> &[Kept] {
        self.server().tabs.0.get(room).map_or(&[], |of| &of.tabs)
    }

    /// The tabs of `room`, for somebody in it.
    pub fn tabs(&self, user: &str, room: &str) -> Result<Listed, TabError> {
        let tab = |kept: &Kept| Tab {
            id: kept.id,
            name: kept.name.clone(),
            by: kept.by.clone(),
            shows: match &kept.target {
                Target::Page(address) => Shows::Page(address.clone()),
                Target::Document(entry) => Shows::Document { entry: *entry, document: self.newest_document(user, room, *entry) },
                Target::Notes => Shows::Notes,
            },
        };
        let tabs = self.tabs_of(user, room)?.iter().map(tab).collect();
        Ok(Listed { may_change: self.server().room(room).is_ok_and(|room| room.may_post(user).is_ok()), tabs })
    }

    /// The notes of a tab of `room`, for somebody in it.
    pub fn tab_notes(&self, user: &str, room: &str, tab: u32) -> Result<&Notes, TabError> {
        let kept = self.tabs_of(user, room)?.iter().find(|kept| kept.id == tab && kept.target == Target::Notes);
        kept.map(|kept| &kept.notes).ok_or(TabError::NoSuchTab)
    }

    /// Make the change `ask` to the tabs of `room` as `user`. Returns the number of a new tab, or the version saved notes have
    /// then. What changes nothing is not recorded.
    pub fn change_tabs(&mut self, user: &str, room: &str, ask: &TabAsk, now_ms: u64) -> Result<u64, TabError> {
        self.check_alive().map_err(TabError::Durable)?;
        self.tabs_of(user, room)?;
        if !self.server().room(room).is_ok_and(|room| room.may_post(user).is_ok()) {
            return Err(TabError::NotAllowed);
        }
        if let TabAsk::Add { target: Target::Document(entry), .. } = ask
            && self.newest_document(user, room, *entry).is_none()
        {
            return Err(TabError::NoSuchDocument);
        }
        let before = self.server.tabs.0.get(room).cloned().unwrap_or_default();
        let mut after = before.clone();
        let (answer, _) = after.change(user, now_ms, ask)?;
        if after == before {
            return Ok(answer);
        }
        if !self.server.take_token(user, now_ms) {
            return Err(TabError::Durable(DurableError::Server(ServerError::RateLimited)));
        }
        let op = Op::Tab { slug: room.to_owned(), actor: user.to_owned(), now_ms, change: ask.clone() };
        self.record(&op).map_err(TabError::Durable)?;
        replay(&mut self.server, room, user, now_ms, ask).map_err(|error| TabError::Durable(DurableError::Server(error)))
    }

    /// The newest version of a document in the library of `room`, for somebody in it.
    fn newest_document(&self, user: &str, room: &str, entry: u32) -> Option<Document> {
        let (folder, name, version) = self.live_document(user, room, entry).ok()?;
        Some(Document { folder, file: version.file, size: version.size, name })
    }
}
