//! Whether people come to a meeting: yes, maybe or no (docs/MEETINGS.md, task T570).
//!
//! Owns: `DurableServer::give_answer/answers_between/answers_of`, and `keep`, by which an answer takes effect, live and when
//! `meetings::replay` reads the journal. What was said is in `meetings::Meetings`. Called by: `connection`.
//!
//! Everybody in the room is asked, and only those who are in it now count. An answer is kept with the start the meeting had:
//! when that changes, whoever answered is asked again. Whoever called the meeting comes, unless they say otherwise.

use std::collections::BTreeMap;

use crewcraft_proto::answers::{Answer, Answered, MAX_ANSWERED, Tally};

use crate::durable::DurableServer;
use crate::meetings::{Meeting, MeetingError, Meetings};
use crate::op::{MeetingOp, Op};

/// What people said about one meeting, and when it was to begin then.
pub(crate) type Given = BTreeMap<String, (Answer, u64)>;

/// `actor` said `answer` about `all`, which are of `slug`. `Err` means there is no such meeting: the journal does not match.
pub(crate) fn keep(meetings: &mut Meetings, slug: &str, all: &[u64], actor: &str, answer: Option<Answer>) -> Result<(), ()> {
    for meeting in all {
        let start_ms = meetings.meetings.get(meeting).filter(|record| record.room == slug).ok_or(())?.start_ms;
        let given = meetings.answers.entry(*meeting).or_default();
        match answer {
            Some(answer) => given.insert(actor.to_owned(), (answer, start_ms)),
            None => given.remove(actor),
        };
    }
    Ok(())
}

impl Meetings {
    /// What `person` said about `record` as it is now.
    pub(crate) fn answer(&self, record: &Meeting, person: &str) -> Option<Answer> {
        let given = self.answers.get(&record.id).and_then(|given| given.get(person));
        let given = given.filter(|(_, start_ms)| *start_ms == record.start_ms).map(|(answer, _)| *answer);
        given.or_else(|| (record.owner == person).then_some(Answer::Yes))
    }
}

impl DurableServer {
    /// `actor` says whether they come to `meetings`, different ones of one room that are not cancelled and not over, all or
    /// none; `None` takes back what they said. What they said before already is not recorded again.
    pub fn give_answer(&mut self, actor: &str, meetings: &[u64], answer: Option<Answer>, now_ms: u64) -> Result<Vec<Tally>, MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        let first = *meetings.first().ok_or(MeetingError::BadField)?;
        let slug = self.visible(actor, first).ok_or(MeetingError::NoSuchMeeting)?.room.clone();
        if self.server.room(&slug).map_err(|_| MeetingError::NoSuchMeeting)?.is_read_only() {
            return Err(MeetingError::NotAllowed);
        }
        let mut new = Vec::new();
        for meeting in meetings {
            let record = self.visible(actor, *meeting).ok_or(MeetingError::NoSuchMeeting)?;
            if record.room != slug {
                return Err(MeetingError::BadField);
            }
            if record.cancelled || record.end_ms() <= now_ms {
                return Err(MeetingError::NotAllowed);
            }
            let given = self.meetings.answers.get(meeting).and_then(|given| given.get(actor));
            if given.copied() != answer.map(|answer| (answer, record.start_ms)) {
                new.push(*meeting);
            }
        }
        if !new.is_empty() {
            let record = MeetingOp::Answered { slug: slug.clone(), meeting: first, actor: actor.to_owned(), now_ms, answer, meetings: new.clone() };
            self.record(&Op::Meeting(record)).map_err(MeetingError::Durable)?;
            keep(&mut self.meetings, &slug, &new, actor, answer).map_err(|()| MeetingError::NoSuchMeeting)?;
        }
        Ok(self.tallies(actor, meetings.iter().copied()))
    }

    /// How it stands for those of `meetings_between`.
    pub fn answers_between(&self, user: &str, from_ms: u64, to_ms: u64) -> Result<Vec<Tally>, MeetingError> {
        let page = self.meetings_between(user, from_ms, to_ms)?;
        Ok(self.tallies(user, page.meetings.iter().map(|meeting| meeting.id)))
    }

    /// Who said what about `meeting`: everybody in its room.
    pub fn answers_of(&self, user: &str, meeting: u64) -> Result<Answered, MeetingError> {
        let record = self.visible(user, meeting).ok_or(MeetingError::NoSuchMeeting)?;
        let members = self.server.room(&record.room).map_err(|_| MeetingError::NoSuchMeeting)?.members();
        let more = members.len() > MAX_ANSWERED;
        let said = |(person, _): (String, _)| {
            let answer = self.meetings.answer(record, &person);
            (person, answer)
        };
        Ok(Answered::People { meeting, people: members.into_iter().take(MAX_ANSWERED).map(said).collect(), more })
    }

    fn tallies(&self, user: &str, meetings: impl Iterator<Item = u64>) -> Vec<Tally> {
        let one = |meeting| {
            let record = self.meetings.meetings.get(&meeting)?;
            let room = self.server.room(&record.room).ok()?;
            let given = self.meetings.answers.get(&meeting);
            let owner = Some(&record.owner).filter(|owner| given.is_none_or(|given| !given.contains_key(*owner)));
            let people = given.into_iter().flat_map(BTreeMap::keys).chain(owner).filter(|person| room.role(person).is_some());
            let mut tally = Tally { meeting, mine: self.meetings.answer(record, user), yes: 0, maybe: 0, no: 0 };
            for answer in people.filter_map(|person| self.meetings.answer(record, person)) {
                let count = match answer {
                    Answer::Yes => &mut tally.yes,
                    Answer::Maybe => &mut tally.maybe,
                    Answer::No => &mut tally.no,
                };
                *count = count.saturating_add(1);
            }
            Some(tally)
        };
        meetings.filter_map(one).collect()
    }
}
