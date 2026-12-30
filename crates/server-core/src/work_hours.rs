//! When people work (task T559, REQUIREMENTS 2.3).
//!
//! Owns: `DurableServer::give_work_hours` and `work_hours`. The hours are kept with what else a person shows of themself
//! (`status::Statuses`) and journaled as `Op::WorkHours`. Called by: `connection`. They hold nothing back and change no
//! status; a client says whether it is outside them now.

use crewcraft_proto::work_hours::{AllHours, Hours, MAX_LISTED_HOURS};

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::server::ServerError;

impl DurableServer {
    /// `user`'s own hours, and those of everybody they share a room with who gave some, by name.
    pub fn work_hours(&self, user: &str) -> AllHours {
        let server = self.server();
        let rooms: Vec<_> = server.rooms_of(user).into_iter().filter_map(|room| server.room(&room.slug).ok()).collect();
        let near = |person: &str| person != user && rooms.iter().any(|room| room.role(person).is_some());
        let mut people: Vec<_> =
            server.statuses.all_hours().filter(|(person, _)| near(person)).map(|(person, hours)| (person.to_owned(), hours)).collect();
        people.sort_by(|a, b| a.0.cmp(&b.0));
        people.truncate(MAX_LISTED_HOURS);
        AllHours { own: server.statuses.hours(user), people }
    }

    /// `user` works at `hours` from now on, or does not say when. `false`: nobody can have these hours. Recorded only when they
    /// are others than before, which takes one token from their bucket (`RateLimited`).
    pub fn give_work_hours(&mut self, user: &str, hours: Option<Hours>, now_ms: u64) -> Result<bool, DurableError> {
        self.check_alive()?;
        if hours.is_some_and(|hours| !hours.valid()) {
            return Ok(false);
        }
        if self.server.statuses.hours(user) == hours {
            return Ok(true);
        }
        if !self.server.take_token(user, now_ms) {
            return Err(DurableError::Server(ServerError::RateLimited));
        }
        self.record(&Op::WorkHours { user: user.to_owned(), hours })?;
        self.server.statuses.work_at(user, hours);
        Ok(true)
    }
}
