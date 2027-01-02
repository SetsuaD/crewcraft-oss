//! When the people of a room are taken, to find a time for a meeting (docs/MEETINGS.md, task T571).
//!
//! Owns: `DurableServer::free_times`. It keeps nothing: it reads the meetings (`meetings`), what people said about them
//! (`answers`), and when they work or are out of office (`status`). Called by: `connection`.
//!
//! Somebody is taken by a meeting in any of their rooms that they said yes to or called, and perhaps by one that they said
//! maybe to or have not answered. What it is, and that they are out of office later, is not told: only that they are busy.

use crewcraft_proto::answers::Answer;
use crewcraft_proto::free_times::{Everybody, MAX_ALL_TAKEN, MAX_LOOKED_AT, MAX_TAKEN, Person, Taken, TimesAsk};
use crewcraft_proto::meeting::MAX_WINDOW_MS;

use crate::durable::DurableServer;
use crate::meetings::{Meeting, MeetingError};
use crate::room_service::RoomService;

impl DurableServer {
    /// When everybody in the room is taken in the time of `ask`, for `user`, who may schedule meetings there: `user` first,
    /// then the others by name.
    pub fn free_times(&self, user: &str, ask: &TimesAsk, now_ms: u64) -> Result<Everybody, MeetingError> {
        self.may_schedule(&ask.room, user)?;
        if ask.to_ms <= ask.from_ms || ask.to_ms - ask.from_ms > MAX_WINDOW_MS {
            return Err(MeetingError::BadField);
        }
        let then = |record: &&Meeting| {
            record.id != ask.besides && !record.cancelled && record.start_ms < ask.to_ms && record.end_ms() > ask.from_ms && record.end_ms() > now_ms
        };
        let mut meetings: Vec<(&Meeting, &RoomService)> = Vec::new();
        for record in self.meetings.meetings.values().filter(then) {
            let room = self.server.room(&record.room).ok().filter(|room| !room.is_read_only());
            meetings.extend(room.map(|room| (record, room)));
        }
        let mut people: Vec<_> =
            self.server.room(&ask.room).map_err(|_| MeetingError::NoSuchRoom)?.members().into_iter().map(|(person, _)| person).collect();
        people.sort_by_key(|person| person != user);
        let mut all = Everybody::default();
        let mut left = MAX_ALL_TAKEN;
        for person in people {
            let taken = self.taken(&person, ask, &meetings, now_ms);
            if all.people.len() == MAX_LOOKED_AT || taken.len() > left {
                all.more = true;
                break;
            }
            left -= taken.len();
            all.people.push(Person { hours: self.server.statuses.hours(&person), person, taken });
        }
        Ok(all)
    }

    /// When `person` is taken in the time of `ask`, in order, by those `meetings` that are in a room of theirs.
    fn taken(&self, person: &str, ask: &TimesAsk, meetings: &[(&Meeting, &RoomService)], now_ms: u64) -> Vec<Taken> {
        let by_meetings = meetings.iter().filter(|(_, room)| room.role(person).is_some()).filter_map(|(record, _)| {
            let perhaps = match self.meetings.answer(record, person) {
                Some(Answer::Yes) => false,
                Some(Answer::Maybe) | None => true,
                Some(Answer::No) => return None,
            };
            Some((record.start_ms, record.end_ms(), perhaps))
        });
        let away = self.server.statuses.absence(person, now_ms).map(|away| (away.from_ms, away.until_ms, false));
        let within = |(from, until, perhaps): (u64, u64, bool)| {
            let (from_ms, until_ms) = (from.max(ask.from_ms), until.min(ask.to_ms));
            (from_ms < until_ms).then_some(Taken { from_ms, until_ms, perhaps })
        };
        let mut all: Vec<Taken> = by_meetings.chain(away).filter_map(within).collect();
        all.sort_unstable();
        let mut joined: Vec<Taken> = Vec::new();
        for one in all {
            // What follows at once is one time, so that nobody sees how many meetings it is.
            let full = joined.len() == MAX_TAKEN;
            match joined.iter_mut().rev().find(|last| full || (last.perhaps == one.perhaps && one.from_ms <= last.until_ms)) {
                Some(last) => (last.until_ms, last.perhaps) = (last.until_ms.max(one.until_ms), last.perhaps && one.perhaps),
                None => joined.push(one),
            }
        }
        joined
    }
}
