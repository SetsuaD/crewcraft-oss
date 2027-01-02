//! The email that carries an invitation (RFC 5322 and MIME): a text to read, and the calendar file, which mail programs
//! show with Accept and Decline. Task T370i.
//!
//! Owns: writing it as a file for the organizer's own mail program, which opens it as a draft to look at and send. The
//! guest code is only in the text and the calendar file, never in a header, because headers are logged on the way.
//!
//! The same text goes out by itself for mail that is written in a browser (`text`, T370r).
//!
//! Called by: the app's lobby panel and `meeting_file`. Calls: `ics`, `invitation` for the checks.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Datelike, Month, TimeZone, Timelike};

use super::{Invitation, InvitationError, Method, Person, ics, one_line};

/// Holds an underscore, which Base64 does not, so it is in no part.
const BOUNDARY: &str = "=_crewcraft_part";
/// The bytes in a line of Base64: 76 characters.
const LINE_BYTES: usize = 57;
/// The bytes in an encoded word, which may have 75 characters with its frame.
const WORD_BYTES: usize = 45;
/// A longer text is written in encoded words, whose lines can be folded anywhere.
const MAX_PLAIN: usize = 250;

/// The invitation, or that the meeting is cancelled, as a text to paste into any message.
pub fn text(invitation: &Invitation, method: Method) -> Result<String, InvitationError> {
    let times = invitation.check()?;
    let (start, end) = (times.start.with_timezone(&invitation.zone()?), times.end.with_timezone(&invitation.zone()?));
    let mut when = format!("{}, {} to {}", date(start, Month::name), clock(start), clock(end));
    // Who reads it may be anywhere, and only the calendar file is shown in their own time.
    when += &match invitation.offset_seconds {
        0 => " UTC".to_owned(),
        _ => format!(" (UTC{})\nThat is {} UTC.", start.offset(), clock(times.start)),
    };
    let (first, last) = match method {
        Method::Request => {
            let join = format!(
                "Join in a browser, no account needed:\n{}\n\nThe meeting opens 15 minutes before it starts. Please do not pass this link on.",
                invitation.link
            );
            ("You are invited to a meeting.", join)
        }
        Method::Cancel => ("This meeting is cancelled.", String::new()),
    };
    let text = [first, &format!("{}\n{when}", one_line(&invitation.meeting.title)), invitation.message.trim(), &last];
    let text: Vec<&str> = text.into_iter().filter(|paragraph| !paragraph.is_empty()).collect();
    Ok(text.join("\n\n").replace("\r\n", "\n") + "\n")
}

/// The hour and minute, as `09:30`.
fn clock<Z: TimeZone>(time: DateTime<Z>) -> String {
    format!("{:02}:{:02}", time.hour(), time.minute())
}

/// The email that invites the guests to the meeting, or tells them it is cancelled.
pub fn message(invitation: &Invitation, method: Method) -> Result<String, InvitationError> {
    let times = invitation.check()?;
    let calendar = ics(invitation, method)?;
    let meeting = &invitation.meeting;
    let title = one_line(&meeting.title);
    let (kind, subject) = match method {
        Method::Request => ("REQUEST", format!("Invitation: {title}")),
        Method::Cancel => ("CANCEL", format!("Cancelled: {title}")),
    };
    let text = text(invitation, method)?.replace('\n', "\r\n");

    let sent = times.stamp;
    let short = |month: &Month| month.name().get(..3).unwrap_or_default();
    let id = format!("meeting-{}-{}-{}-{}", meeting.id, meeting.version, kind.to_ascii_lowercase(), invitation.stamp_ms);
    let mut out = format!("From: {}\r\n", mailbox(&invitation.organizer));
    if !invitation.guests.is_empty() {
        let guests: Vec<String> = invitation.guests.iter().map(mailbox).collect();
        out += &format!("To: {}\r\n", guests.join(",\r\n "));
    }
    out += &format!("Subject: {}\r\n", if is_plain(&subject) { subject } else { encoded_words(&subject) });
    out += &format!("Date: {} {:02}:{:02}:{:02} +0000\r\n", date(sent, short), sent.hour(), sent.minute(), sent.second());
    out += &format!("Message-ID: <{id}@{}>\r\n", invitation.uid_domain);
    // Outlook opens a saved message as a draft only with this; other programs leave it alone.
    out += "X-Unsent: 1\r\n";
    out += &format!("MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"{BOUNDARY}\"\r\n\r\n");
    out += &part("text/plain; charset=utf-8", &text);
    out += &part(&format!("text/calendar; charset=utf-8; method={kind}"), &calendar);
    out += &format!("--{BOUNDARY}--\r\n");
    Ok(out)
}

/// `Fri, 15 January 2027`, with the month as `month` writes it.
fn date<'a, Z: TimeZone>(time: DateTime<Z>, month: impl Fn(&Month) -> &'a str) -> String {
    let name = u8::try_from(time.month()).ok().and_then(|number| Month::try_from(number).ok());
    format!("{}, {} {} {}", time.weekday(), time.day(), name.as_ref().map_or("", month), time.year())
}

fn part(content_type: &str, content: &str) -> String {
    let lines: Vec<String> = content.as_bytes().chunks(LINE_BYTES).map(|line| STANDARD.encode(line)).collect();
    format!("--{BOUNDARY}\r\nContent-Type: {content_type}\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n", lines.join("\r\n"))
}

/// A person in a header. Their address was checked before.
fn mailbox(person: &Person) -> String {
    let name = one_line(&person.name);
    if name.is_empty() {
        person.email.clone()
    } else if is_plain(&name) {
        format!("\"{}\" <{}>", name.replace('\\', "\\\\"), person.email)
    } else {
        format!("{}\r\n <{}>", encoded_words(&name), person.email)
    }
}

/// Whether a header can hold `text` as it is.
fn is_plain(text: &str) -> bool {
    text.is_ascii() && text.len() <= MAX_PLAIN && !text.contains("=?")
}

/// `text` in the form headers have for anything that is not plain ASCII (RFC 2047), a line for each word.
fn encoded_words(text: &str) -> String {
    let mut words = vec![String::new()];
    for c in text.chars() {
        match words.last_mut() {
            Some(word) if word.len() + c.len_utf8() <= WORD_BYTES => word.push(c),
            _ => words.push(c.to_string()),
        }
    }
    let words: Vec<String> = words.iter().map(|word| format!("=?UTF-8?B?{}?=", STANDARD.encode(word))).collect();
    words.join("\r\n ")
}
