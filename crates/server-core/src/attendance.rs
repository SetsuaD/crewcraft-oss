//! Who came to a meeting, and when (task T557).
//!
//! Owns: `DurableServer::attendance`. Called by: `connection`. Calls: the stays that `calls` keeps with each call, and when
//! `guests` let a guest in and when the guest was gone. Nothing is written for it: it all comes from records that were there
//! before, so it also covers the meetings held before this was made.
//!
//! Everybody in the meeting's room may ask. The room's history names everyone who was in the call as it is.

use std::collections::BTreeMap;

use crewcraft_proto::attendance::{Attendance, Attended, MAX_ATTENDED};

use crate::calls::{Call, Stay};
use crate::durable::DurableServer;
use crate::meetings::{Meeting, MeetingError};

impl DurableServer {
    /// Who came to meeting `meeting`, in the order they came, for somebody in its room (task T557): over all its calls, with
    /// the guests who were let in. Nobody, and `started_ms` 0, before anybody has joined it.
    pub fn attendance(&self, user: &str, meeting: u64, now_ms: u64) -> Result<Attendance, MeetingError> {
        let mut all = self.who_came(self.visible(user, meeting).ok_or(MeetingError::NoSuchMeeting)?, now_ms);
        all.more = all.people.len() > MAX_ATTENDED;
        all.people.truncate(MAX_ATTENDED);
        Ok(all)
    }

    /// The same for anybody who may know, however many they are.
    pub(crate) fn who_came(&self, record: &Meeting, now_ms: u64) -> Attendance {
        let calls: Vec<&Call> = record.calls.iter().filter_map(|call| self.call(*call)).collect();
        let Some(started_ms) = calls.iter().map(|call| call.started_ms).min() else { return Attendance::default() };
        let goes_on = calls.iter().any(|call| call.ended_ms.is_none());
        let ended_ms = calls.iter().filter_map(|call| call.ended_ms).max().filter(|_| !goes_on);

        let mut members: BTreeMap<&str, Attended> = BTreeMap::new();
        for Stay { person, from_ms, until_ms } in calls.iter().flat_map(|call| &call.stays) {
            let here = members.entry(person).or_insert_with(|| Attended {
                name: person.clone(),
                guest: false,
                came_ms: *from_ms,
                left_ms: None,
                stayed_ms: 0,
            });
            here.came_ms = here.came_ms.min(*from_ms);
            here.left_ms = *until_ms;
            here.stayed_ms += until_ms.unwrap_or(now_ms).saturating_sub(*from_ms);
        }
        let mut people: Vec<Attended> = members.into_values().collect();
        // A guest may be let in before the first person of the room has joined, and stays let in when the last one has left.
        people.extend(self.guest_stays(record.id).filter_map(|(name, from_ms, until_ms)| {
            let came_ms = from_ms.max(started_ms);
            let left_ms = match (until_ms, ended_ms) {
                (Some(left), Some(ended)) => Some(left.min(ended)),
                (left, ended) => left.or(ended),
            };
            let there = left_ms.is_none_or(|left| left > came_ms);
            let stayed_ms = left_ms.unwrap_or(now_ms).saturating_sub(came_ms);
            there.then(|| Attended { name: name.to_owned(), guest: true, came_ms, left_ms, stayed_ms })
        }));
        people.sort_by(|a, b| (a.came_ms, &a.name).cmp(&(b.came_ms, &b.name)));
        Attendance { started_ms, ended_ms, people, more: false }
    }
}
