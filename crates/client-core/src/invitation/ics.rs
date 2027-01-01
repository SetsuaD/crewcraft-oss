//! The calendar file of an invitation (RFC 5545), which a guest's calendar shows as a meeting to accept or decline.
//! Task T370h. And the calendar file a member puts in a calendar of their own (T532).
//!
//! Owns: writing them: an event for each meeting, whose id stays the same while its sequence number follows the meeting's version, so that
//! a change or a cancellation replaces the entry the guest already has. Times are in UTC and every calendar shows them in
//! its reader's own zone.
//!
//! Called by: `message`, the app's `meeting_file`, and later its Invite guests. Calls: `invitation` for the checks.

use std::collections::BTreeMap;

use std::fmt::Write;

use chrono::{DateTime, Datelike, Timelike, Utc};

use crewcraft_proto::meeting::Meeting;

use super::{Checked, Invitation, InvitationError, Method, Person, link, one_line, times};

/// The longest line, in bytes, without its line end.
const MAX_LINE: usize = 75;
/// The most characters of a title in a file's name.
const MAX_TITLE_IN_NAME: usize = 50;

/// The calendar file that invites to the meeting, or cancels it.
pub fn ics(invitation: &Invitation, method: Method) -> Result<String, InvitationError> {
    let times = invitation.check()?;
    let meeting = &invitation.meeting;
    let (method, status) = match method {
        Method::Request => ("REQUEST", "CONFIRMED"),
        Method::Cancel => ("CANCEL", "CANCELLED"),
    };
    let mut out = begin(method);
    event(&mut out, meeting, &invitation.uid_domain, &times, status);
    push(&mut out, &format!("DESCRIPTION:{}", escape(&format!("{}\n\n{}", invitation.message, invitation.link))));
    push(&mut out, &format!("URL:{}", invitation.link));
    push(&mut out, &format!("ORGANIZER{}", person(&invitation.organizer)));
    for guest in &invitation.guests {
        push(&mut out, &format!("ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE{}", person(guest)));
    }
    push(&mut out, "END:VEVENT");
    Ok(end(out))
}

/// The calendar file with which a member puts a meeting of `place`, their room, in a calendar of their own: an entry that
/// asks nobody for an answer. The agenda is in it, for the member can read it; who else is in the room is not, and no way in
/// for guests is. `uid_domain` is the server's DNS name.
pub fn entry(meeting: &Meeting, place: &str, uid_domain: &str, stamp_ms: u64) -> Result<String, InvitationError> {
    entries(std::slice::from_ref(meeting), place, &BTreeMap::new(), uid_domain, stamp_ms)
}

/// The same for several meetings of one room, such as those of a series (T646): an entry for each, with an id of its own, because
/// each can be changed or cancelled alone. `venues` are the places to meet that they have (T648), by their ids.
pub fn entries(
    meetings: &[Meeting],
    place: &str,
    venues: &BTreeMap<u64, String>,
    uid_domain: &str,
    stamp_ms: u64,
) -> Result<String, InvitationError> {
    if !link::is_host(uid_domain) {
        return Err(InvitationError::BadDomain);
    }
    let mut out = begin("PUBLISH");
    for meeting in meetings {
        event(&mut out, meeting, uid_domain, &times(meeting, stamp_ms)?, "CONFIRMED");
        let online = format!("CrewCraft, {place}");
        let location = venues.get(&meeting.id).map_or(online.clone(), |venue| format!("{venue} ({online})"));
        push(&mut out, &format!("LOCATION:{}", escape(&location)));
        let about = [meeting.agenda.trim(), "Join from the Calendar in CrewCraft."];
        let about: Vec<&str> = about.into_iter().filter(|text| !text.is_empty()).collect();
        push(&mut out, &format!("DESCRIPTION:{}", escape(&about.join("\n\n"))));
        push(&mut out, "END:VEVENT");
    }
    Ok(end(out))
}

/// A name for the calendar file of a meeting with this title, which every system takes.
pub fn file_name(title: &str) -> String {
    format!("Meeting {}.ics", in_name(title))
}

/// The same for the email that invites to it.
pub fn mail_name(title: &str) -> String {
    format!("Invitation {}.eml", in_name(title))
}

fn in_name(title: &str) -> String {
    let keep = |c: char| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' };
    let title: String = title.chars().take(MAX_TITLE_IN_NAME).map(keep).collect();
    title.trim().to_owned()
}

/// The file up to its first meeting.
fn begin(method: &str) -> String {
    let mut out = String::new();
    for line in ["BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//CrewCraft//CrewCraft//EN"] {
        push(&mut out, line);
    }
    push(&mut out, &format!("METHOD:{method}"));
    out
}

/// A meeting up to what differs between an invitation and an entry of one's own.
fn event(out: &mut String, meeting: &Meeting, uid_domain: &str, times: &Checked, status: &str) {
    push(out, "BEGIN:VEVENT");
    push(out, &format!("UID:meeting-{}@{uid_domain}", meeting.id));
    push(out, &format!("SEQUENCE:{}", meeting.version));
    push(out, &format!("STATUS:{status}"));
    push(out, &format!("DTSTAMP:{}", utc(times.stamp)));
    push(out, &format!("DTSTART:{}", utc(times.start)));
    push(out, &format!("DTEND:{}", utc(times.end)));
    push(out, &format!("SUMMARY:{}", escape(&meeting.title)));
}

fn end(mut out: String) -> String {
    push(&mut out, "END:VCALENDAR");
    out
}

/// Add a content line, folded: a line that starts with a space goes on with the one before it.
fn push(out: &mut String, line: &str) {
    let mut len = 0;
    for c in line.chars() {
        if len + c.len_utf8() > MAX_LINE {
            out.push_str("\r\n ");
            len = 1;
        }
        out.push(c);
        len += c.len_utf8();
    }
    out.push_str("\r\n");
}

fn utc(time: DateTime<Utc>) -> String {
    let (year, month, day) = (time.year(), time.month(), time.day());
    format!("{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z", time.hour(), time.minute(), time.second())
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' | ',' | ';' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The end of a line about a person: their name, if they have one, and their address as a link.
fn person(person: &Person) -> String {
    let name = one_line(&person.name);
    let mut out = if name.is_empty() { String::new() } else { format!(";CN=\"{name}\"") };
    out.push_str(":mailto:");
    for byte in person.email.bytes() {
        // The other symbols an address may have mean something in a link (RFC 6068).
        if byte.is_ascii_alphanumeric() || b"!$'*+-._~@".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}
