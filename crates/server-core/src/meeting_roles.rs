//! Who will speak, show a camera and share a screen in a meeting, chosen before it begins (task T566).
//!
//! Owns: `DurableServer::meeting_roles/change_meeting_roles`, and `begin`, by which a meeting's call starts with them:
//! `meetings` and `guests` call it where they put a call to a meeting, live and when the journal is read again. What is chosen
//! is in `meetings::Meetings`. What the roles do in a call, and that the media server is told, is in `call_roles`.
//!
//! They can be changed until the meeting's first call, as the meeting itself can; from then on whoever leads the call changes
//! those of the call. In such a call nobody leads for having started it: whoever comes first would otherwise let everybody
//! speak.

use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::call_roles::{MAX_PRESENTERS, MeetingRoles};

use crate::calls::Calls;
use crate::durable::DurableServer;
use crate::meetings::{MeetingError, Meetings};
use crate::op::{MeetingOp, Op};

/// Call `call` is one of meeting `meeting` from now on: it gets the roles chosen for that, unless somebody chose some in it.
pub(crate) fn begin(meetings: &Meetings, calls: &mut Calls, meeting: u64, call: u64) {
    let (Some(record), Some(roles)) = (meetings.meetings.get(&meeting), meetings.roles.get(&meeting)) else { return };
    if let Some(call) = calls.open_in_mut(&record.room, call).filter(|call| call.roles == Default::default()) {
        call.roles = roles.clone();
    }
}

impl DurableServer {
    /// The roles chosen for meeting `meeting`, and whether `user`, who is in its room, may change them now.
    pub fn meeting_roles(&self, user: &str, meeting: u64) -> Result<MeetingRoles, MeetingError> {
        let record = self.visible(user, meeting).ok_or(MeetingError::NoSuchMeeting)?;
        let may = self.changeable_by(&record.room, user, meeting, record.version).is_ok();
        Ok(MeetingRoles { may, roles: self.meetings.roles.get(&meeting).map(|roles| roles.told()).unwrap_or_default() })
    }

    /// Whoever called meeting `meeting`, or an admin or owner of its room, changes who will do what in it. `NotAllowed` for
    /// anybody else, and once it was joined or cancelled; `BadField` for a presenter who is not in the room, or one too many. An act that is not
    /// about roles changes nothing, whoever asks.
    pub fn change_meeting_roles(&mut self, actor: &str, meeting: u64, act: &CallAct, now_ms: u64) -> Result<(), MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        if !act.is_about_roles() {
            return Ok(());
        }
        let record = self.visible(actor, meeting).ok_or(MeetingError::NoSuchMeeting)?;
        let slug = record.room.clone();
        self.changeable_by(&slug, actor, meeting, record.version)?;
        let was = self.meetings.roles.get(&meeting).cloned().unwrap_or_default();
        let told = was.after(act).told();
        if told == was.told() {
            return Ok(());
        }
        let room = self.server.room(&slug).map_err(|_| MeetingError::NoSuchMeeting)?;
        let stranger = matches!(act, CallAct::Present(person) if room.role(person).is_none());
        if stranger || told.presenters.len() > MAX_PRESENTERS {
            return Err(MeetingError::BadField);
        }
        let op = MeetingOp::Roles { slug, meeting, actor: actor.to_owned(), now_ms, only: told.only, presenters: told.presenters };
        self.record(&Op::Meeting(op.clone())).map_err(MeetingError::Durable)?;
        if let MeetingOp::Roles { only, presenters, .. } = op {
            self.meetings.roles.entry(meeting).or_default().set(only, &presenters);
        }
        Ok(())
    }
}
