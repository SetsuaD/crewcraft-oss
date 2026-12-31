//! Taking the words of messages that are gone out of the rooms' journal (task T578). The journal is only ever added to, so what
//! a deleted or removed message said would stay on the disk for good.
//!
//! Owns: which records have such words, what stands there instead, the new journal, and the proof that it says the same. Called
//! by the server program's `erase`, on a copy, in a process of its own; a running server then goes on in the new file with
//! `DurableServer::go_on_in`. Calls `durable` to read a journal, `op` for its records, and `keeping` for what is held.
//!
//! Every record stays, at its place, so everything keeps its number. In the records of a message that is gone, its text, its
//! earlier versions, its poll, what a report quoted of it, the names of its files, and what waited to be sent as it or was
//! suggested, are replaced. Who wrote it, when, in which room, whom it mentioned (`@name`, which people's activity is
//! counted by) and which bytes a file had stay. Nothing is replaced that a case holds. Meetings, libraries, room names,
//! topics and what people say of themselves are not messages, and are left as they are.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::Path;

use crewcraft_proto::polls::NewPoll;
use sha2::{Digest, Sha256};

use crate::durable::{DurableError, DurableServer};
use crate::import::Imports;
use crate::journal::{Journal, JournalError, frame};
use crate::op::{Op, decode_op, encode_op};
use crate::server::Server;

/// What stands where words were.
pub const ERASED: &str = "removed";

/// A message, by room and number.
type Place = (String, u64);

/// A journal file: how long it is, and its SHA-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bytes {
    pub length: u64,
    pub sha256: [u8; 32],
}

/// What `rewrite` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rewritten {
    /// The journal it read, and how many records that has.
    pub was: Bytes,
    pub records: usize,
    /// The one it wrote.
    pub is: Bytes,
    /// How many messages' words are gone, with those that waited and were never sent. One that was only files is not counted.
    pub messages: usize,
}

/// Why there is no new journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EraseError {
    Read(DurableError),
    Write(ErrorKind),
    /// The new journal does not open, or says something else of what is still there.
    Differs,
}

impl From<std::io::Error> for EraseError {
    fn from(error: std::io::Error) -> Self {
        Self::Write(error.kind())
    }
}

/// Why a running server did not go on in the new journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoOnError {
    /// The new journal was made from another one.
    Other,
    /// Something is held since it was made.
    Held,
    Durable(DurableError),
}

/// Write the journal at `from`, a copy that nothing else uses, without the words of messages that are gone to the new file
/// `to`. `None`, and no file, when it has none of them.
pub fn rewrite(from: &Path, to: &Path) -> Result<Option<Rewritten>, EraseError> {
    let (journal, records) = Journal::open(from).map_err(|error| EraseError::Read(DurableError::Journal(error)))?;
    let mut found = Found::default();
    let watch = &mut |op: &Op, server: &Server, imports: &Imports| found.look(op, server, imports);
    let before = DurableServer::replayed(journal, &records, watch).map_err(EraseError::Read)?;
    let gone = Gone::new(&before, &found);
    let (mut was, mut is) = (Sum::default(), Sum::default());
    let mut messages: HashSet<What> = HashSet::new();
    let mut new: Vec<Vec<u8>> = Vec::with_capacity(records.len());
    let count = records.len();
    for (index, record) in records.into_iter().enumerate() {
        was.add(&frame(&record));
        let mut op = decode_op(&record).map_err(|_| EraseError::Read(DurableError::Corrupt { index }))?;
        let place = found.places.get(index).cloned().flatten();
        let what = gone.erase(&mut op, place.as_ref());
        let written = if what.is_empty() { record } else { encode_op(&op).map_err(|_| EraseError::Differs)? };
        is.add(&frame(&written));
        messages.extend(what);
        new.push(written);
    }
    if messages.is_empty() {
        return Ok(None);
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = std::io::BufWriter::new(options.open(to)?);
    for record in &new {
        file.write_all(&frame(record))?;
    }
    file.into_inner().map_err(std::io::IntoInnerError::into_error)?.sync_all()?;
    drop(new);
    // What was written is read again, as a server would at its next start.
    let after = DurableServer::open(to).map_err(|_| EraseError::Differs)?;
    if !before.says_the_same(&after) {
        return Err(EraseError::Differs);
    }
    let messages = messages.into_iter().filter(|what| !matches!(what, What::File(_))).count();
    Ok(Some(Rewritten { was: was.bytes(), records: count, is: is.bytes(), messages }))
}

#[derive(Default)]
struct Sum {
    length: u64,
    hasher: Sha256,
}

impl Sum {
    fn add(&mut self, bytes: &[u8]) {
        self.length += bytes.len() as u64;
        self.hasher.update(bytes);
    }

    fn sha256(&self) -> [u8; 32] {
        self.hasher.clone().finalize().into()
    }

    fn bytes(&self) -> Bytes {
        Bytes { length: self.length, sha256: self.sha256() }
    }
}

/// Which message each record is of, found while the journal is read.
#[derive(Default)]
struct Found {
    places: Vec<Option<Place>>,
    authors: HashMap<Place, String>,
    /// The messages sent from what waited under a number.
    sent: HashMap<u64, Vec<Place>>,
}

/// The post in a record that also says something of it.
fn post_of(op: &Op) -> &Op {
    match op {
        Op::SentLater { post, .. } | Op::Poll { post, .. } | Op::Marked { post, .. } => post_of(post),
        op => op,
    }
}

impl Found {
    /// `op` is the next record, and nothing of it is in the server yet.
    fn look(&mut self, op: &Op, server: &Server, imports: &Imports) {
        let post = post_of(op);
        let place = match post {
            Op::Post { slug, author, .. }
            | Op::PostFiles { slug, author, .. }
            | Op::Reply { slug, author, .. }
            | Op::Quote { slug, author, .. }
            | Op::ServicePost { slug, author, .. }
            | Op::ServiceReply { slug, author, .. }
            | Op::ServicePostFiles { slug, author, .. }
            | Op::Forward { slug, author, .. }
            | Op::ImportMessage { slug, author, .. } => {
                let place = (slug.clone(), server.room(slug).map_or(0, |room| room.head() + 1));
                self.authors.insert(place.clone(), author.clone());
                Some(place)
            }
            Op::Edit { slug, target, .. } => Some((slug.clone(), *target)),
            Op::Report(report) => Some((report.slug.clone(), report.target)),
            Op::ImportEdit { key, .. } | Op::ImportFiles { key, .. } => imports.place(key),
            _ => None,
        };
        if let (Op::SentLater { number, .. }, Some(place)) = (op, &place) {
            self.sent.entry(*number).or_default().push(place.clone());
        }
        self.places.push(place);
    }
}

/// What has no words any more.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum What {
    Message(Place),
    /// It waited under this number, or was suggested, and nothing of it was sent.
    Waited(u64),
    File([u8; 16]),
}

/// Which words go.
struct Gone<'a> {
    rooms: &'a DurableServer,
    found: &'a Found,
    /// The bytes of the files there are. A copy of a file has its name from the first one.
    there: HashSet<[u8; 32]>,
}

impl<'a> Gone<'a> {
    fn new(rooms: &'a DurableServer, found: &'a Found) -> Self {
        Self { rooms, found, there: rooms.files.values().map(|file| file.sha256).collect() }
    }

    fn message(&self, place: &Place) -> bool {
        let there = self.rooms.previews.get(&place.0).is_some_and(|room| room.contains_key(&place.1));
        !there && !self.held(&place.0, self.found.authors.get(place).map(String::as_str))
    }

    fn held(&self, room: &str, author: Option<&str>) -> bool {
        self.rooms.is_held(room) || author.is_some_and(|author| self.rooms.keeping().holds_author(author))
    }

    /// What waited, or was suggested, as `number`, by or to `people` for `room`: it waits no more, and no message made of it is there.
    fn waited(&self, number: u64, room: &str, people: &[&str]) -> Option<What> {
        let sent = self.found.sent.get(&number).map_or(&[][..], Vec::as_slice);
        let goes = !self.rooms.server.later.is_open(number)
            && !people.iter().any(|person| self.held(room, Some(person)))
            && sent.iter().all(|place| self.message(place));
        goes.then(|| sent.first().map_or(What::Waited(number), |place| What::Message(place.clone())))
    }

    fn file(&self, id: &[u8; 16], sha256: Option<&[u8; 32]>) -> bool {
        !self.rooms.files.contains_key(id) && !sha256.is_some_and(|sha256| self.there.contains(sha256))
    }

    /// Replace the words in `op`, a record of the message at `place`, and return what lost some.
    fn erase(&self, op: &mut Op, place: Option<&Place>) -> Vec<What> {
        let mut what = Vec::new();
        let message = place.filter(|place| self.message(place));
        match op {
            Op::Post { text, .. }
            | Op::PostFiles { text, .. }
            | Op::Reply { text, .. }
            | Op::Quote { text, .. }
            | Op::ServicePost { text, .. }
            | Op::ServiceReply { text, .. }
            | Op::ServicePostFiles { text, .. }
            | Op::Edit { text, .. }
            | Op::ImportMessage { text, .. }
            | Op::ImportEdit { text, .. } => {
                if let Some(place) = message
                    && replace(text)
                {
                    what.push(What::Message(place.clone()));
                }
            }
            Op::Forward { html, .. } => {
                let erased = format!("<p>{ERASED}</p>");
                if let Some(place) = message
                    && *html != erased
                {
                    *html = erased;
                    what.push(What::Message(place.clone()));
                }
            }
            Op::SentLater { post, .. } | Op::Marked { post, .. } => what = self.erase(post, place),
            Op::Poll { poll, post } => {
                what = self.erase(post, place);
                if let Some(place) = message {
                    let numbers = (1..=poll.choices.len()).map(|nth| nth.to_string()).collect();
                    let erased = NewPoll { question: ERASED.to_owned(), choices: numbers, ..*poll };
                    if *poll != erased {
                        *poll = erased;
                        what.push(What::Message(place.clone()));
                    }
                }
            }
            Op::Report(report) => {
                if let Some(place) = message
                    && !self.rooms.server.reports.reported_in(&place.0).contains(&place.1)
                    && replace(&mut report.text) | replace(&mut report.reason)
                {
                    what.push(What::Message(place.clone()));
                }
            }
            Op::Later { number, kept } => {
                if let Some(of) = self.waited(*number, &kept.draft.room, &[&kept.author])
                    && replace(&mut kept.draft.text)
                {
                    what.push(of);
                }
            }
            Op::Suggest { number, by, suggest, .. } => {
                if let Some(of) = self.waited(*number, &suggest.room, &[by, &suggest.person])
                    && replace(&mut suggest.text) | replace(&mut suggest.note)
                {
                    what.push(of);
                }
            }
            Op::FileStored { slug, uploader, file, sha256, name, .. } => {
                let goes = self.file(file, Some(sha256)) && !self.held(slug, Some(uploader));
                what.extend((goes && replace_name(name)).then_some(What::File(*file)));
            }
            Op::ImportFiles { files, .. } if message.is_some() => {
                for (name, _, id) in files {
                    if id.is_none_or(|id| self.file(&id, None)) && replace_name(name) {
                        what.push(What::File(id.unwrap_or_default()));
                    }
                }
            }
            _ => {}
        }
        what
    }
}

/// Leave nothing of `text` but whom it mentions. Whether that changed it. No words stay none.
fn replace(text: &mut String) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let names: Vec<&str> = crewcraft_proto::mention::mentions(text).into_iter().map(|(at, _)| &text[at]).collect();
    let erased = if names.is_empty() { ERASED.to_owned() } else { names.join(" ") };
    let changed = *text != erased;
    *text = erased;
    changed
}

/// A file's name is part of what a message without words says, so one that mentions somebody stays.
fn replace_name(name: &mut String) -> bool {
    crewcraft_proto::mention::mentions(name).is_empty() && replace(name)
}

impl DurableServer {
    /// Remove the files of deleted messages, with their bytes, unless a case holds them, and return how many.
    pub fn drop_deleted_files(&mut self) -> Result<usize, DurableError> {
        self.check_alive()?;
        let gone: Vec<[u8; 16]> = self
            .detached
            .iter()
            .filter(|id| {
                let file = self.files.get(*id);
                file.is_some_and(|file| !self.is_held(&file.room) && !self.keeping().holds_author(&file.uploader))
            })
            .copied()
            .chain(self.deleted_imported_files())
            .collect();
        for file in &gone {
            self.drop_file(*file)?;
        }
        Ok(gone.len())
    }

    /// The files of imported messages that their source has since deleted. Whose they were is not known any more, so all of them stay while
    /// a person is held.
    fn deleted_imported_files(&self) -> Vec<[u8; 16]> {
        if self.keeping().holds_people() {
            return Vec::new();
        }
        let files = self.imports.files_of_deleted().filter(|(room, id)| self.files.contains_key(id) && !self.is_held(room));
        files.map(|(_, id)| id).collect()
    }

    /// Whether `other` has the same rooms, messages, files, activity, reports and waiting messages, with the same numbers.
    fn says_the_same(&self, other: &Self) -> bool {
        self.server.says_the_same(&other.server)
            && self.previews == other.previews
            && self.activity == other.activity
            && self.files == other.files
            && self.attached == other.attached
            && self.attachments == other.attachments
            && self.parents == other.parents
            && self.quotes == other.quotes
            && self.forwards == other.forwards
            && self.keeping == other.keeping
            && self.live_polls() == other.live_polls()
            && self.imports.says_the_same(&other.imports)
    }

    /// Go on in the journal at `new`, which `rewrite` made from the first `records` records, `from` bytes, of this one, the file at
    /// `at`: add what was written since, and put it in that one's place. Nothing changed on an error, but for one of the
    /// journal, after which the server is poisoned as for any other change.
    pub fn go_on_in(&mut self, new: &Path, at: &Path, from: u64, records: usize) -> Result<(), GoOnError> {
        self.check_alive().map_err(GoOnError::Durable)?;
        let failed = |error| GoOnError::Durable(DurableError::Journal(error));
        let since = self.journal.since(from, records).map_err(failed)?.ok_or(GoOnError::Other)?;
        if since.iter().any(|record| matches!(decode_op(record), Ok(Op::Hold { what: Some(_), .. }))) {
            return Err(GoOnError::Held);
        }
        self.journal.move_to(new, at, &since).map_err(|error: JournalError| {
            self.poisoned = true;
            failed(error)
        })
    }
}
