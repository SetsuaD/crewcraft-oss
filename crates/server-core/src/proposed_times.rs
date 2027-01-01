//! Another time for a meeting, which somebody in its room proposes (docs/MEETINGS.md, task T647).
//!
//! Owns: `DurableServer::propose_time/proposed_for/proposed_between`, and `keep`, by which a proposal takes effect, live and
//! when `meetings::replay` reads the journal. What was proposed is in `meetings::Meetings`. Called by: `connection`.
//!
//! Like an answer, a proposal is kept with the start the meeting had: when that changes, it counts no more. The meeting moves
//! only when somebody who may change it does that.

use std::collections::BTreeMap;

use crewcraft_proto::answers::{Answered, MAX_ANSWERED, Proposal};
use crewcraft_proto::later::MAX_AHEAD_MS;

use crate::durable::DurableServer;
use crate::meetings::{Meeting, MeetingError, Meetings};
use crate::op::{MeetingOp, Op};
use crate::server::Server;

/// The start each person proposes for one meeting, and the one it had then.
pub(crate) type Proposed = BTreeMap<String, (u64, u64)>;

/// `actor` proposes that `meeting` of `slug` begins at `start_ms`; 0 takes back what they proposed. The room is told of the first
/// time somebody proposes, not when they change their mind. `Err` means that the journal does not match.
pub(crate) fn keep(server: &mut Server, meetings: &mut Meetings, slug: &str, meeting: u64, actor: &str, start_ms: u64) -> Result<(), ()> {
    let record = meetings.meetings.get(&meeting).filter(|record| record.room == slug).ok_or(())?;
    let proposed = meetings.proposed.entry(meeting).or_default();
    if start_ms == 0 {
        proposed.remove(actor);
        return Ok(());
    }
    let before = proposed.insert(actor.to_owned(), (start_ms, record.start_ms));
    if before.is_none_or(|(_, start)| start != record.start_ms) {
        server.room_line(slug, actor, &format!("proposed another time for the meeting: {}", record.title)).map_err(|_| ())?;
    }
    Ok(())
}

impl Meetings {
    /// Who proposes which start instead of the one that `record` has.
    pub(crate) fn proposals<'a>(&'a self, record: &'a Meeting) -> impl Iterator<Item = (&'a String, u64)> {
        let all = self.proposed.get(&record.id).into_iter().flatten();
        all.filter(|(_, (_, start))| *start == record.start_ms).map(|(person, (proposed, _))| (person, *proposed))
    }
}

impl DurableServer {
    /// `actor` proposes that `meeting` begins at `start_ms` instead, or takes back what they proposed; returns what is proposed for
    /// it then. Everybody in the room may, as long as nobody has joined it, except whoever called the meeting: they move it.
    pub fn propose_time(&mut self, actor: &str, meeting: u64, start_ms: Option<u64>, now_ms: u64) -> Result<Answered, MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        let record = self.visible(actor, meeting).ok_or(MeetingError::NoSuchMeeting)?;
        let slug = record.room.clone();
        let archived = self.server.room(&slug).map_err(|_| MeetingError::NoSuchMeeting)?.is_read_only();
        if archived || !record.open() || record.owner == actor || record.end_ms() <= now_ms {
            return Err(MeetingError::NotAllowed);
        }
        if start_ms.is_some_and(|start_ms| start_ms <= now_ms || start_ms == record.start_ms || start_ms > now_ms.saturating_add(MAX_AHEAD_MS)) {
            return Err(MeetingError::BadField);
        }
        let now = self.meetings.proposals(record).find(|(person, _)| *person == actor).map(|(_, start_ms)| start_ms);
        if now != start_ms {
            let start_ms = start_ms.unwrap_or_default();
            let op = MeetingOp::Proposed { slug: slug.clone(), meeting, actor: actor.to_owned(), now_ms, start_ms };
            self.record(&Op::Meeting(op)).map_err(MeetingError::Durable)?;
            keep(&mut self.server, &mut self.meetings, &slug, meeting, actor, start_ms).map_err(|()| MeetingError::NoSuchMeeting)?;
        }
        self.proposed_for(actor, meeting, now_ms)
    }

    /// The times that people propose for `meeting`, without those that have passed.
    pub fn proposed_for(&self, user: &str, meeting: u64, now_ms: u64) -> Result<Answered, MeetingError> {
        self.visible(user, meeting).ok_or(MeetingError::NoSuchMeeting)?;
        Ok(self.listed(std::iter::once(meeting), now_ms))
    }

    /// The same for those of `meetings_between`.
    pub fn proposed_between(&self, user: &str, from_ms: u64, to_ms: u64, now_ms: u64) -> Result<Answered, MeetingError> {
        let page = self.meetings_between(user, from_ms, to_ms)?;
        Ok(self.listed(page.meetings.iter().map(|meeting| meeting.id), now_ms))
    }

    fn listed(&self, meetings: impl Iterator<Item = u64>, now_ms: u64) -> Answered {
        let mut all = Vec::new();
        for record in meetings.filter_map(|meeting| self.meetings.meetings.get(&meeting)) {
            let Some(room) = self.server.room(&record.room).ok().filter(|_| record.open()) else { continue };
            let those = self.meetings.proposals(record).filter(|(person, start_ms)| *start_ms > now_ms && room.role(person).is_some());
            all.extend(those.map(|(person, start_ms)| Proposal { meeting: record.id, person: person.clone(), start_ms }));
        }
        let more = all.len() > MAX_ANSWERED;
        all.truncate(MAX_ANSWERED);
        Answered::Proposals { all, more }
    }
}
