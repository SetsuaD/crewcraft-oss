//! Inviting guests to a meeting: the link they join with, the calendar file, and the email that carries both
//! (docs/plans/EXTERNAL-MEETINGS.md sections 3.1 and 4). Tasks T370j, T370h, T370i. Also a meeting as a file for a member's own
//! calendar (T532).
//!
//! Owns: [`Invitation`], what an invitation says, and the checks that keep what people typed from adding lines to a
//! calendar file or headers to an email. `ics` writes the calendar file, `message` the email, `link` the link.
//!
//! Called by: the app's `meeting_file` and `meeting_commands`, its worker, which makes the link, and the lobby's panel (T370r).
//! Calls: `crewcraft_proto::meeting`.

mod ics;
pub mod link;
mod message;

use std::fmt;

use chrono::{DateTime, FixedOffset, Utc};
use crewcraft_proto::meeting::Meeting;

pub use ics::{entries, entry, file_name, ics, mail_name};
pub use message::{message, text};

/// The longest address a mail server has to take.
const MAX_ADDRESS: usize = 254;
/// What may stand before the `@` besides letters and digits, quoted forms left out (RFC 5322 `dot-atom`).
const LOCAL_SYMBOLS: &[u8] = b"!#$%&'*+-/=?^_`{|}~.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// A new meeting, or a change to one.
    Request,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationError {
    /// The organizer's address or a guest's is not a plain `name@example.org`.
    BadAddress,
    /// The domain that makes the meeting's id unique is not a DNS name.
    BadDomain,
    /// The link has spaces or control characters in it.
    BadLink,
    /// The meeting or the invitation is at a time no calendar has, or the organizer is in a time zone there is none of.
    BadTime,
}

/// What an invitation says. The meeting's agenda is the room's own, and no invitation carries it. The `Debug` output has only
/// which meeting it is: the link lets anybody in who has it.
#[derive(Clone, PartialEq, Eq)]
pub struct Invitation {
    pub meeting: Meeting,
    /// The server's DNS name: with the meeting's id it names the meeting in everybody's calendar for good.
    pub uid_domain: String,
    pub organizer: Person,
    pub guests: Vec<Person>,
    /// The organizer's own words.
    pub message: String,
    pub link: String,
    /// When the invitation is written, UTC, Unix milliseconds.
    pub stamp_ms: u64,
    /// How many seconds the organizer's time is ahead of UTC when the meeting starts (negative: behind).
    pub offset_seconds: i32,
}

/// The times of a meeting and of what is written about it.
struct Checked {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    stamp: DateTime<Utc>,
}

impl fmt::Debug for Invitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invitation").field("meeting", &self.meeting.id).finish_non_exhaustive()
    }
}

impl Invitation {
    fn check(&self) -> Result<Checked, InvitationError> {
        if !std::iter::once(&self.organizer).chain(&self.guests).all(|person| is_address(&person.email)) {
            return Err(InvitationError::BadAddress);
        }
        if !link::is_host(&self.uid_domain) {
            return Err(InvitationError::BadDomain);
        }
        if self.link.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Err(InvitationError::BadLink);
        }
        times(&self.meeting, self.stamp_ms)
    }

    fn zone(&self) -> Result<FixedOffset, InvitationError> {
        FixedOffset::east_opt(self.offset_seconds).ok_or(InvitationError::BadTime)
    }
}

fn times(meeting: &Meeting, stamp_ms: u64) -> Result<Checked, InvitationError> {
    let end_ms = meeting.start_ms.checked_add(u64::from(meeting.duration) * 60_000).ok_or(InvitationError::BadTime)?;
    Ok(Checked { start: time(meeting.start_ms)?, end: time(end_ms)?, stamp: time(stamp_ms)? })
}

/// A time a calendar file and an email can write: their years have four digits.
fn time(ms: u64) -> Result<DateTime<Utc>, InvitationError> {
    use chrono::Datelike;
    let time = i64::try_from(ms).ok().and_then(DateTime::from_timestamp_millis);
    time.filter(|time| time.year() <= 9999).ok_or(InvitationError::BadTime)
}

/// Whether an invitation can be sent to `address`: a plain `name@example.org`.
pub fn is_address(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else { return false };
    let symbols = local.bytes().all(|byte| byte.is_ascii_alphanumeric() || LOCAL_SYMBOLS.contains(&byte));
    symbols && address.len() <= MAX_ADDRESS && local.split('.').all(|part| !part.is_empty()) && link::is_host(domain)
}

/// A name or a title on one line: without control characters and double quotes.
fn one_line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() && *c != '"').collect()
}
