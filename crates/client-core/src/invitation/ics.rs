//! The calendar file of an invitation (RFC 5545), which a guest's calendar shows as a meeting to accept or decline.
//! Task T370h.
//!
//! Owns: writing it: one event, whose id stays the same while its sequence number follows the meeting's version, so that
//! a change or a cancellation replaces the entry the guest already has. Times are in UTC and every calendar shows them in
//! its reader's own zone.
//!
//! Called by: `message`, and later the app's Invite guests. Calls: `invitation` for the checks.

use std::fmt::Write;

use chrono::{DateTime, Datelike, Timelike, Utc};

use super::{Invitation, InvitationError, Method, Person, one_line};

/// The longest line, in bytes, without its line end.
const MAX_LINE: usize = 75;

/// The calendar file that invites to the meeting, or cancels it.
pub fn ics(invitation: &Invitation, method: Method) -> Result<String, InvitationError> {
    let times = invitation.check()?;
    let meeting = &invitation.meeting;
    let (method, status) = match method {
        Method::Request => ("REQUEST", "CONFIRMED"),
        Method::Cancel => ("CANCEL", "CANCELLED"),
    };
    let mut out = String::new();
    for line in ["BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//CrewCraft//CrewCraft//EN"] {
        push(&mut out, line);
    }
    push(&mut out, &format!("METHOD:{method}"));
    push(&mut out, "BEGIN:VEVENT");
    push(&mut out, &format!("UID:meeting-{}@{}", meeting.id, invitation.uid_domain));
    push(&mut out, &format!("SEQUENCE:{}", meeting.version));
    push(&mut out, &format!("STATUS:{status}"));
    push(&mut out, &format!("DTSTAMP:{}", utc(times.stamp)));
    push(&mut out, &format!("DTSTART:{}", utc(times.start)));
    push(&mut out, &format!("DTEND:{}", utc(times.end)));
    push(&mut out, &format!("SUMMARY:{}", escape(&meeting.title)));
    push(&mut out, &format!("DESCRIPTION:{}", escape(&format!("{}\n\n{}", invitation.message, invitation.link))));
    push(&mut out, &format!("URL:{}", invitation.link));
    push(&mut out, &format!("ORGANIZER{}", person(&invitation.organizer)));
    for guest in &invitation.guests {
        push(&mut out, &format!("ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE{}", person(guest)));
    }
    push(&mut out, "END:VEVENT");
    push(&mut out, "END:VCALENDAR");
    Ok(out)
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
