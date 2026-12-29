//! Who has read how far in a room (task T485, REQUIREMENTS 2.3 "Read receipts").
//!
//! Owns: who turned receipts off (`Server::receipts_off`, journaled as `Op::Receipts`) and the rule for who is told of whom.
//! `unread` keeps how far each person has read. Used by `connection` through `DurableServer::receipts`.

use crewcraft_proto::receipts::{MAX_PEOPLE, Receipts};

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::room::RoomError;
use crate::room_service::ServiceError;
use crate::server::{Server, ServerError};

impl DurableServer {
    /// How far the others in room `slug` have read, for `user`: only those who have receipts on, only while `user` has them
    /// on too, and only in a room of at most `MAX_PEOPLE` that takes messages. An empty `slug` asks for the choice alone.
    /// `set` changes it first; a change is recorded and takes one token from their bucket (`RateLimited`).
    pub fn receipts(&mut self, slug: &str, user: &str, set: Option<bool>, now_ms: u64) -> Result<Receipts, DurableError> {
        self.check_alive()?;
        if !slug.is_empty() && self.server.room(slug).map_err(DurableError::Server)?.role(user).is_none() {
            return Err(DurableError::Server(ServerError::Service(ServiceError::Room(RoomError::NotMember))));
        }
        if let Some(on) = set.filter(|on| *on == self.server.receipts_off.contains(user)) {
            if !self.server.take_token(user, now_ms) {
                return Err(DurableError::Server(ServerError::RateLimited));
            }
            self.record(&Op::Receipts { user: user.to_owned(), on })?;
            self.server.set_receipts(user, on);
        }
        let off = &self.server.receipts_off;
        let on = !off.contains(user);
        if !on || slug.is_empty() {
            return Ok(Receipts { on, people: Vec::new() });
        }
        let room = self.server.room(slug).map_err(DurableError::Server)?;
        let members = room.members();
        if members.len() > MAX_PEOPLE || room.is_read_only() {
            return Ok(Receipts { on, people: Vec::new() });
        }
        let others = members.into_iter().map(|(person, _)| person).filter(|person| person != user && !off.contains(person));
        let mut people: Vec<_> = others.map(|person| (room.seen(&person), person)).map(|(cursor, person)| (person, cursor)).collect();
        people.sort();
        Ok(Receipts { on, people })
    }
}

impl Server {
    pub(crate) fn set_receipts(&mut self, user: &str, on: bool) {
        if on {
            self.receipts_off.remove(user);
        } else {
            self.receipts_off.insert(user.to_owned());
        }
    }
}
