//! The libraries of the person's rooms as folders of this computer, for its file manager and its programs (task T549).
//!
//! Owns: what the folders are called, which version of a document a program has seen, and how a document is read and saved a
//! part at a time. `crewcraft_dav` shows it at an address of this computer. It has no session of its own: each step is a `Job`
//! for whoever has it, so that messages and calls go on between the steps. Called by: `main` (`library open`),
//! `file_manager`. Calls: `signed_in`, `transfers`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use crewcraft_dav::Server;
use crewcraft_dav::tree::{Contents, File, Names, Node, Refused, Tree};
use crewcraft_proto::library::{Change, Document, Entry, Page, Place, TOP, Where};
use crewcraft_proto::request::MAX_CHUNK;

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::library_commands::{
    E_BAD_NAME, E_CONFLICT, E_LIBRARY_FULL, E_NAME_TAKEN, E_NO_SUCH_FILE, E_NO_SUCH_ROOM, E_NOT_ALLOWED, E_OVER_QUOTA, E_RATE_LIMITED, E_TOO_DEEP,
};
use crate::room_commands::{label, printable};
use crate::rule_commands::E_NOT_BY_RULE;
use crate::signed_in::{FileOpError, SignedInSession};
use crate::transfers::Upload;

/// What a server takes at most (its `MAX_FILE_SIZE`), so that a program hears of it before the file is sent.
const MAX_SIZE: u64 = 100 * 1024 * 1024;
/// Programs ask for the same thing many times in a row.
const FRESH: Duration = Duration::from_secs(2);
/// How long a change waits for the server, which takes only so many in a while.
const PATIENCE: Duration = Duration::from_secs(30);
/// The most folders and documents that are copied as one folder.
const MAX_COPIED: usize = 100;
/// How often the server hears from a session that shows libraries and nothing else.
const PING: Duration = Duration::from_secs(20);

/// One step for whoever has the session. Dropping it says that nobody can be asked now.
pub type Job = Box<dyn FnOnce(&mut SignedInSession) + Send>;

/// The libraries are shown until this is dropped.
pub struct Shown {
    pub jobs: Receiver<Job>,
    server: Server,
}

impl Shown {
    pub fn start(now_ms: u64) -> io::Result<Self> {
        let (tree, jobs) = LibraryTree::new(now_ms);
        Ok(Self { jobs, server: serve_tree(tree)? })
    }

    /// The `http` address. Whoever has it can do here what the person can.
    #[must_use]
    pub fn address(&self) -> String {
        self.server.address()
    }

    /// What this computer's file manager takes for the address.
    #[must_use]
    pub fn place(&self) -> String {
        crate::file_manager::place(&self.address(), &[])
    }
}

/// Show `tree` at an address of this computer.
pub(crate) fn serve_tree(tree: LibraryTree) -> io::Result<Server> {
    let folder = std::env::temp_dir().join(format!("crewcraft-{}", crewcraft_dav::secret()?));
    Server::start(Box::new(tree), &folder, MAX_SIZE)
}

/// Do the steps of `jobs` until `is_done`, or until the connection is lost.
pub fn serve(session: &mut SignedInSession, jobs: &Receiver<Job>, is_done: &mut dyn FnMut() -> bool) -> Result<(), LabError> {
    let mut heard = Instant::now();
    while !is_done() {
        match jobs.recv_timeout(Duration::from_millis(100)) {
            Ok(job) => job(session),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if heard.elapsed() > PING {
            session.ping()?;
            heard = Instant::now();
        }
    }
    Ok(())
}

/// Gives a step to whoever has the session; false when nobody will take it.
#[derive(Clone)]
struct Line(Arc<dyn Fn(Job) -> bool + Send + Sync>);

impl Line {
    fn ask<T: Send + 'static>(&self, act: impl FnOnce(&mut SignedInSession) -> T + Send + 'static) -> Result<T, Refused> {
        let (answer, answers) = mpsc::channel();
        let job: Job = Box::new(move |session| {
            let _ = answer.send(act(session));
        });
        if !(self.0)(job) {
            return Err(Refused::Offline);
        }
        answers.recv().map_err(|_| Refused::Offline)
    }

    /// As `ask`, again while the server says that it was too much at once.
    fn insist<T, A>(&self, act: A) -> Result<T, Refused>
    where
        T: Send + 'static,
        A: Fn(&mut SignedInSession) -> Result<T, LabError> + Clone + Send + 'static,
    {
        let until = Instant::now() + PATIENCE;
        loop {
            match self.ask(act.clone())? {
                Err(LabError::Chat(ChatError::Rejected(E_RATE_LIMITED))) if Instant::now() < until => std::thread::sleep(Duration::from_millis(250)),
                answer => return answer.map_err(|error| refused(&error)),
            }
        }
    }
}

fn refused(error: &LabError) -> Refused {
    let LabError::Chat(ChatError::Rejected(code)) = error else { return Refused::Offline };
    match *code {
        E_NO_SUCH_ROOM | E_NO_SUCH_FILE => Refused::NotThere,
        E_NOT_ALLOWED | E_TOO_DEEP | E_NOT_BY_RULE => Refused::NotAllowed,
        E_NAME_TAKEN => Refused::Taken,
        E_CONFLICT => Refused::Conflict,
        E_BAD_NAME => Refused::BadName,
        E_OVER_QUOTA | E_LIBRARY_FULL => Refused::Full,
        _ => Refused::Offline,
    }
}

fn file_refused(error: &FileOpError) -> Refused {
    match error {
        FileOpError::Lab(error) => refused(error),
        FileOpError::Local(_) => Refused::Offline,
    }
}

fn is_same(one: &str, other: &str) -> bool {
    one == other || one.to_lowercase() == other.to_lowercase()
}

/// What `names` are called in a file manager: without what it cannot show, and no two the same. `windows` allows less.
fn shown_names<'a>(names: impl Iterator<Item = &'a str>, windows: bool) -> Vec<String> {
    let mut taken = HashSet::new();
    let shown = |name: &str| {
        let is_bad = |c: char| matches!(c, '/' | '\\') || (windows && matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'));
        let name = printable(name).replace(is_bad, "_");
        let name = if windows { name.trim_end_matches(['.', ' ']) } else { name.as_str() };
        if matches!(name, "" | "." | "..") { "_".to_owned() } else { name.to_owned() }
    };
    let mut other = |name: String| {
        let (stem, end) = match name.rfind('.') {
            Some(at) if at > 0 => name.split_at(at),
            _ => (name.as_str(), ""),
        };
        let numbered = (2u32..).map(|number| format!("{stem} ({number}){end}"));
        std::iter::once(name.clone()).chain(numbered).find(|name| taken.insert(name.to_lowercase())).unwrap_or_default()
    };
    names.map(|name| other(shown(name))).collect()
}

/// What a name stands for.
type Listed<T> = Vec<(String, T)>;

fn named<T: Clone>(listed: &Listed<T>, name: &str) -> Option<T> {
    listed.iter().find(|(shown, _)| is_same(shown, name)).map(|(_, what)| what.clone())
}

fn listed<T>(all: Vec<(String, T)>) -> Listed<T> {
    let names = shown_names(all.iter().map(|(name, _)| name.as_str()), cfg!(windows));
    names.into_iter().zip(all.into_iter().map(|(_, what)| what)).collect()
}

/// The rooms that are shown, by what they are called.
fn rooms_of(session: &mut SignedInSession) -> Result<Listed<String>, LabError> {
    let rooms = session.list_rooms()?.unwrap_or_default();
    let name = |room: &str| match session.team_of(room) {
        Some(team) => format!("{} - {}", team.name, label(session, room)),
        None if session.direct_people().get(room).is_some_and(String::is_empty) => "Your files".to_owned(),
        None => label(session, room),
    };
    let open = rooms.into_iter().filter(|room| !session.archived_rooms().contains(room));
    Ok(listed(open.map(|room| (name(&room), room)).collect()))
}

/// All that is in a folder, whose entries after a place `page` reads.
fn entries_of<E>(mut page: impl FnMut(Option<Place>) -> Result<Page, E>) -> Result<Listed<Entry>, E> {
    let mut all: Vec<Entry> = Vec::new();
    loop {
        let next = page(all.last().map(Entry::place))?;
        let is_last = !next.more || next.entries.is_empty();
        all.extend(next.entries);
        if is_last {
            return Ok(listed(all.into_iter().map(|entry| (entry.name.clone(), entry)).collect()));
        }
    }
}

/// The names that lead to `folder` of the library of `room`; `None` when it is not shown.
pub(crate) fn names_of(session: &mut SignedInSession, room: &str, folder: u32) -> Result<Option<Vec<String>>, LabError> {
    let Some((name, _)) = rooms_of(session)?.into_iter().find(|(_, shown)| shown == room) else { return Ok(None) };
    let mut names = vec![name];
    let mut above = TOP;
    for (step, _) in session.library_page(room, Where::Folder(folder), None)?.path {
        let there = entries_of(|after| session.library_page(room, Where::Folder(above), after))?;
        let Some((name, _)) = there.into_iter().find(|(_, entry)| entry.entry == step) else { return Ok(None) };
        names.push(name);
        above = step;
    }
    Ok(Some(names))
}

/// A folder of a room's library, and an entry's number in its room.
type Folder = (String, u32);

/// What is at a path.
enum Found {
    Top,
    /// A room, or a folder of its library.
    Folder(Folder, u64),
    Document(String, Entry, Document),
}

pub struct LibraryTree {
    line: Line,
    /// What rooms are dated.
    began_ms: u64,
    rooms: Option<(Instant, Listed<String>)>,
    folders: BTreeMap<Folder, (Instant, Listed<Entry>)>,
    /// The version of each document that a program of this computer read or wrote last.
    seen: BTreeMap<(String, u32), u16>,
}

impl LibraryTree {
    /// The libraries, and the steps they take.
    #[must_use]
    pub fn new(now_ms: u64) -> (Self, Receiver<Job>) {
        let (line, jobs) = mpsc::channel();
        (Self::sending(now_ms, move |job| line.send(job).is_ok()), jobs)
    }

    /// The libraries, with `send` for their steps: false when nobody will take one.
    pub(crate) fn sending(now_ms: u64, send: impl Fn(Job) -> bool + Send + Sync + 'static) -> Self {
        Self { line: Line(Arc::new(send)), began_ms: now_ms, rooms: None, folders: BTreeMap::new(), seen: BTreeMap::new() }
    }

    /// The rooms by what the app calls them: a channel with its team, and one's own notes as one's files.
    fn rooms(&mut self) -> Result<&Listed<String>, Refused> {
        let kept = self.rooms.take().filter(|(at, _)| at.elapsed() < FRESH);
        let rooms = match kept {
            Some(kept) => kept,
            None => (Instant::now(), self.line.insist(rooms_of)?),
        };
        Ok(&self.rooms.insert(rooms).1)
    }

    fn entries(&mut self, folder: &Folder) -> Result<Listed<Entry>, Refused> {
        if let Some((_, listed)) = self.folders.get(folder).filter(|(at, _)| at.elapsed() < FRESH) {
            return Ok(listed.clone());
        }
        self.folders.retain(|_, (at, _)| at.elapsed() < FRESH);
        let listed = entries_of(|after| {
            let (room, at) = (folder.0.clone(), Where::Folder(folder.1));
            self.line.insist(move |session| session.library_page(&room, at, after.clone()))
        })?;
        self.folders.insert(folder.clone(), (Instant::now(), listed.clone()));
        Ok(listed)
    }

    fn find(&mut self, path: &Names) -> Result<Found, Refused> {
        let Some((room, names)) = path.split_first() else { return Ok(Found::Top) };
        let room = named(self.rooms()?, room).ok_or(Refused::NotThere)?;
        let mut found = Found::Folder((room.clone(), TOP), self.began_ms);
        for name in names {
            let Found::Folder(folder, _) = &found else { return Err(Refused::NotThere) };
            let entry = named(&self.entries(folder)?, name).ok_or(Refused::NotThere)?;
            found = match entry.document {
                None => Found::Folder((room.clone(), entry.entry), entry.at_ms),
                Some(document) => Found::Document(room.clone(), entry, document),
            };
        }
        Ok(found)
    }

    /// The folder that `path` is in, what is there by that name, and the name. Rooms are not made here.
    fn spot<'a>(&mut self, path: &'a Names) -> Result<(Folder, Option<Entry>, &'a str), Refused> {
        let Some((name, above)) = path.split_last().filter(|(_, above)| !above.is_empty()) else { return Err(Refused::NotAllowed) };
        match self.find(above) {
            Ok(Found::Folder(folder, _)) => {
                let there = named(&self.entries(&folder)?, name);
                Ok((folder, there, name))
            }
            Ok(_) | Err(Refused::NotThere) => Err(Refused::NoFolder),
            Err(why) => Err(why),
        }
    }

    /// The entry at `path`, and the folder it is in: not a room.
    fn entry(&mut self, path: &Names) -> Result<(Folder, Entry), Refused> {
        let (folder, there, _) = self.spot(path)?;
        there.map(|entry| (folder, entry)).ok_or(Refused::NotThere)
    }

    fn change(&mut self, room: &str, change: Change) -> Result<u32, Refused> {
        let room = room.to_owned();
        self.folders.retain(|(other, _), _| *other != room);
        self.line.insist(move |session| session.change_library(&room, change.clone()))
    }

    fn new_document(&mut self, (room, folder): &Folder, name: &str, file: [u8; 16]) -> Result<(), Refused> {
        let entry = self.change(room, Change::NewDocument { folder: *folder, name: name.to_owned(), file })?;
        self.seen.insert((room.clone(), entry), 1);
        Ok(())
    }

    /// The version that a program took for the last one, which is what it writes over.
    fn seen(&self, room: &str, entry: &Entry, document: Document) -> u16 {
        self.seen.get(&(room.to_owned(), entry.entry)).copied().unwrap_or(document.version)
    }

    fn new_version(&mut self, room: &str, entry: &Entry, document: Document, file: [u8; 16]) -> Result<(), Refused> {
        let seen = self.seen(room, entry, document);
        self.change(room, Change::NewVersion { entry: entry.entry, seen, file })?;
        self.seen.insert((room.to_owned(), entry.entry), seen.saturating_add(1));
        Ok(())
    }

    /// Send the file at `from`, a part at a time.
    fn upload(&self, room: &str, name: &str, from: &Path) -> Result<[u8; 16], Refused> {
        let (room, name) = (room.to_owned(), name.to_owned());
        let file = fs::File::open(from).map_err(|_| Refused::Offline)?;
        let begun = self.line.ask(move |session| Upload::begin(session, &room, name, Box::new(file)))?;
        let mut upload = begun.map_err(|error| file_refused(&error))?;
        loop {
            let (back, part) = self.line.ask(move |session| {
                let part = upload.part(session, MAX_CHUNK);
                (upload, part)
            })?;
            upload = back;
            if let Some(uploaded) = part.map_err(|error| file_refused(&error))? {
                return Ok(uploaded.file);
            }
        }
    }

    /// A folder of the library and all that is in it, as `name` in the folder `to`: all of it, or nothing.
    fn copy_folder(&mut self, folder: Folder, to: &Folder, name: &str) -> Result<(), Refused> {
        // Each with the place in this list of the folder it is in. All is known before anything is made.
        let mut all: Vec<(usize, String, u32, Option<Document>)> = vec![(0, name.to_owned(), folder.1, None)];
        let mut at = 0;
        while let Some((_, _, entry, document)) = all.get(at) {
            if document.is_none() {
                let inside = self.entries(&(folder.0.clone(), *entry))?;
                all.extend(inside.into_iter().map(|(_, entry)| (at, entry.name, entry.entry, entry.document)));
            }
            if all.len() > MAX_COPIED {
                return Err(Refused::TooLarge);
            }
            at += 1;
        }
        let mut made: Vec<u32> = Vec::new();
        for (above, name, _, document) in all {
            let folder = made.get(above).copied().unwrap_or(to.1);
            let change = match document {
                None => Change::NewFolder { folder, name },
                Some(document) => Change::NewDocument { folder, name, file: document.file },
            };
            match self.change(&to.0, change) {
                Ok(entry) => made.push(entry),
                Err(why) => {
                    if let Some(entry) = made.first() {
                        let _ = self.change(&to.0, Change::Delete { entry: *entry });
                    }
                    return Err(why);
                }
            }
        }
        Ok(())
    }

    /// `entry` of the room `from` as `name` in `folder`, where nothing has that name.
    fn copy(&mut self, from: &str, entry: &Entry, folder: &Folder, name: &str) -> Result<(), Refused> {
        match entry.document {
            Some(document) => self.new_document(folder, name, document.file),
            None => self.copy_folder((from.to_owned(), entry.entry), folder, name),
        }
    }
}

impl Tree for LibraryTree {
    fn node(&mut self, path: &Names) -> Result<Node, Refused> {
        let name = path.last().cloned().unwrap_or_default();
        Ok(match self.find(path)? {
            Found::Top => Node { name, file: None, changed_ms: self.began_ms },
            Found::Folder(_, changed_ms) => Node { name, file: None, changed_ms },
            Found::Document(_, entry, document) => node(name, &entry, Some(document)),
        })
    }

    fn list(&mut self, path: &Names) -> Result<Vec<Node>, Refused> {
        let changed_ms = self.began_ms;
        match self.find(path)? {
            Found::Top => Ok(self.rooms()?.iter().map(|(name, _)| Node { name: name.clone(), file: None, changed_ms }).collect()),
            Found::Folder(folder, _) => Ok(self.entries(&folder)?.into_iter().map(|(name, entry)| node(name, &entry, entry.document)).collect()),
            Found::Document(..) => Err(Refused::NotThere),
        }
    }

    fn read(&mut self, path: &Names) -> Result<Box<dyn Contents>, Refused> {
        let Found::Document(room, entry, document) = self.find(path)? else { return Err(Refused::NotThere) };
        self.seen.insert((room, entry.entry), document.version);
        Ok(Box::new(Remote { line: self.line.clone(), file: document.file, size: document.size, at: 0, part: Vec::new(), part_at: 0 }))
    }

    fn write(&mut self, path: &Names, from: &Path, _size: u64) -> Result<(), Refused> {
        let (folder, there, name) = self.spot(path)?;
        let Some(entry) = there else {
            let file = self.upload(&folder.0, name, from)?;
            return self.new_document(&folder, name, file);
        };
        let document = entry.document.ok_or(Refused::Taken)?;
        if document.version > self.seen(&folder.0, &entry, document) {
            return Err(Refused::Conflict);
        }
        let file = self.upload(&folder.0, &entry.name, from)?;
        self.new_version(&folder.0, &entry, document, file)
    }

    fn make_folder(&mut self, path: &Names) -> Result<(), Refused> {
        let ((room, folder), _, name) = self.spot(path)?;
        self.change(&room, Change::NewFolder { folder, name: name.to_owned() }).map(|_| ())
    }

    fn remove(&mut self, path: &Names) -> Result<(), Refused> {
        let ((room, _), entry) = self.entry(path)?;
        self.change(&room, Change::Delete { entry: entry.entry }).map(|_| ())
    }

    fn move_to(&mut self, from: &Names, to: &Names) -> Result<(), Refused> {
        let ((room, above), entry) = self.entry(from)?;
        let (folder, there, name) = self.spot(to)?;
        let name = kept_name(&entry, from, name);
        let number = entry.entry;
        let is_itself = folder.0 == room && there.as_ref().is_some_and(|there| there.entry == number);
        if folder.0 != room || (there.is_some() && !is_itself) {
            self.copy_to(from, to)?;
            return self.change(&room, Change::Delete { entry: number }).map(|_| ());
        }
        let rename = |name: &str| Change::Rename { entry: number, name: name.to_owned() };
        let mut steps = Vec::new();
        if folder.1 != above {
            steps.push((Change::Move { entry: number, folder: folder.1 }, Change::Move { entry: number, folder: above }));
        }
        if name != entry.name {
            steps.push((rename(name), rename(&entry.name)));
        }
        if steps.len() == 2 && named(&self.entries(&folder)?, &entry.name).is_some() {
            // Its old name is taken there.
            steps.reverse();
        }
        let mut back = None;
        for (step, undo) in steps {
            if let Err(why) = self.change(&room, step) {
                if let Some(undo) = back {
                    let _ = self.change(&room, undo);
                }
                return Err(why);
            }
            back = Some(undo);
        }
        Ok(())
    }

    fn copy_to(&mut self, from: &Names, to: &Names) -> Result<(), Refused> {
        let ((room, _), entry) = self.entry(from)?;
        let (folder, there, name) = self.spot(to)?;
        match (there, entry.document) {
            (None, _) => self.copy(&room, &entry, &folder, kept_name(&entry, from, name)),
            (Some(there), Some(document)) => {
                let last = there.document.ok_or(Refused::Taken)?;
                self.new_version(&folder.0, &there, last, document.file)
            }
            (Some(_), None) => Err(Refused::Taken),
        }
    }
}

/// What `entry` at `from` is to be called when it goes to `name`: a name that is shown as another one stays as it is.
fn kept_name<'a>(entry: &'a Entry, from: &Names, name: &'a str) -> &'a str {
    if from.last().is_some_and(|shown| shown == name) { &entry.name } else { name }
}

fn node(name: String, entry: &Entry, document: Option<Document>) -> Node {
    let tag = |file: [u8; 16]| file.iter().map(|byte| format!("{byte:02x}")).collect();
    Node { name, file: document.map(|document| File { size: document.size, tag: tag(document.file) }), changed_ms: entry.at_ms }
}

/// A file of the server, fetched a part at a time while it is read.
struct Remote {
    line: Line,
    file: [u8; 16],
    size: u64,
    at: u64,
    part: Vec<u8>,
    part_at: u64,
}

impl Read for Remote {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.size || into.is_empty() {
            return Ok(0);
        }
        if !(self.part_at..self.part_at + self.part.len() as u64).contains(&self.at) {
            let (file, at) = (self.file, self.at);
            let most = u32::try_from((self.size - at).min(MAX_CHUNK as u64)).unwrap_or(u32::MAX);
            let part = self.line.ask(move |session| session.download_part(file, at, most));
            let part = part.ok().and_then(Result::ok).filter(|part| !part.is_empty());
            (self.part, self.part_at) = (part.ok_or(io::ErrorKind::UnexpectedEof)?, at);
        }
        let from = usize::try_from(self.at - self.part_at).unwrap_or(usize::MAX);
        let read = self.part.get(from..).unwrap_or_default().read(into)?;
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Remote {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.size.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::shown_names;

    #[test]
    fn every_name_can_be_shown_and_is_another_one() {
        let names = ["Plan.txt", "plan.TXT", "plan (2).txt", "a/b", ".env", ".ENV", "..", "Gate?", "Gate*", "Gate.", "x\u{202e}y"];
        let shown = |windows| shown_names(names.into_iter(), windows);
        assert_eq!(shown(false), ["Plan.txt", "plan (2).TXT", "plan (2) (2).txt", "a_b", ".env", ".ENV (2)", "_", "Gate?", "Gate*", "Gate.", "xy"]);
        assert_eq!(shown(true)[6..], ["_", "Gate_", "Gate_ (2)", "Gate", "xy"]);
    }
}
