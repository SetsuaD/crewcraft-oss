//! A meeting as a calendar file on this computer or phone, for a calendar of the person's own (task T532), and who came to it
//! as a file for a spreadsheet (T557), and the email that invites guests (T370r).
//!
//! Owns: writing it, never over a file that is there. Called by: `worker` and `meeting_commands`. Calls:
//! `crewcraft_client_core::invitation` for what is in the calendar file and the email, `crewcraft_desktop_ui::attendance_csv` for
//! the other.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;

use crewcraft_client_core::invitation::link::JoinLink;
use crewcraft_client_core::invitation::{Invitation, Method, Person, entries, entry, message};
use crewcraft_desktop_ui::attendance_csv;
use crewcraft_proto::attendance::Attendance;
use crewcraft_proto::guest::GuestMeetingDraft;
use crewcraft_proto::meeting::{Audience, MAX_WINDOW_MS, Meeting, MeetingState};
use crewcraft_proto::series::SeriesAct;

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::signed_in::SignedInSession;

/// How the server says that a meeting is not there.
const E_NO_SUCH_MEETING: u16 = 14;

/// Write `meeting` to the new file `to`, with `place` as the room's name; `server` is the server's DNS name, which makes the
/// meeting's id unique among calendars. `to` is `None` when the system names no folder for it.
pub fn write(meeting: &Meeting, place: &str, server: &str, to: Option<PathBuf>) -> io::Result<PathBuf> {
    let now_ms = (crate::local_clock::clock().now_ms)();
    let text = entry(meeting, place, server, now_ms).map_err(|_| ErrorKind::InvalidData)?;
    write_new(&text, to)
}

/// The same for several meetings of one room, in one file (task T646).
pub fn write_all(meetings: &[Meeting], place: &str, server: &str, to: Option<PathBuf>) -> io::Result<PathBuf> {
    let now_ms = (crate::local_clock::clock().now_ms)();
    let text = entries(meetings, place, server, now_ms).map_err(|_| ErrorKind::InvalidData)?;
    write_new(&text, to)
}

/// `meeting` and those after it in its series that can still be changed, as the server has them now (task T646). Refused as
/// a meeting that is not there when `meeting` is of no series, or when one of them changes meanwhile.
pub fn of_series(session: &mut SignedInSession, meeting: u64) -> Result<Vec<Meeting>, LabError> {
    let gone = LabError::Chat(ChatError::Rejected(E_NO_SUCH_MEETING));
    let wanted = session.meeting_series(SeriesAct::From { meeting })?;
    if !wanted.iter().any(|one| one.meeting == meeting) {
        return Err(gone);
    }
    let mut found: Vec<Meeting> = Vec::with_capacity(wanted.len());
    while let Some(next) = wanted.get(found.len()) {
        let page = session.meeting_list(next.start_ms, next.start_ms.saturating_add(MAX_WINDOW_MS))?;
        let had = found.len();
        // Both lists are in the order of the starts.
        for one in page.meetings {
            if wanted.get(found.len()).is_some_and(|next| (next.meeting, next.version) == (one.id, one.version)) {
                found.push(one);
            }
        }
        if found.len() == had {
            return Err(gone);
        }
    }
    Ok(found)
}

/// Write who came to a meeting to the new file `to` (task T557).
pub fn write_attendance(attendance: &Attendance, to: Option<PathBuf>) -> io::Result<PathBuf> {
    write_new(&attendance_csv(Some(crate::local_clock::clock()), attendance), to)
}

/// The meeting a server that took `draft` has now, with the number `id`.
pub fn scheduled(draft: GuestMeetingDraft, id: u64, owner: &str) -> Meeting {
    let GuestMeetingDraft { room, start_ms, duration, title, agenda, .. } = draft;
    let (owner, audience, state) = (owner.to_owned(), Audience::Guests, MeetingState::Scheduled);
    Meeting { id, room, version: 1, owner, audience, start_ms, duration, title, agenda, state }
}

/// An invitation to `meeting` by `organizer`, to nobody yet; `server` as for `write`.
pub fn invitation(meeting: Meeting, organizer: Person, server: &str, link: &JoinLink) -> Invitation {
    let clock = crate::local_clock::clock();
    let (stamp_ms, offset_seconds) = ((clock.now_ms)(), (clock.offset_seconds)(meeting.start_ms));
    let (uid_domain, link) = (server.to_owned(), link.to_string());
    Invitation { meeting, uid_domain, organizer, guests: Vec::new(), message: String::new(), link, stamp_ms, offset_seconds }
}

/// Write the email for the person's own mail program to the new file `to` (task T370r).
pub fn write_invitation(invitation: &Invitation, to: Option<PathBuf>) -> io::Result<PathBuf> {
    let now = Invitation { stamp_ms: (crate::local_clock::clock().now_ms)(), ..invitation.clone() };
    write_new(&message(&now, Method::Request).map_err(|_| ErrorKind::InvalidData)?, to)
}

fn write_new(text: &str, to: Option<PathBuf>) -> io::Result<PathBuf> {
    let to = to.ok_or(ErrorKind::NotFound)?;
    let written = OpenOptions::new().write(true).create_new(true).open(&to)?.write_all(text.as_bytes());
    if let Err(error) = written {
        // Half a file would be a wrong one.
        let _ = std::fs::remove_file(&to);
        return Err(error);
    }
    Ok(to)
}
