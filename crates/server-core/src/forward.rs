//! Forwarding a message to another room (task T440, docs/REQUIREMENTS.md "forwarding a message").
//!
//! Owns: the copy the server makes of a message, and who first wrote it and when. Called by: `connection` (`forward`),
//! `current` (`origin_of`), `durable` (replay at start-up, and the refusal to edit a copy). Calls: `server`, the durable
//! server's current messages and files.
//!
//! The server makes the copy, from its own current message, so nobody can put words in someone's mouth: a client names
//! only the message and the room. For the same reason a copy cannot be edited. It can be deleted, and it stays when the
//! message it was made from is edited or deleted, as a copy in any other program would. Its files are new records of the
//! same stored bytes, the forwarder's own, counted against their storage. It tells nobody they were mentioned: the words
//! were not written to the people here.

use std::collections::HashMap;

use crewcraft_proto::forward::Origin;
use crewcraft_proto::request::MAX_AUTHOR;
use rand_core::{OsRng, RngCore};

use crate::durable::{DurableError, DurableServer, StoredFile, clip};
use crate::op::Op;
use crate::server::{Server, ServerError};

/// The origin of each forwarded message, by room and the copy's cursor.
pub(crate) type Forwards = HashMap<(String, u64), Origin>;

/// Why a message was not forwarded. Nothing is posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardError {
    /// The message is not a live one in a room the person can read, or nothing of it is here: an imported message that
    /// was only files its import could not capture.
    NoSuchMessage,
    /// Its files would take the person past their storage (task T332a).
    OverQuota,
    /// The room it goes to refused it (not a member, read-only, rate limit), or the journal failed.
    Durable(DurableError),
}

/// What a copy adds to, when it is made and when it is replayed.
pub(crate) struct Places<'a> {
    pub(crate) server: &'a mut Server,
    pub(crate) files: &'a mut HashMap<[u8; 16], StoredFile>,
    pub(crate) attached: &'a mut HashMap<[u8; 16], (String, u64)>,
    pub(crate) attachments: &'a mut HashMap<(String, u64), Vec<[u8; 16]>>,
    pub(crate) forwards: &'a mut Forwards,
}

/// Make the copy `op` records, and return its cursor. `Err(None)` when `op` names a file that is not there or one that
/// is there already, which only a damaged journal does.
pub(crate) fn place(places: Places<'_>, op: &Op) -> Result<u64, Option<ServerError>> {
    let Op::Forward { slug, author, origin, html, now_ms, files } = op else { return Err(None) };
    let mut copies = Vec::new();
    for (id, source) in files {
        let source = places.files.get(source).ok_or(None)?;
        if places.files.contains_key(id) || copies.iter().any(|(made, _)| made == id) {
            return Err(None);
        }
        copies.push((*id, StoredFile { room: slug.clone(), uploader: author.clone(), ..source.clone() }));
    }
    let cursor = places.server.forward(slug, author, html, *now_ms).map_err(Some)?;
    let at = (slug.clone(), cursor);
    if !copies.is_empty() {
        places.attachments.insert(at.clone(), copies.iter().map(|(id, _)| *id).collect());
    }
    for (id, file) in copies {
        places.files.insert(id, file);
        places.attached.insert(id, at.clone());
    }
    places.forwards.insert(at, origin.clone());
    Ok(cursor)
}

impl DurableServer {
    /// Copy the message at `cursor` in `from` to the room `to`, as `user`, with its files, and return the copy's cursor.
    /// `user` must be able to read the one (`NoSuchMessage` otherwise, whether or not it exists) and post in the other.
    pub fn forward(&mut self, from: &str, cursor: u64, to: &str, user: &str, now_ms: u64) -> Result<u64, ForwardError> {
        self.check_alive().map_err(ForwardError::Durable)?;
        if !self.server.room(from).is_ok_and(|room| room.role(user).is_some()) {
            return Err(ForwardError::NoSuchMessage);
        }
        let Some(message) = self.previews.get(from).and_then(|messages| messages.get(&cursor)) else { return Err(ForwardError::NoSuchMessage) };
        let origin =
            self.origin_of(from, cursor).unwrap_or_else(|| Origin { author: clip(&message.author, MAX_AUTHOR), sent_ms: self.sent_ms(from, cursor) });
        let html = message.html.clone();
        // A file an import could not capture has no bytes to pass on.
        let sources: Vec<_> = self.attachments(from, cursor).into_iter().filter(|file| self.file(&file.file).is_some()).collect();
        if html.is_empty() && sources.is_empty() {
            return Err(ForwardError::NoSuchMessage);
        }
        let size = sources.iter().fold(0u64, |sum, file| sum.saturating_add(file.size));
        if size > 0 && self.storage_used(user).saturating_add(size) > self.quota() {
            return Err(ForwardError::OverQuota);
        }
        let files = sources
            .into_iter()
            .map(|file| {
                let mut id = [0u8; 16];
                OsRng.fill_bytes(&mut id);
                (id, file.file)
            })
            .collect();
        let op = Op::Forward { slug: to.to_owned(), author: user.to_owned(), origin, html, now_ms, files };
        self.copy_message(&op).map_err(ForwardError::Durable)
    }

    /// Who wrote the forwarded message at `cursor` in `slug`, and when. `None` for any other message, and once deleted.
    pub fn origin_of(&self, slug: &str, cursor: u64) -> Option<Origin> {
        self.previews.get(slug)?.get(&cursor)?;
        self.forwards.get(&(slug.to_owned(), cursor)).cloned()
    }

    /// When the live message at `cursor` in `slug` was sent; an imported one, in the system it came from.
    pub(crate) fn sent_ms(&self, slug: &str, cursor: u64) -> Option<u64> {
        self.imported_sent_ms(slug, cursor).or_else(|| self.server.room(slug).ok()?.sent_ms(cursor))
    }
}
