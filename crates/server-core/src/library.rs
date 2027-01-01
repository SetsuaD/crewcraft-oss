//! A room's library: folders, and documents with their versions (task T541; wire and limits: `crewcraft_proto::library`).
//!
//! Owns: `Libraries`, what is in the library of each room (kept in `durable::DurableServer`), reading a folder, the bin and a
//! document's versions, `find_documents`, `take_file`, `DurableServer::change_library` with the replay of its record (`replay`, called by
//! `DurableServer::open`), and `empty_bins`, which the server program asks again and again (`later` in `crewcraft-server`).
//! Called by `connection`. Links to a document for people who are not in the room are `shares`.
//!
//! A room's library is read by whoever is in the room and changed by whoever may start a post there. The library of the
//! room with a person's own notes is their own files.
//!
//! A version is a stored file like one on a message: it counts for the storage of who put it there, and being in the room
//! is what lets somebody download it. In `DurableServer::attached` it is on message 0, which there is none of: so no
//! message takes it, and it is not dropped as one that nothing carries (`unposted`).
//!
//! What is deleted goes to the bin with all that is in it, and is gone `KEPT_MS` later. Only the entry itself says that it
//! was deleted: what is in a deleted folder is not found because the folder is not.

pub mod shares;

use std::collections::{BTreeMap, HashMap, HashSet};

use crewcraft_proto::library::{
    Change, Document, Entry, Find, FoundDocument, MAX_DEPTH, MAX_FOUND, MAX_PAGE, MAX_VERSIONS, Page, Place, TOP, Version, Where,
};
use crewcraft_proto::request::{MAX_AUTHOR, MAX_FILE_NAME};
use rand_core::{OsRng, RngCore};

use crate::durable::{DurableError, DurableServer, FileError, StoredFile, clip, valid_file_name};
use crate::file_pages::is_of;
use crate::op::Op;
use crate::server::Server;

/// How long what was deleted can be restored.
pub const KEPT_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// The most folders and documents in a room, those in the bin among them.
pub const MAX_ENTRIES: usize = 10_000;

/// Why a library was not read or changed. Nothing was.
#[derive(Debug, PartialEq, Eq)]
pub enum LibraryError {
    /// There is no such room, or the person is not in it.
    NoSuchRoom,
    /// They may not start a post there, and so not change its library.
    NotAllowed,
    /// There is no such folder or document there, or it was deleted; or it is a folder where a document is asked for, or
    /// the other way round.
    NoSuchEntry,
    /// The file is not one they can read.
    NoSuchFile,
    BadName,
    /// The folder has something with that name, whatever the case.
    NameTaken,
    /// Folders would go deeper than `MAX_DEPTH`, or a folder into itself.
    TooDeep,
    /// The room has `MAX_ENTRIES`, or the document had as many versions as can be counted.
    Full,
    /// Somebody else saved another version meanwhile.
    Changed,
    /// The copy would take the person past their storage.
    OverQuota,
    RateLimited,
    /// This server keeps no files.
    NoStorage,
    Durable(DurableError),
}

/// Everything in the libraries, by room.
pub(crate) type Libraries = HashMap<String, Library>;

#[derive(Debug, Default)]
pub(crate) struct Library {
    /// The highest number an entry had.
    last: u32,
    entries: BTreeMap<u32, Item>,
    /// The links to its documents (task T544).
    shares: BTreeMap<crewcraft_proto::library_shares::ShareId, shares::Share>,
}

#[derive(Debug)]
struct Item {
    folder: u32,
    name: String,
    /// Who made the folder, and when.
    by: String,
    at_ms: u64,
    /// The oldest first. None: it is a folder.
    versions: Vec<Version>,
    deleted: Option<(u64, String)>,
}

impl Item {
    fn is_folder(&self) -> bool {
        self.versions.is_empty()
    }

    fn entry(&self, number: u32) -> Entry {
        let last = self.versions.last();
        Entry {
            entry: number,
            name: self.name.clone(),
            by: clip(last.map_or(&self.by, |version| &version.by), MAX_AUTHOR),
            at_ms: last.map_or(self.at_ms, |version| version.at_ms),
            document: last.map(|version| Document { version: version.number, file: version.file, size: version.size }),
            deleted: self.deleted.as_ref().map(|(at_ms, by)| (*at_ms, clip(by, MAX_AUTHOR))),
        }
    }
}

/// Where a document is, in words.
pub(crate) struct Shelved {
    pub(crate) name: String,
    pub(crate) folders: Vec<String>,
    /// It or a folder above it was deleted.
    pub(crate) in_bin: bool,
}

impl Library {
    /// The folders from the top to `folder`, which is the last; `None` when it is no folder, or it or one above it was
    /// deleted.
    fn path(&self, mut folder: u32) -> Option<Vec<u32>> {
        let mut path = Vec::new();
        while folder != TOP {
            let item = self.entries.get(&folder).filter(|item| item.is_folder() && item.deleted.is_none())?;
            path.push(folder);
            folder = item.folder;
        }
        path.reverse();
        Some(path)
    }

    /// The entry, when neither it nor a folder above it was deleted.
    fn live(&self, entry: u32) -> Result<&Item, LibraryError> {
        let item = self.entries.get(&entry).filter(|item| item.deleted.is_none()).ok_or(LibraryError::NoSuchEntry)?;
        self.path(item.folder).map(|_| item).ok_or(LibraryError::NoSuchEntry)
    }

    /// Every version of every document, those in the bin among them, for an export (task T576).
    pub(crate) fn exported(&self) -> impl Iterator<Item = (u32, &Version, Shelved)> {
        self.entries.iter().flat_map(|(number, item)| item.versions.iter().map(|version| (*number, version, self.shelved(item))))
    }

    fn shelved(&self, item: &Item) -> Shelved {
        let (mut folders, mut in_bin, mut above) = (Vec::new(), item.deleted.is_some(), item.folder);
        while let Some(folder) = self.entries.get(&above) {
            in_bin |= folder.deleted.is_some();
            folders.push(folder.name.clone());
            above = folder.folder;
        }
        // The folder it was in is gone for good, and only the bin still has it.
        in_bin |= above != TOP;
        folders.reverse();
        Shelved { name: item.name.clone(), folders, in_bin }
    }

    /// Whether something other than `but` in `folder` has this name.
    fn has(&self, folder: u32, name: &str, but: u32) -> bool {
        let name = name.to_lowercase();
        self.entries.iter().any(|(entry, item)| *entry != but && item.folder == folder && item.deleted.is_none() && item.name.to_lowercase() == name)
    }

    /// How many folders deep the entry goes, itself counted; 0 for a document.
    fn height(&self, entry: u32) -> usize {
        if !self.entries.get(&entry).is_some_and(Item::is_folder) {
            return 0;
        }
        let inside = self.entries.iter().filter(|(_, item)| item.folder == entry && item.deleted.is_none());
        1 + inside.map(|(inside, _)| self.height(*inside)).max().unwrap_or(0)
    }

    /// Whether `entry` can be in `folder`: whether there is such a folder, and it does not get too deep.
    fn takes(&self, folder: u32, entry: u32) -> Result<(), LibraryError> {
        let path = self.path(folder).ok_or(LibraryError::NoSuchEntry)?;
        if path.contains(&entry) || path.len() + self.height(entry) > MAX_DEPTH { Err(LibraryError::TooDeep) } else { Ok(()) }
    }

    /// Whether something new called `name` can be put in `folder`.
    fn takes_new(&self, folder: u32, name: &str) -> Result<(), LibraryError> {
        if !valid_file_name(name) {
            return Err(LibraryError::BadName);
        }
        if self.path(folder).is_none() {
            return Err(LibraryError::NoSuchEntry);
        }
        if self.has(folder, name, TOP) {
            return Err(LibraryError::NameTaken);
        }
        if self.entries.len() >= MAX_ENTRIES || self.last == u32::MAX { Err(LibraryError::Full) } else { Ok(()) }
    }

    fn add(&mut self, item: Item) -> u32 {
        self.last += 1;
        self.entries.insert(self.last, item);
        self.last
    }

    /// `name`, or, where something in `folder` has it, the first of "name (2)", "name (3)" and so on that is free, with
    /// what a document's name ends with after the number. `None` when that is too long for a name.
    fn free_name(&self, folder: u32, name: &str, document: bool) -> Option<String> {
        let ends = if document { name.rfind('.').filter(|at| *at > 0).unwrap_or(name.len()) } else { name.len() };
        let (stem, end) = name.split_at(ends);
        let numbered = (2u32..).map(|number| format!("{stem} ({number}){end}"));
        let there = self.entries.values().filter(|item| item.folder == folder && item.deleted.is_none());
        let taken: HashSet<String> = there.map(|item| item.name.to_lowercase()).collect();
        std::iter::once(name.to_owned())
            .chain(numbered)
            .take_while(|name| name.len() <= MAX_FILE_NAME)
            .find(|name| !taken.contains(&name.to_lowercase()))
    }

    /// Take `entry` out for good, with all that is in it and was not deleted before it, and return their files.
    fn drop_entry(&mut self, entry: u32) -> Vec<[u8; 16]> {
        let mut files = Vec::new();
        let mut going = vec![entry];
        while let Some(entry) = going.pop() {
            let Some(item) = self.entries.remove(&entry) else { continue };
            self.shares.retain(|_, share| !share.is_to(entry));
            files.extend(item.versions.iter().map(|version| version.file));
            going.extend(self.entries.iter().filter(|(_, inside)| inside.folder == entry && inside.deleted.is_none()).map(|(inside, _)| *inside));
        }
        files
    }
}

/// What a change is made to, when it is made and when it is replayed.
pub(crate) struct Shelves<'a> {
    pub(crate) server: &'a Server,
    pub(crate) libraries: &'a mut Libraries,
    pub(crate) files: &'a mut HashMap<[u8; 16], StoredFile>,
    pub(crate) attached: &'a mut HashMap<[u8; 16], (String, u64)>,
}

impl Shelves<'_> {
    /// Check that `file` can be the file of a version in `room`: the person's own upload that nothing carries, taken as it is, or
    /// a new number for a copy of `source`.
    fn sound(&self, room: &str, actor: &str, source: [u8; 16], file: [u8; 16]) -> Result<StoredFile, LibraryError> {
        let stored = self.files.get(&source).ok_or(LibraryError::NoSuchFile)?;
        if source == file {
            let own = stored.uploader == actor && !self.attached.contains_key(&file);
            return if own { Ok(StoredFile { room: room.to_owned(), ..stored.clone() }) } else { Err(LibraryError::NoSuchFile) };
        }
        if self.files.contains_key(&file) {
            return Err(LibraryError::NoSuchFile);
        }
        Ok(StoredFile { room: room.to_owned(), uploader: actor.to_owned(), ..stored.clone() })
    }

    fn keep(&mut self, file: [u8; 16], stored: StoredFile) {
        self.attached.insert(file, (stored.room.clone(), 0));
        self.files.insert(file, stored);
    }

    /// Forget these files, and return the hashes of their bytes.
    fn forget(&mut self, files: Vec<[u8; 16]>) -> Vec<[u8; 32]> {
        files
            .into_iter()
            .filter_map(|file| {
                self.attached.remove(&file);
                self.files.remove(&file).map(|stored| stored.sha256)
            })
            .collect()
    }

    /// Save `file`, as `sound` says it is, as the next version of a document of its room whose last one is `seen`: its number,
    /// and the bytes that a version dropped for it had. An error changes nothing.
    fn add_version(&mut self, now_ms: u64, entry: u32, seen: u16, file: [u8; 16], stored: StoredFile) -> Result<(u16, Vec<[u8; 32]>), LibraryError> {
        let room = stored.room.clone();
        let last = self.libraries.get(&room).ok_or(LibraryError::NoSuchEntry)?.live(entry)?.versions.last().ok_or(LibraryError::NoSuchEntry)?.number;
        if last != seen {
            return Err(LibraryError::Changed);
        }
        let number = last.checked_add(1).ok_or(LibraryError::Full)?;
        let made = Version { number, file, size: stored.size, by: stored.uploader.clone(), at_ms: now_ms };
        self.keep(file, stored);
        let versions = self.of(&room).entries.get_mut(&entry).map(|item| &mut item.versions).ok_or(LibraryError::NoSuchEntry)?;
        versions.push(made);
        let over = versions.len().saturating_sub(MAX_VERSIONS);
        let gone = versions.drain(..over).map(|version| version.file).collect();
        Ok((number, self.forget(gone)))
    }

    /// Make one change: the number of the entry, and the bytes that a version dropped for it had. An error changes nothing.
    fn change(
        &mut self,
        room: &str,
        actor: &str,
        now_ms: u64,
        change: &Change,
        file: Option<[u8; 16]>,
    ) -> Result<(u32, Vec<[u8; 32]>), LibraryError> {
        let service = self.server.room(room).map_err(|_| LibraryError::NoSuchRoom)?;
        service.role(actor).ok_or(LibraryError::NoSuchRoom)?;
        service.may_post(actor).map_err(|_| LibraryError::NotAllowed)?;
        let empty = Library::default();
        let library = self.libraries.get(room).unwrap_or(&empty);
        let item =
            |name: &str, folder: u32, versions| Item { folder, name: name.to_owned(), by: actor.to_owned(), at_ms: now_ms, versions, deleted: None };
        let no_bytes = Vec::new();
        Ok(match change {
            Change::NewFolder { folder, name } => {
                library.takes_new(*folder, name)?;
                if library.path(*folder).map_or(0, |path| path.len()) >= MAX_DEPTH {
                    return Err(LibraryError::TooDeep);
                }
                let made = item(name, *folder, Vec::new());
                (self.of(room).add(made), no_bytes)
            }
            Change::NewDocument { folder, name, file: source } => {
                library.takes_new(*folder, name)?;
                let file = file.ok_or(LibraryError::NoSuchFile)?;
                let stored = self.sound(room, actor, *source, file)?;
                let made = item(name, *folder, vec![Version { number: 1, file, size: stored.size, by: actor.to_owned(), at_ms: now_ms }]);
                self.keep(file, stored);
                (self.of(room).add(made), no_bytes)
            }
            Change::NewVersion { entry, seen, file: source } => {
                let file = file.ok_or(LibraryError::NoSuchFile)?;
                let stored = self.sound(room, actor, *source, file)?;
                let (_, gone) = self.add_version(now_ms, *entry, *seen, file, stored)?;
                (*entry, gone)
            }
            Change::Rename { entry, name } => {
                let folder = library.live(*entry)?.folder;
                if !valid_file_name(name) {
                    return Err(LibraryError::BadName);
                }
                if library.has(folder, name, *entry) {
                    return Err(LibraryError::NameTaken);
                }
                self.set(room, *entry, |item| item.name.clone_from(name))
            }
            Change::Move { entry, folder } => {
                let name = &library.live(*entry)?.name;
                library.takes(*folder, *entry)?;
                if library.has(*folder, name, *entry) {
                    return Err(LibraryError::NameTaken);
                }
                self.set(room, *entry, |item| item.folder = *folder)
            }
            Change::Delete { entry } => {
                library.live(*entry)?;
                self.set(room, *entry, |item| item.deleted = Some((now_ms, actor.to_owned())))
            }
            Change::Restore { entry } => {
                let item = library.entries.get(entry).filter(|item| item.deleted.is_some()).ok_or(LibraryError::NoSuchEntry)?;
                let folder = if library.takes(item.folder, *entry).is_ok() { item.folder } else { TOP };
                let name = library.free_name(folder, &item.name, !item.is_folder()).ok_or(LibraryError::NameTaken)?;
                self.set(room, *entry, |item| (item.folder, item.name, item.deleted) = (folder, name, None))
            }
        })
    }

    fn of(&mut self, room: &str) -> &mut Library {
        self.libraries.entry(room.to_owned()).or_default()
    }

    fn set(&mut self, room: &str, entry: u32, set: impl FnOnce(&mut Item)) -> (u32, Vec<[u8; 32]>) {
        if let Some(item) = self.of(room).entries.get_mut(&entry) {
            set(item);
        }
        (entry, Vec::new())
    }

    /// Take a deleted entry out for good, and return the hashes of its bytes. `None` when it is not in the bin.
    fn drop_deleted(&mut self, room: &str, entry: u32) -> Option<Vec<[u8; 32]>> {
        let library = self.libraries.get_mut(room)?;
        library.entries.get(&entry).filter(|item| item.deleted.is_some())?;
        let files = library.drop_entry(entry);
        Some(self.forget(files))
    }
}

/// Apply a library record from the journal; any other `op` is handed back. `Err` for a record that cannot follow what is
/// there, which only a damaged journal has.
pub(crate) fn replay(mut shelves: Shelves<'_>, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::Library { room, actor, now_ms, change, file } => shelves.change(&room, &actor, now_ms, &change, file).map(|_| None).map_err(|_| ()),
        Op::LibraryShare { room, actor, now_ms, share, what } => shelves.share(&room, &actor, now_ms, &share, what).map(|_| None).map_err(|_| ()),
        Op::LibraryDrop { room, entry } => shelves.drop_deleted(&room, entry).map(|_| None).ok_or(()),
        op => Ok(Some(op)),
    }
}

impl DurableServer {
    fn library(&self, user: &str, room: &str) -> Result<Option<&Library>, LibraryError> {
        if self.file_store().is_none() {
            return Err(LibraryError::NoStorage);
        }
        let is_in = self.server().room(room).is_ok_and(|room| room.role(user).is_some());
        if is_in { Ok(self.libraries.get(room)) } else { Err(LibraryError::NoSuchRoom) }
    }

    /// What `user` finds in a folder of the library of `room`, or in its bin, after the entry at `after`.
    pub fn library_page(&self, user: &str, room: &str, at: Where, after: Option<&Place>) -> Result<Page, LibraryError> {
        let empty = Library::default();
        let library = self.library(user, room)?.unwrap_or(&empty);
        let path = if let Where::Folder(folder) = at { library.path(folder).ok_or(LibraryError::NoSuchEntry)? } else { Vec::new() };
        let is_there = |item: &Item| match at {
            Where::Folder(folder) => item.folder == folder && item.deleted.is_none(),
            Where::Bin => item.deleted.is_some(),
        };
        let mut found: Vec<(Place, &Item)> = library
            .entries
            .iter()
            .filter(|(_, item)| is_there(item))
            .map(|(entry, item)| (Place { document: !item.is_folder(), name: item.name.clone(), entry: *entry }, item))
            .filter(|(place, _)| after.is_none_or(|after| after.order() < place.order()))
            .collect();
        found.sort_by_cached_key(|(place, _)| (place.document, place.name.to_lowercase(), place.name.clone(), place.entry));
        let more = found.len() > MAX_PAGE;
        found.truncate(MAX_PAGE);
        let name = |folder: &u32| Some((*folder, library.entries.get(folder)?.name.clone()));
        Ok(Page {
            path: path.iter().filter_map(name).collect(),
            entries: found.into_iter().map(|(place, item)| item.entry(place.entry)).collect(),
            more,
        })
    }

    /// The documents `ask` is about in the libraries of the rooms `user` is in now, the one changed last first, and whether
    /// there are more. A room the person is not in is as one that does not exist: it has none.
    pub fn find_documents(&self, user: &str, ask: &Find) -> Result<(Vec<FoundDocument>, bool), LibraryError> {
        if self.file_store().is_none() {
            return Err(LibraryError::NoStorage);
        }
        let text = ask.text.trim().to_lowercase();
        let mut found = Vec::new();
        for (room, in_named) in self.rooms_named(user, ask.room.as_deref(), &text) {
            let Some(library) = self.libraries.get(&room) else { continue };
            for (number, item) in library.entries.iter().filter(|(_, item)| item.deleted.is_none()) {
                let Some(stored) = item.versions.last().and_then(|version| self.files.get(&version.file)) else { continue };
                let has = |name: &str| name.to_lowercase().contains(&text);
                let Some(path) = library.path(item.folder).filter(|_| is_of(ask.kind, stored, &item.name)) else { continue };
                let name = |folder: &u32| Some((*folder, library.entries.get(folder)?.name.clone()));
                let path: Vec<(u32, String)> = path.iter().filter_map(name).collect();
                let entry = item.entry(*number);
                if !(in_named || has(&item.name) || has(&entry.by) || path.iter().any(|(_, name)| has(name))) {
                    continue;
                }
                let document = FoundDocument { room: room.clone(), path, entry };
                if ask.after.as_ref().is_none_or(|after| after.order() < document.spot().order()) {
                    found.push(document);
                }
            }
        }
        found.sort_unstable_by(|one, next| one.spot().order().cmp(&next.spot().order()));
        let more = found.len() > MAX_FOUND;
        found.truncate(MAX_FOUND);
        Ok((found, more))
    }

    /// The versions of a document, the newest first.
    pub fn document_versions(&self, user: &str, room: &str, entry: u32) -> Result<Vec<Version>, LibraryError> {
        let library = self.library(user, room)?.ok_or(LibraryError::NoSuchEntry)?;
        let item = library.live(entry)?;
        if item.is_folder() {
            return Err(LibraryError::NoSuchEntry);
        }
        Ok(item.versions.iter().rev().map(|version| Version { by: clip(&version.by, MAX_AUTHOR), ..version.clone() }).collect())
    }

    /// The folder, the name and the newest version of a document `user` finds in the library of `room`.
    pub(crate) fn live_document(&self, user: &str, room: &str, entry: u32) -> Result<(u32, String, Version), LibraryError> {
        let item = self.library(user, room)?.ok_or(LibraryError::NoSuchEntry)?.live(entry)?;
        let version = item.versions.last().ok_or(LibraryError::NoSuchEntry)?;
        Ok((item.folder, item.name.clone(), version.clone()))
    }

    /// Make one change to the library of `room` as `user`, and return the number of the entry it is about.
    pub fn change_library(&mut self, user: &str, room: &str, change: &Change, now_ms: u64) -> Result<u32, LibraryError> {
        self.check_alive().map_err(LibraryError::Durable)?;
        self.library(user, room)?;
        let file = match change {
            Change::NewDocument { file, .. } | Change::NewVersion { file, .. } => Some(self.file_for(user, room, file)?),
            _ => None,
        };
        if !self.server.take_token(user, now_ms) {
            return Err(LibraryError::RateLimited);
        }
        let (entry, gone) = self.shelves().change(room, user, now_ms, change, file)?;
        let record = Op::Library { room: room.to_owned(), actor: user.to_owned(), now_ms, change: change.clone(), file };
        self.record(&record).map_err(LibraryError::Durable)?;
        self.remove_bytes(&gone);
        Ok(entry)
    }

    fn shelves(&mut self) -> Shelves<'_> {
        Shelves { server: &self.server, libraries: &mut self.libraries, files: &mut self.files, attached: &mut self.attached }
    }

    /// The file a new version made from `source` has: `source` itself when it is an upload of theirs to this room that nothing
    /// carries, else a new one for a copy of what they can read.
    fn file_for(&self, user: &str, room: &str, source: &[u8; 16]) -> Result<[u8; 16], LibraryError> {
        let stored = self.files.get(source).filter(|_| !self.detached.contains(source)).ok_or(LibraryError::NoSuchFile)?;
        if stored.room == room && stored.uploader == user && self.is_unposted(source) {
            return Ok(*source);
        }
        self.copy_of(user, source).map(|(file, _)| file)
    }

    /// A file `user` can read in a message or a library.
    pub(crate) fn readable_file(&self, user: &str, source: &[u8; 16]) -> Result<&StoredFile, LibraryError> {
        let stored = self.files.get(source).filter(|_| !self.detached.contains(source)).ok_or(LibraryError::NoSuchFile)?;
        if !self.server.room(&stored.room).is_ok_and(|room| room.role(user).is_some()) || self.is_unposted(source) {
            return Err(LibraryError::NoSuchFile);
        }
        Ok(stored)
    }

    /// The number of a new copy for `user` of a file they can read or of a sticker (task T641), and that file.
    fn copy_of(&self, user: &str, source: &[u8; 16]) -> Result<([u8; 16], StoredFile), LibraryError> {
        let stored = match self.server.stickers.as_file(source) {
            Some(sticker) => sticker,
            None => self.readable_file(user, source)?.clone(),
        };
        if self.storage_used(user).saturating_add(stored.size) > self.quota() {
            return Err(LibraryError::OverQuota);
        }
        let mut file = [0u8; 16];
        OsRng.fill_bytes(&mut file);
        Ok((file, stored))
    }

    /// Copy a file `user` can read, as `name`, for a message of theirs in `room`, and return the copy's id (task T543). It is
    /// as if they had uploaded it there: it counts for their storage, and is dropped when no message takes it.
    pub fn take_file(&mut self, user: &str, room: &str, source: &[u8; 16], name: &str, now_ms: u64) -> Result<[u8; 16], LibraryError> {
        self.check_alive().map_err(LibraryError::Durable)?;
        let (file, stored) = self.copy_of(user, source)?;
        let copy = StoredFile { room: room.to_owned(), uploader: user.to_owned(), name: name.to_owned(), ..stored };
        if !self.server.take_token(user, now_ms) {
            return Err(LibraryError::RateLimited);
        }
        self.record_file(file, copy).map(|()| file).map_err(|error| match error {
            FileError::Durable(error) => LibraryError::Durable(error),
            FileError::NotMember => LibraryError::NoSuchRoom,
            FileError::BadName => LibraryError::BadName,
            FileError::Empty | FileError::DuplicateId => LibraryError::NoSuchFile,
        })
    }

    /// Remove these bytes, but for those a file, a person's picture or a sticker still has.
    pub(crate) fn remove_bytes(&self, gone: &[[u8; 32]]) {
        for sha256 in gone {
            if !self.files.values().any(|file| file.sha256 == *sha256)
                && !self.server().pictures.hashes().any(|picture| picture == sha256)
                && !self.server().stickers.hashes().any(|sticker| sticker == sha256)
                && let Some(store) = self.file_store()
            {
                store.remove(sha256);
            }
        }
    }

    /// Take out for good what was deleted `KEPT_MS` ago, and return how many entries that were. Asked with
    /// `drop_unposted`, and like it the record goes first and the bytes after it. A library that is held (task T577) keeps its.
    pub fn empty_bins(&mut self, now_ms: u64) -> Result<usize, DurableError> {
        self.check_alive()?;
        let old = |item: &Item| item.deleted.as_ref().is_some_and(|(at_ms, _)| now_ms.saturating_sub(*at_ms) >= KEPT_MS);
        let kept: HashSet<&String> = self.libraries.iter().filter(|(room, library)| self.holds_bin(room, library)).map(|(room, _)| room).collect();
        let found = |(room, library): (&String, &Library)| {
            library.entries.iter().filter(|(_, item)| old(item)).map(|(entry, _)| (room.clone(), *entry)).collect::<Vec<_>>()
        };
        let found: Vec<(String, u32)> = self.libraries.iter().filter(|(room, _)| !kept.contains(room)).flat_map(found).collect();
        for (room, entry) in &found {
            self.record(&Op::LibraryDrop { room: room.clone(), entry: *entry })?;
            let gone = self.shelves().drop_deleted(room, *entry).unwrap_or_default();
            self.remove_bytes(&gone);
        }
        Ok(found.len())
    }
}
