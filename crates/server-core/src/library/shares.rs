//! Links to one document of a library, for people who are not in its room (task T544; wire and limits:
//! `crewcraft_proto::library_shares`).
//!
//! Owns: `Share`, the links of each library (kept in its `Library`), making, listing, ending and opening one, saving and
//! downloading through one, and the replay of their record (`Op::LibraryShare`). Called by `connection`.
//!
//! A link gives nobody more than the person who made it has: it works while they have an account and are in the room, and
//! saves only while they may change the library. It also ends with its date, when somebody ends it, and with the document,
//! the time that is in the bin included. A link that does not work is answered like one there never was.
//!
//! Only somebody signed in can open a link, and opening it is written down: `opened` is what lets them download the
//! document's newest version. Its number has 128 random bits and is not in the audit log, which has everything else:
//! who made, opened and ended a link to which document (`DurableServer::take_moderated`).

use std::collections::BTreeMap;

use crewcraft_proto::library::Document;
use crewcraft_proto::library_shares::{Link, MAX_LINKS, MAX_OPENED, ShareId, Shared};
use crewcraft_proto::request::MAX_AUTHOR;
use rand_core::{OsRng, RngCore};

use super::{Item, Library, LibraryError, Shelves};
use crate::durable::{DownloadError, DurableServer, Moderated, Moderation, clip};
use crate::new_room::People;
use crate::op::Op;
use crate::server::Server;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// One link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Share {
    entry: u32,
    by: String,
    made_ms: u64,
    until_ms: u64,
    may_save: bool,
    /// Who opened it, and when they first did.
    opened: BTreeMap<String, u64>,
}

impl Share {
    pub(super) fn is_to(&self, entry: u32) -> bool {
        self.entry == entry
    }
}

/// What became of a link, as the journal has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sharing {
    Make {
        entry: u32,
        may_save: bool,
        days: u8,
    },
    End,
    /// Somebody opened it for the first time.
    Open,
    /// Somebody saved `source` as a new version with the file `file`.
    Save {
        seen: u16,
        source: [u8; 16],
        file: [u8; 16],
    },
}

impl Library {
    /// The link and its document, when it works now.
    fn shared(&self, server: &Server, room: &str, share: &ShareId, now_ms: u64) -> Result<(&Share, &Item), LibraryError> {
        let share = self.shares.get(share).filter(|share| share.until_ms > now_ms).ok_or(LibraryError::NoSuchFile)?;
        if server.room(room).is_ok_and(|room| room.role(&share.by).is_some()) {
            Ok((share, self.live(share.entry)?))
        } else {
            Err(LibraryError::NoSuchFile)
        }
    }
}

fn is_in(server: &Server, room: &str, person: &str) -> bool {
    server.room(room).is_ok_and(|room| room.role(person).is_some())
}

fn may_change(server: &Server, room: &str, person: &str) -> bool {
    server.room(room).is_ok_and(|room| room.may_post(person).is_ok())
}

impl Shelves<'_> {
    /// Do one thing to a link: the number of the version it made, and the bytes that a version dropped for it had. An error
    /// changes nothing.
    pub(super) fn share(
        &mut self,
        room: &str,
        actor: &str,
        now_ms: u64,
        share: &ShareId,
        what: Sharing,
    ) -> Result<(u16, Vec<[u8; 32]>), LibraryError> {
        let empty = Library::default();
        let library = self.libraries.get(room).unwrap_or(&empty);
        match what {
            Sharing::Make { entry, may_save, days } => {
                if !may_change(self.server, room, actor) {
                    return Err(LibraryError::NotAllowed);
                }
                if library.live(entry)?.is_folder() {
                    return Err(LibraryError::NoSuchEntry);
                }
                let works = |made: &&Share| made.entry == entry && made.until_ms > now_ms;
                if library.shares.values().filter(works).count() >= MAX_LINKS {
                    return Err(LibraryError::Full);
                }
                let until_ms = now_ms.saturating_add(u64::from(days) * DAY_MS);
                let made = Share { entry, by: actor.to_owned(), made_ms: now_ms, until_ms, may_save, opened: BTreeMap::new() };
                let shares = &mut self.of(room).shares;
                shares.retain(|_, share| share.until_ms > now_ms);
                shares.insert(*share, made);
            }
            Sharing::End => {
                let by = &library.shares.get(share).ok_or(LibraryError::NoSuchFile)?.by;
                if by != actor && !may_change(self.server, room, actor) {
                    return Err(LibraryError::NotAllowed);
                }
                self.of(room).shares.remove(share);
            }
            Sharing::Open => {
                let (link, _) = library.shared(self.server, room, share, now_ms)?;
                if !link.opened.contains_key(actor) && link.opened.len() >= MAX_OPENED {
                    return Err(LibraryError::Full);
                }
                if let Some(link) = self.of(room).shares.get_mut(share) {
                    link.opened.entry(actor.to_owned()).or_insert(now_ms);
                }
            }
            Sharing::Save { seen, source, file } => {
                let (link, _) = library.shared(self.server, room, share, now_ms)?;
                if !link.may_save || !may_change(self.server, room, &link.by) {
                    return Err(LibraryError::NotAllowed);
                }
                if !link.opened.contains_key(actor) && !is_in(self.server, room, actor) {
                    return Err(LibraryError::NoSuchFile);
                }
                let entry = link.entry;
                let stored = self.sound(room, actor, source, file)?;
                return self.add_version(now_ms, entry, seen, file, stored);
            }
        }
        Ok((0, Vec::new()))
    }
}

impl DurableServer {
    fn share_room(&self, share: &ShareId) -> Result<String, LibraryError> {
        if self.file_store().is_none() {
            return Err(LibraryError::NoStorage);
        }
        self.libraries.iter().find(|(_, library)| library.shares.contains_key(share)).map(|(room, _)| room.clone()).ok_or(LibraryError::NoSuchFile)
    }

    /// The link and its document, when it works now and who made it is one of `people`.
    fn shared(&self, people: &dyn People, room: &str, share: &ShareId, now_ms: u64) -> Result<(&Share, &Item), LibraryError> {
        let library = self.libraries.get(room).ok_or(LibraryError::NoSuchFile)?;
        library.shared(&self.server, room, share, now_ms).ok().filter(|(share, _)| people.includes(&share.by)).ok_or(LibraryError::NoSuchFile)
    }

    /// Do it, write it to the journal, and say it for the audit log.
    fn sharing(&mut self, user: &str, room: &str, share: ShareId, what: Sharing, now_ms: u64) -> Result<u16, LibraryError> {
        self.check_alive().map_err(LibraryError::Durable)?;
        if !self.server.take_token(user, now_ms) {
            return Err(LibraryError::RateLimited);
        }
        let named = |server: &Self| server.libraries.get(room)?.shares.get(&share).map(|share| (share.entry, share.by.clone()));
        let before = named(self);
        let (version, gone) = self.shelves().share(room, user, now_ms, &share, what)?;
        let record = Op::LibraryShare { room: room.to_owned(), actor: user.to_owned(), now_ms, share, what };
        self.record(&record).map_err(LibraryError::Durable)?;
        self.remove_bytes(&gone);
        let done = match what {
            Sharing::Make { .. } => Moderation::MadeLink,
            Sharing::End => Moderation::EndedLink,
            Sharing::Open => Moderation::OpenedLink,
            Sharing::Save { .. } => Moderation::SavedByLink,
        };
        if let Some((entry, by)) = before.or_else(|| named(self)) {
            self.moderated.push(Moderated { what: done, room: room.to_owned(), target: u64::from(entry), author: by });
        }
        Ok(version)
    }

    /// Make a link to a document as `user`, who may change the library of `room`.
    pub fn make_share(&mut self, user: &str, room: &str, entry: u32, may_save: bool, days: u8, now_ms: u64) -> Result<ShareId, LibraryError> {
        self.library(user, room)?;
        let mut share = [0u8; 16];
        OsRng.fill_bytes(&mut share);
        self.sharing(user, room, share, Sharing::Make { entry, may_save, days }, now_ms).map(|_| share)
    }

    /// The links to a document that work now, the newest first, for whoever is in the room.
    pub fn shares_of(&self, people: &dyn People, user: &str, room: &str, entry: u32, now_ms: u64) -> Result<Vec<Link>, LibraryError> {
        let library = self.library(user, room)?.ok_or(LibraryError::NoSuchEntry)?;
        library.live(entry)?;
        let found = library.shares.iter().filter(|(id, share)| share.entry == entry && self.shared(people, room, id, now_ms).is_ok());
        let mut links: Vec<Link> = found
            .map(|(id, share)| Link {
                share: *id,
                by: clip(&share.by, MAX_AUTHOR),
                made_ms: share.made_ms,
                until_ms: share.until_ms,
                may_save: share.may_save,
                opened: share.opened.iter().map(|(person, at_ms)| (clip(person, MAX_AUTHOR), *at_ms)).collect(),
            })
            .collect();
        links.sort_by_key(|link| (std::cmp::Reverse(link.made_ms), link.share));
        Ok(links)
    }

    /// End a link of a document in `room`: whoever may change the library, and who made it.
    pub fn end_share(&mut self, user: &str, room: &str, share: &ShareId, now_ms: u64) -> Result<(), LibraryError> {
        self.library(user, room)?;
        self.sharing(user, room, *share, Sharing::End, now_ms).map(|_| ())
    }

    /// The document a link leads to, for `user`, who can download its newest version from then on.
    pub fn open_share(&mut self, people: &dyn People, user: &str, share: &ShareId, now_ms: u64) -> Result<Shared, LibraryError> {
        let room = self.share_room(share)?;
        let (link, _) = self.shared(people, &room, share, now_ms)?;
        if !link.opened.contains_key(user) && !is_in(&self.server, &room, user) {
            self.sharing(user, &room, *share, Sharing::Open, now_ms)?;
        }
        let (link, item) = self.shared(people, &room, share, now_ms)?;
        let last = item.versions.last().ok_or(LibraryError::NoSuchFile)?;
        Ok(Shared {
            name: item.name.clone(),
            document: Document { version: last.number, file: last.file, size: last.size },
            by: clip(&last.by, MAX_AUTHOR),
            at_ms: last.at_ms,
            shared_by: clip(&link.by, MAX_AUTHOR),
            until_ms: link.until_ms,
            may_save: link.may_save && may_change(&self.server, &room, &link.by),
        })
    }

    /// Save a new version through a link that lets `user`: their own upload that nothing carries, or a copy of what they can
    /// read. The number of the version.
    pub fn save_share(
        &mut self,
        people: &dyn People,
        user: &str,
        share: &ShareId,
        seen: u16,
        source: &[u8; 16],
        now_ms: u64,
    ) -> Result<u16, LibraryError> {
        let room = self.share_room(share)?;
        self.shared(people, &room, share, now_ms)?;
        let file = if self.is_unposted(source) { *source } else { self.copy_of(user, source)?.0 };
        self.sharing(user, &room, *share, Sharing::Save { seen, source: *source, file }, now_ms)
    }

    /// The next bytes of the newest version of a document `user` opened a link to and whose room they are not in. `None` when
    /// `file` is none of those.
    pub fn download_shared(
        &self,
        people: &dyn People,
        user: &str,
        file: &[u8; 16],
        offset: u64,
        length: usize,
        now_ms: u64,
    ) -> Option<Result<Vec<u8>, DownloadError>> {
        let stored = self.files.get(file).filter(|stored| !is_in(&self.server, &stored.room, user))?;
        let opened = self.libraries.get(&stored.room)?.shares.iter().filter(|(_, share)| share.opened.contains_key(user));
        let is_newest = |item: &Item| item.versions.last().is_some_and(|last| last.file == *file);
        let mut working = opened.filter_map(|(id, _)| self.shared(people, &stored.room, id, now_ms).ok());
        working.find(|(_, item)| is_newest(item))?;
        Some(self.file_store()?.read(&stored.sha256, offset, length).map_err(|_| DownloadError::Storage))
    }
}
