//! What a service account may read, and its reply to a message there (docs/REQUIREMENTS.md 2.11 "read a room", task
//! T622a). Another program follows what people write in a room, as it is written, edited and deleted, and answers a
//! message once.
//!
//! Owns: `ServiceReads`: which rooms each service may read, since when, and the messages of those rooms from then on
//! (rebuilt from the journal on every start); the replay of its own record (`replay`, called by `DurableServer::open`);
//! `DurableServer::{let_service_read, service_rooms, service_rooms_page, service_read, service_reply}`. Calls `service_post` (the key).
//! Called by `connection`, for a service account's connection only, and by the operator's commands.
//!
//! Being in a room lets a service post there and nothing else. Reading is allowed apart, by an owner of the room, and
//! the room gets a line that says so. It begins with that line: a service never sees what was written before the people
//! there could know. It ends when an owner ends it or the service leaves the room, and a service that is put back in
//! has to be allowed again.
//!
//! A service asks for what changed after a position, not after a time: every message, edit and deletion has its own
//! position in the room, so nothing is missed or sent twice because of a clock. The text is kept as it was written,
//! which the room's own events are not: they hold it as HTML. It is kept only for rooms a service may read, and only
//! while one may.

use std::collections::{BTreeMap, HashMap};

use crewcraft_proto::service_post::valid_key;
use crewcraft_proto::service_read::{MAX_ROW_BYTES, MAX_ROWS, ReadPage, Row};
use crewcraft_proto::service_rooms::{MAX_ROOMS, OwnRoom, RoomsPage};

use crate::durable::{AttachError, DurableError, DurableServer, Making};
use crate::op::Op;
use crate::room::{Role, RoomError};
use crate::room_service::{RoomService, ServiceError};
use crate::server::{Server, ServerError};
use crate::service;
use crate::service_post::{Posted, ServicePostError, reply_print};

/// Which rooms are read, since when, and what was written there.
#[derive(Debug, Clone, Default)]
pub struct ServiceReads {
    /// Where each service's reading of a room began, by room and then by the service's address: the position of the
    /// line that said so.
    allowed: HashMap<String, BTreeMap<String, u64>>,
    /// The messages of each room in `allowed`, from the first of its lines on.
    rooms: HashMap<String, History>,
}

#[derive(Debug, Clone, Default)]
struct History {
    rows: BTreeMap<u64, Row>,
    /// The message each change was made to, by the change's position: one for each row, its last.
    changes: BTreeMap<u64, u64>,
}

impl History {
    /// Make `row`'s change the last one of its message.
    fn put(&mut self, row: Row) {
        if let Some(before) = self.rows.get(&row.message) {
            self.changes.remove(&before.changed);
        }
        self.changes.insert(row.changed, row.message);
        self.rows.insert(row.message, row);
    }

    fn forget(&mut self, message: u64) {
        if let Some(before) = self.rows.remove(&message) {
            self.changes.remove(&before.changed);
        }
    }
}

/// Whether reading that began at `from` still holds: the service is in the room and has been since before.
fn holds(room: &RoomService, address: &str, from: u64) -> bool {
    room.role(address).is_some() && room.joined_at(address).is_some_and(|joined| joined < from)
}

impl ServiceReads {
    /// The message at `target` of `slug` is taken out of the server (task T577). A service reads that it is deleted when the
    /// room got an event for it, at `changed`; an older one is not there any more for a service that asks.
    pub(crate) fn take_out(&mut self, slug: &str, target: u64, changed: Option<u64>) {
        let Some(history) = self.rooms.get_mut(slug) else { return };
        match (history.rows.get(&target), changed) {
            (Some(row), Some(changed)) => {
                let row = Row { changed, deleted: true, files: false, text: String::new(), ..row.clone() };
                history.put(row);
            }
            _ => history.forget(target),
        }
    }

    /// Where `address`'s reading of `slug` began, while it may read there.
    fn from(&self, server: &Server, slug: &str, address: &str) -> Option<u64> {
        let from = *self.allowed.get(slug)?.get(address)?;
        holds(server.room(slug).ok()?, address, from).then_some(from)
    }

    /// Forget what no longer holds in `slug`, and its messages once nobody reads them.
    fn prune(&mut self, server: &Server, slug: &str) {
        let Some(readers) = self.allowed.get_mut(slug) else { return };
        match server.room(slug) {
            Ok(room) => readers.retain(|address, from| holds(room, address, *from)),
            Err(_) => readers.clear(),
        }
        if readers.is_empty() {
            self.allowed.remove(slug);
            self.rooms.remove(slug);
        }
    }

    /// At start-up, before `op` is applied: see `note`.
    pub(crate) fn replaying(&mut self, server: &Server, op: &Op) {
        self.note(server, op, 1);
    }

    /// While serving, once `op` is made: see `note`.
    pub(crate) fn made(&mut self, server: &Server, op: &Op) {
        self.note(server, op, 0);
    }

    /// Keep what `op` does to a message, if a service may read its room. Such a change appends one event to the room,
    /// so its position is the room's head and `ahead`: 0 when it is made already, 1 when it is about to be.
    fn note(&mut self, server: &Server, op: &Op, ahead: u64) {
        if self.allowed.is_empty() {
            return;
        }
        let (Op::Post { slug, .. }
        | Op::PostFiles { slug, .. }
        | Op::Reply { slug, .. }
        | Op::Quote { slug, .. }
        | Op::Forward { slug, .. }
        | Op::Edit { slug, .. }
        | Op::Delete { slug, .. }
        | Op::DeleteReported { slug, .. }) = op
        else {
            return;
        };
        self.prune(server, slug);
        let (Some(history), Ok(room)) = (self.rooms.get_mut(slug), server.room(slug)) else { return };
        let at = room.head() + ahead;
        let posted = |author: &str, text: &str, now_ms: u64| Row {
            message: at,
            changed: at,
            revision: 0,
            posted_ms: now_ms,
            edited_ms: None,
            deleted: false,
            files: false,
            author: author.to_owned(),
            parent: None,
            quoted: None,
            text: text.trim().to_owned(),
        };
        let row = match op {
            Op::Post { author, text, now_ms, .. } => posted(author, text, *now_ms),
            Op::PostFiles { author, text, now_ms, files, .. } => Row { files: !files.is_empty(), ..posted(author, text, *now_ms) },
            Op::Reply { author, parent, text, now_ms, .. } => Row { parent: Some(*parent), ..posted(author, text, *now_ms) },
            Op::Forward { author, html, now_ms, files, .. } => {
                Row { files: !files.is_empty(), ..posted(author, &crate::html_text::html_text(html), *now_ms) }
            }
            Op::Quote { author, quoted, text, now_ms, files, .. } => {
                Row { quoted: Some(*quoted), files: !files.is_empty(), ..posted(author, text, *now_ms) }
            }
            Op::Edit { target, text, now_ms, .. } => {
                let Some(row) = history.rows.get(target) else { return };
                let revision = row.revision.saturating_add(1);
                Row { changed: at, revision, edited_ms: Some((*now_ms).max(1)), text: text.trim().to_owned(), ..row.clone() }
            }
            Op::Delete { target, .. } | Op::DeleteReported { target, .. } => {
                let Some(row) = history.rows.get(target) else { return };
                Row { changed: at, deleted: true, files: false, text: String::new(), ..row.clone() }
            }
            _ => return,
        };
        history.put(row);
    }
}

/// The words of the line a room gets. The service is named as people know it, not by its address.
fn line(owner: &str, address: &str, on: bool) -> String {
    let name = service::name_of(address).unwrap_or(address);
    if on {
        format!("{owner} let the service {name} read what is written here from now on.")
    } else {
        format!("{owner} ended the service {name}'s reading of this room.")
    }
}

/// Apply a `ServiceReads` record at start-up, as the change that wrote it did: `None` once applied, any other record
/// handed back untouched. `Err` means the journal does not match (corrupt).
pub(crate) fn replay(server: &mut Server, reads: &mut ServiceReads, op: Op) -> Result<Option<Op>, ()> {
    match op {
        Op::ServiceReads { slug, owner, service, on, .. } => apply(server, reads, &slug, &owner, &service, on).map(|()| None).map_err(|_| ()),
        other => Ok(Some(other)),
    }
}

/// Make the change one `ServiceReads` record describes, on a live request and on replay alike.
fn apply(server: &mut Server, reads: &mut ServiceReads, slug: &str, owner: &str, address: &str, on: bool) -> Result<(), ServerError> {
    let at = server.room_line(slug, owner, &line(owner, address, on))?;
    if on {
        reads.allowed.entry(slug.to_owned()).or_default().insert(address.to_owned(), at);
        reads.rooms.entry(slug.to_owned()).or_default();
    } else if let Some(readers) = reads.allowed.get_mut(slug) {
        readers.remove(address);
    }
    reads.prune(server, slug);
    Ok(())
}

/// Let the service at `address` read the direct message `slug`, just made, as its person `owner` (task T552). It has no
/// record of its own: the direct message's says it, so there never is one the service cannot read.
pub(crate) fn begin(server: &mut Server, reads: &mut ServiceReads, slug: &str, owner: &str, address: &str) -> Result<(), ServerError> {
    apply(server, reads, slug, owner, address, true)
}

/// Why a service was not let in to read, or its reading not ended. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetReadError {
    NoSuchRoom,
    /// The one who asks is not an owner of the room.
    NotOwner,
    /// The service is not in the room.
    NotInRoom,
    /// The journal failed (the server is then poisoned), or the room refused what the checks let through.
    Durable(DurableError),
}

/// Why a service was not shown a room's messages, or its reply not made. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// No such room, or the service is not in it.
    NoSuchRoom,
    /// The service is in the room and may not read it.
    NotAllowed,
    /// The position is past the room's last change: the reader kept it from another server, or this one was restored
    /// from an older copy.
    PastEnd,
    /// The message to reply to is not a live one the service may read.
    NoSuchMessage,
    /// As `service_post`.
    Post(ServicePostError),
}

/// One room a service is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRoom {
    pub slug: String,
    pub reads: bool,
    /// It may post there, and not only suggest messages (task T555).
    pub posts: bool,
}

impl DurableServer {
    /// Let the service at `address` read the room `slug` from now on (`on`), or end that, as `owner`. Returns whether
    /// anything changed: it did not when it was so already. The room gets one line that says it. Checks, in order: the
    /// room; `owner` is one of its owners; and, to let it read, the service is in the room.
    pub fn let_service_read(&mut self, slug: &str, owner: &str, address: &str, on: bool, now_ms: u64) -> Result<bool, LetReadError> {
        self.check_alive().map_err(LetReadError::Durable)?;
        let room = self.server.room(slug).map_err(|_| LetReadError::NoSuchRoom)?;
        if room.role(owner) != Some(Role::Owner) {
            return Err(LetReadError::NotOwner);
        }
        if on && (service::name_of(address).is_none() || room.role(address).is_none()) {
            return Err(LetReadError::NotInRoom);
        }
        if self.service_reads.from(&self.server, slug, address).is_some() == on {
            return Ok(false);
        }
        apply(&mut self.server, &mut self.service_reads, slug, owner, address, on)
            .map_err(|error| LetReadError::Durable(DurableError::Server(error)))?;
        let (slug, owner, service) = (slug.to_owned(), owner.to_owned(), address.to_owned());
        self.record(&Op::ServiceReads { slug, owner, service, on, now_ms }).map_err(LetReadError::Durable)?;
        Ok(true)
    }

    /// The rooms the service at `address` is in, by short name, and in which of them it may read and post.
    pub fn service_rooms(&self, address: &str) -> Vec<ServiceRoom> {
        let rooms = self.server.rooms_of(address).into_iter();
        rooms
            .map(|room| ServiceRoom {
                reads: self.service_reads.from(&self.server, &room.slug, address).is_some(),
                posts: self.server.room(&room.slug).is_ok_and(|room| room.is_poster(address)),
                slug: room.slug,
            })
            .collect()
    }

    /// The rooms the service at `address` is in whose short name comes after `after`, as many as fit a page (task T551).
    /// Only a room it may read says where its last change is.
    pub fn service_rooms_page(&self, address: &str, after: &str) -> Result<RoomsPage, ReadError> {
        self.check_alive().map_err(|error| ReadError::Post(ServicePostError::Durable(error)))?;
        let mut rest = self.server.rooms_of(address).into_iter().filter(|room| room.slug.as_str() > after);
        let rooms = rest.by_ref().take(MAX_ROOMS).map(|room| {
            let reads = self.service_reads.from(&self.server, &room.slug, address).is_some();
            let head = self.server.room(&room.slug).ok().filter(|_| reads).map(RoomService::head);
            OwnRoom { direct: crate::direct::is_direct(&self.server, &room.slug), room: room.slug, name: room.name, head }
        });
        Ok(RoomsPage { rooms: rooms.collect(), more: rest.next().is_some() })
    }

    /// Where the service at `address` began to read `slug`.
    fn reads_from(&self, slug: &str, address: &str) -> Result<u64, ReadError> {
        self.check_alive().map_err(|error| ReadError::Post(ServicePostError::Durable(error)))?;
        if !self.server.room(slug).is_ok_and(|room| room.role(address).is_some()) {
            return Err(ReadError::NoSuchRoom);
        }
        self.service_reads.from(&self.server, slug, address).ok_or(ReadError::NotAllowed)
    }

    /// Whether the service at `address` may read the message at `cursor` of `slug` (task T553).
    pub(crate) fn service_may_read(&self, slug: &str, address: &str, cursor: u64) -> bool {
        self.reads_from(slug, address).is_ok_and(|from| cursor > from)
    }

    /// The messages of `slug` that were posted, edited or deleted after the position `after`, for the service at
    /// `address`, each once and as it is now, in the order of their last change: as many as fit a page. With them the
    /// position to ask after next.
    pub fn service_read(&self, slug: &str, address: &str, after: u64) -> Result<(u64, ReadPage), ReadError> {
        let from = self.reads_from(slug, address)?;
        let head = self.server.room(slug).map_err(|_| ReadError::NoSuchRoom)?.head();
        if after > head {
            return Err(ReadError::PastEnd);
        }
        let mut page = ReadPage { from, more: false, rows: Vec::new() };
        let mut bytes = 0;
        let Some(history) = self.service_reads.rooms.get(slug) else { return Ok((head, page)) };
        // A message of before `from` is there only for a service that began earlier.
        let changed = history.changes.range(after.max(from).saturating_add(1)..).filter(|(_, message)| **message > from);
        for row in changed.filter_map(|(_, message)| history.rows.get(message)) {
            bytes += row.encoded_len();
            if page.rows.len() == MAX_ROWS || bytes > MAX_ROW_BYTES {
                page.more = true;
                break;
            }
            page.rows.push(row.clone());
        }
        let next = page.rows.last().filter(|_| page.more).map_or(head, |row| row.changed);
        Ok((next, page))
    }

    /// Post `text` in `slug` as the service at `address`, quoting the message at `quoted`, once for `key`.
    ///
    /// Checked in this order: the key's form; the room and whether the service may read it; the key, so that asking
    /// again finds the first reply also when the message it quotes is deleted by then (`Conflict` when the key was used
    /// for another message or text); then the message, which must be live and one the service may read. The rest is as
    /// any post, in one journal record with the key.
    pub fn service_reply(&mut self, slug: &str, address: &str, quoted: u64, key: &str, text: &str, now_ms: u64) -> Result<Posted, ReadError> {
        if !valid_key(key) {
            return Err(ReadError::Post(ServicePostError::BadKey));
        }
        let from = self.reads_from(slug, address)?;
        let print = reply_print(quoted, text);
        if let Some(answer) = self.service_posts.answer(slug, address, key, &print) {
            return answer.map_err(ReadError::Post);
        }
        if quoted <= from || !self.is_live_post(slug, address, quoted) {
            return Err(ReadError::NoSuchMessage);
        }
        let made = self.add_post(slug, address, text, &[], now_ms, Making { quoted: Some(quoted), key: Some(key) });
        let cursor = made.map_err(|error| match error {
            AttachError::Durable(error) => ReadError::Post(ServicePostError::Durable(error)),
            // It has no files to refuse.
            AttachError::BadAttachment => {
                ReadError::Post(ServicePostError::Durable(DurableError::Server(ServerError::Service(ServiceError::Room(RoomError::Forbidden)))))
            }
        })?;
        self.quotes.insert((slug.to_owned(), cursor), quoted);
        self.service_posts.keep_made(slug, address, key, print, cursor);
        Ok(Posted { cursor, found: false })
    }
}
