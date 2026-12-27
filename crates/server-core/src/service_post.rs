//! A service account's post, made exactly once (docs/REQUIREMENTS.md 2.11, task T620f). Another program posts with a
//! key of its own choosing; asking again with the same key and the same text finds the first message and makes no
//! second one, so the program may retry after a lost answer.
//!
//! Owns: `ServicePosts` (which key made which message, rebuilt from the journal on every start), the service post
//! record's replay (`unwrap`, called by `DurableServer::open`) and `DurableServer::service_post`. Calls
//! `server::Server` (membership, the post, the per-author rate limit) and `durable` (the record, search, previews).
//! Called by `connection`, for a service account's connection only, and by `service_notice`. A service's reply to a
//! message (`service_reads`) has a key by the same rules, kept here with the rest.
//!
//! One journal record holds the message and its key, so a crash cannot leave one without the other. It replays as
//! the plain `Post` it is, through everything a post goes through.
//!
//! A key belongs to one service in one room. It is kept for as long as the journal is, also after the message is
//! deleted: a retry never posts again what a moderator removed. A key used with another text is a conflict, not a
//! match: otherwise whoever held the service's certificate could use up keys ahead of time and swallow later
//! messages unnoticed. Only the text's SHA-256 is kept in memory, about 100 bytes a message.

use std::collections::HashMap;

use crewcraft_proto::service_post::valid_key;
use sha2::{Digest, Sha256};

use crate::durable::{DurableError, DurableServer, index_event_with_source};
use crate::op::Op;
use crate::room::RoomError;
use crate::room_service::ServiceError;
use crate::server::ServerError;

/// Which key made which message: by room, service and key.
#[derive(Debug, Clone, Default)]
pub struct ServicePosts {
    made: HashMap<(String, String, String), Made>,
}

/// The message a key made: its cursor, and what it was made with (`text_print`, `reply_print`).
#[derive(Debug, Clone, Copy)]
struct Made {
    cursor: u64,
    print: [u8; 32],
}

/// A key on its way into `ServicePosts`, waiting for its message's cursor.
pub(crate) struct Keyed {
    slug: String,
    author: String,
    key: String,
    print: [u8; 32],
}

impl ServicePosts {
    fn made_for(&self, slug: &str, author: &str, key: &str) -> Option<Made> {
        self.made.get(&(slug.to_owned(), author.to_owned(), key.to_owned())).copied()
    }

    /// What `author` asking again in room `slug` with `key`, for the message `print` stands for, is told: the first
    /// message, or `Conflict` when that was another. `None` for a key not used there yet.
    pub(crate) fn answer(&self, slug: &str, author: &str, key: &str, print: &[u8; 32]) -> Option<Result<Posted, ServicePostError>> {
        let made = self.made_for(slug, author, key)?;
        Some(if made.print == *print { Ok(Posted { cursor: made.cursor, found: true }) } else { Err(ServicePostError::Conflict) })
    }

    /// Remember that `keyed` made the message at `cursor`.
    pub(crate) fn keep(&mut self, keyed: Keyed, cursor: u64) {
        self.made.insert((keyed.slug, keyed.author, keyed.key), Made { cursor, print: keyed.print });
    }

    /// Remember that the reply `print` stands for, made for `key`, is the message at `cursor` (task T622a).
    pub(crate) fn keep_reply(&mut self, slug: &str, author: &str, key: &str, print: [u8; 32], cursor: u64) {
        self.keep(Keyed { slug: slug.to_owned(), author: author.to_owned(), key: key.to_owned(), print }, cursor);
    }
}

/// At start-up: the record of a service's post or reply as the plain post or quote reply it replays as, with the key to
/// keep once that has its cursor. Any other record comes back untouched.
pub(crate) fn unwrap(op: Op) -> (Op, Option<Keyed>) {
    match op {
        Op::ServicePost { slug, author, key, text, now_ms } => {
            let keyed = Keyed { slug: slug.clone(), author: author.clone(), key, print: text_print(&text) };
            (Op::Post { slug, author, text, now_ms }, Some(keyed))
        }
        Op::ServiceReply { slug, author, key, quoted, text, now_ms } => {
            let keyed = Keyed { slug: slug.clone(), author: author.clone(), key, print: reply_print(quoted, &text) };
            (Op::Quote { slug, author, quoted, text, now_ms, files: Vec::new() }, Some(keyed))
        }
        other => (other, None),
    }
}

/// What stands for a message with `text`.
pub(crate) fn text_print(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// What stands for a reply with `text` to the message at `quoted` (task T622a): never what stands for a plain message
/// with that text, nor for a reply to another message.
pub(crate) fn reply_print(quoted: u64, text: &str) -> [u8; 32] {
    Sha256::new().chain_update(quoted.to_be_bytes()).chain_update(text_print(text)).finalize().into()
}

/// Why a service's post was not made. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServicePostError {
    /// The key is not `crewcraft_proto::service_post::valid_key`.
    BadKey,
    /// The key was used for a message with another text.
    Conflict,
    /// The room refused the post (no such room, not a member, the rate limit, the text), or the journal failed (the
    /// server is then poisoned).
    Durable(DurableError),
}

/// A service's message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Posted {
    pub cursor: u64,
    /// An earlier request with this key and this text made it; this one changed nothing.
    pub found: bool,
}

impl DurableServer {
    /// Post `text` in room `slug` as the service account `author`, once for `key`.
    ///
    /// Checked in this order: the key's form (`BadKey`); the room and `author`'s membership (as `post`: someone who is
    /// not in the room learns nothing about it, its keys included); then the key. A key already used in this room by
    /// this service answers the first message with `found`, without posting and without taking from the rate limit,
    /// if the text is the same, and `Conflict` if it is not. Otherwise the message is posted as `post` posts it, and
    /// recorded with its key in one journal record.
    pub fn service_post(&mut self, slug: &str, author: &str, key: &str, text: &str, now_ms: u64) -> Result<Posted, ServicePostError> {
        let refused = |error| ServicePostError::Durable(DurableError::Server(error));
        self.check_alive().map_err(ServicePostError::Durable)?;
        if !valid_key(key) {
            return Err(ServicePostError::BadKey);
        }
        if self.server.room(slug).map_err(refused)?.role(author).is_none() {
            return Err(refused(ServerError::Service(ServiceError::Room(RoomError::NotMember))));
        }
        if let Some(answer) = self.service_posts.answer(slug, author, key, &text_print(text)) {
            return answer;
        }
        let cursor = self.server.post(slug, author, text, now_ms).map_err(refused)?;
        let (slug_s, author_s) = (slug.to_owned(), author.to_owned());
        let plain = Op::Post { slug: slug_s.clone(), author: author_s.clone(), text: text.to_owned(), now_ms };
        let written = Op::ServicePost { slug: slug_s.clone(), author: author_s.clone(), key: key.to_owned(), text: text.to_owned(), now_ms };
        self.record_as(&written, &plain).map_err(ServicePostError::Durable)?;
        index_event_with_source(&self.server, &mut self.search, &mut self.previews, slug, author, cursor, Some(text));
        self.service_posts.keep(Keyed { slug: slug_s, author: author_s, key: key.to_owned(), print: text_print(text) }, cursor);
        Ok(Posted { cursor, found: false })
    }
}
