//! The notes of a meeting: one plain text that everybody in its room writes together, before, during and after it (task
//! T558).
//!
//! Owns: `DurableServer::meeting_notes/save_meeting_notes`, and `keep`, which `meetings::replay` calls too. The notes
//! themselves are in `meetings::Meetings`. Called by: `connection`. Calls: `durable` for the record and `server` for the
//! line in the room.
//!
//! Who saves says which version their text took the place of. When somebody else saved since, nothing is changed and the
//! client puts the two together, so the server never decides whose words are lost.

use crewcraft_proto::meeting_notes::Notes;
use crewcraft_proto::message::MAX_BODY;

use crate::durable::DurableServer;
use crate::meetings::{MeetingError, Meetings};
use crate::op::{MeetingOp, Op};
use crate::room::Role;
use crate::server::Server;

/// Put `notes` in the place of those meeting `meeting` of `slug` has. The first ones get a line in the room, by which
/// everybody learns of them; what is changed later does not.
pub(crate) fn keep(server: &mut Server, meetings: &mut Meetings, slug: &str, meeting: u64, notes: Notes) -> Result<(), ()> {
    let record = meetings.meetings.get(&meeting).filter(|record| record.room == slug).ok_or(())?;
    if notes.version != meetings.notes.get(&meeting).map_or(0, |notes| notes.version) + 1 {
        return Err(());
    }
    if notes.version == 1 {
        server.room_line(slug, &notes.by, &format!("started the notes of the meeting: {}", record.title)).map_err(|_| ())?;
    }
    meetings.notes.insert(meeting, notes);
    Ok(())
}

impl DurableServer {
    /// The notes of meeting `meeting`, for somebody in its room. `None` when it has none.
    pub fn meeting_notes(&self, user: &str, meeting: u64) -> Result<Option<&Notes>, MeetingError> {
        self.visible(user, meeting).ok_or(MeetingError::NoSuchMeeting)?;
        Ok(self.meetings.notes.get(&meeting))
    }

    /// Save `text` as the notes of meeting `meeting`, in the place of version `version` (0: it had none); returns the
    /// version they have then. `Conflict` when that is not the one they have. A guest of the room cannot, nor can anybody in
    /// an archived room or for a cancelled meeting. The same text again records nothing and keeps the version.
    pub fn save_meeting_notes(&mut self, actor: &str, meeting: u64, version: u64, text: &str, now_ms: u64) -> Result<u64, MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        let record = self.visible(actor, meeting).ok_or(MeetingError::NoSuchMeeting)?;
        let (slug, cancelled) = (record.room.clone(), record.cancelled);
        let room = self.server.room(&slug).map_err(|_| MeetingError::NoSuchMeeting)?;
        if cancelled || room.is_read_only() || room.role(actor).is_none_or(|role| role == Role::Guest) {
            return Err(MeetingError::NotAllowed);
        }
        if text.len() > MAX_BODY || text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return Err(MeetingError::BadField);
        }
        let (now, kept) = self.meetings.notes.get(&meeting).map_or((0, ""), |notes| (notes.version, notes.text.as_str()));
        if version != now {
            return Err(MeetingError::Conflict);
        }
        if text == kept {
            return Ok(version);
        }
        let notes = Notes { version: version + 1, by: actor.to_owned(), at_ms: now_ms, text: text.to_owned() };
        let op = MeetingOp::Notes { slug: slug.clone(), meeting, actor: actor.to_owned(), now_ms, version: notes.version, text: notes.text.clone() };
        self.record(&Op::Meeting(op)).map_err(MeetingError::Durable)?;
        keep(&mut self.server, &mut self.meetings, &slug, meeting, notes).map_err(|()| MeetingError::NoSuchMeeting)?;
        Ok(version + 1)
    }
}
