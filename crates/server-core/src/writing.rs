//! Who is writing a message in a room right now (task T483, REQUIREMENTS 2.3 "Typing").
//!
//! Owns: `Writers`, a field of `Server`, kept in memory only and never journaled. Used by `connection` through
//! `DurableServer::writing`. `status` says who chose to appear offline.

use std::collections::BTreeMap;

use crewcraft_proto::presence::Choice;
use crewcraft_proto::writing::MAX_WRITERS;

use crate::cursor_log::Since;
use crate::durable::DurableServer;
use crate::room::RoomError;
use crate::room_service::{EventKind, ServiceError};
use crate::server::ServerError;

/// A person writes for this long after a device of theirs last said so.
pub const WRITING_MS: u64 = 6_000;

/// By room and person: when they last said they write there, and the room's newest event then.
#[derive(Debug, Clone, Default)]
pub(crate) struct Writers(BTreeMap<(String, String), (u64, u64)>);

impl DurableServer {
    /// `user` writes in room `slug` now, or, without `writing`, only asks. Returns who else does, by name. A message they
    /// sent since ends it. Somebody who chose to appear offline is not told of, and a read-only room has no writers.
    pub fn writing(&mut self, slug: &str, user: &str, writing: bool, now_ms: u64) -> Result<Vec<String>, ServerError> {
        let server = &mut self.server;
        let room = server.room(slug)?;
        if room.role(user).is_none() {
            return Err(ServerError::Service(ServiceError::Room(RoomError::NotMember)));
        }
        let (head, read_only) = (room.head(), room.is_read_only());
        let hidden = server.statuses.chosen(user, now_ms).choice == Choice::Offline;
        let writers = &mut server.writers.0;
        writers.retain(|_, (said, _)| now_ms.saturating_sub(*said) < WRITING_MS);
        if writing && !read_only && !hidden {
            writers.insert((slug.to_owned(), user.to_owned()), (now_ms, head));
        }
        let room = server.room(slug)?;
        let sent_since = |person: &str, head: u64| match room.sync(user, head) {
            Ok(Since::Events(events)) => events.iter().any(|(_, event)| event.actor == person && matches!(event.kind, EventKind::Posted)),
            _ => true,
        };
        let here = server.writers.0.iter().filter(|((of, person), _)| of == slug && person != user && room.role(person).is_some());
        let others = here.filter(|((_, person), (_, head))| !sent_since(person, *head)).map(|((_, person), _)| person.clone());
        Ok(others.take(MAX_WRITERS).collect())
    }
}
