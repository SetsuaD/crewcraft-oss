//! T370h: the iCalendar invitation for a guest meeting (docs/plans/EXTERNAL-MEETINGS.md section 4; RFC 5545). The
//! expected times were worked out by hand from the Unix epoch, not from the implementation. The tests read the file
//! back the way a calendar program does: unfold the lines, split each into name, parameters and value.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::invitation::{Invitation, InvitationError, Method, Person, ics};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};

/// 2027-01-15 15:00:00 UTC: 2027-01-01 is 1,798,761,600 s, plus 14 days and 15 hours.
const START_MS: u64 = 1_800_025_200_000;
/// 2027-01-10 09:30:00 UTC: 2027-01-01 plus 9 days, 9 hours and 30 minutes.
const STAMP_MS: u64 = 1_799_573_400_000;
const LINK: &str = "https://meet.example.org/m/AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_ABCDE#ABCDEFGHIJKLMNOPQRSTUVWX";
const AGENDA: &str = "Private agenda: budget figures";

fn meeting(id: u64, version: u64, title: &str) -> Meeting {
    Meeting {
        id,
        room: "general".to_owned(),
        version,
        owner: "ana@example.org".to_owned(),
        audience: Audience::Guests,
        start_ms: START_MS,
        duration: 45,
        title: title.to_owned(),
        agenda: AGENDA.to_owned(),
        state: MeetingState::Scheduled,
    }
}

fn person(name: &str, email: &str) -> Person {
    Person { name: name.to_owned(), email: email.to_owned() }
}

fn invitation(meeting: Meeting) -> Invitation {
    Invitation {
        meeting,
        uid_domain: "chat.example.org".to_owned(),
        organizer: person("Ana Example", "ana@example.org"),
        guests: vec![person("Ben Guest", "ben@example.com"), person("Cleo Guest", "cleo@example.com")],
        message: "Looking forward to it.\nBring the drawings.".to_owned(),
        link: LINK.to_owned(),
        stamp_ms: STAMP_MS,
        offset_seconds: 0,
    }
}

/// The logical content lines: CRLF-separated, a line starting with a space continues the one before it.
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for physical in text.split("\r\n") {
        if let Some(rest) = physical.strip_prefix(' ') {
            lines.last_mut().unwrap().push_str(rest);
        } else if !physical.is_empty() {
            lines.push(physical.to_owned());
        }
    }
    lines
}

/// The name of a content line (before the first `;` or `:`).
fn name(line: &str) -> &str {
    line.split([';', ':']).next().unwrap()
}

/// Every content line with this name.
fn all<'a>(lines: &'a [String], wanted: &str) -> Vec<&'a str> {
    lines.iter().filter(|line| name(line) == wanted).map(String::as_str).collect()
}

/// The value of the one content line with this name (after the first `:` that is not inside a quoted parameter).
fn value(lines: &[String], wanted: &str) -> String {
    let found = all(lines, wanted);
    assert_eq!(found.len(), 1, "expected one {wanted} line, found {found:?}");
    let line = found[0];
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return line[i + 1..].to_owned(),
            _ => {}
        }
    }
    panic!("no value in {line:?}");
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => panic!("a dangling backslash in {text:?}"),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn an_invitation_is_a_well_formed_calendar() {
    let text = ics(&invitation(meeting(42, 1, "Planning")), Method::Request).unwrap();
    assert!(text.starts_with("BEGIN:VCALENDAR\r\n"));
    assert!(text.ends_with("END:VCALENDAR\r\n"));
    assert_eq!(text.matches('\n').count(), text.matches("\r\n").count(), "every line ends with CRLF");
    for physical in text.split("\r\n") {
        assert!(physical.len() <= 75, "a physical line is longer than 75 octets: {physical:?}");
    }
    let lines = unfold(&text);
    assert_eq!(value(&lines, "VERSION"), "2.0");
    assert!(!value(&lines, "PRODID").is_empty());
    assert_eq!(value(&lines, "METHOD"), "REQUEST");
    assert_eq!(all(&lines, "BEGIN").len(), 2, "one VCALENDAR holding one VEVENT");
    assert!(lines.iter().any(|line| line == "BEGIN:VEVENT"));
    assert!(lines.iter().any(|line| line == "END:VEVENT"));
}

#[test]
fn times_are_utc() {
    let lines = unfold(&ics(&invitation(meeting(42, 1, "Planning")), Method::Request).unwrap());
    assert_eq!(value(&lines, "DTSTART"), "20270115T150000Z");
    assert_eq!(value(&lines, "DTEND"), "20270115T154500Z", "45 minutes after the start");
    assert_eq!(value(&lines, "DTSTAMP"), "20270110T093000Z");
}

#[test]
fn text_is_escaped_and_the_link_is_whole() {
    let mut inv = invitation(meeting(42, 1, r"Plan, review; notes \ more"));
    inv.message = "Line one\nLine two, with a comma".to_owned();
    let lines = unfold(&ics(&inv, Method::Request).unwrap());
    let summary = value(&lines, "SUMMARY");
    assert_eq!(summary, r"Plan\, review\; notes \\ more");
    assert_eq!(unescape(&summary), inv.meeting.title);
    let description = unescape(&value(&lines, "DESCRIPTION"));
    assert!(description.contains("Line one\nLine two, with a comma"), "{description:?}");
    assert!(description.contains(LINK), "the join link must be in the description whole: {description:?}");
    assert_eq!(value(&lines, "URL"), LINK);
}

#[test]
fn the_agenda_stays_in_the_room() {
    let text = ics(&invitation(meeting(42, 1, "Planning")), Method::Request).unwrap();
    let unfolded = unfold(&text).join("");
    assert!(!unfolded.contains("budget"), "the room's private agenda reached the invitation");
}

#[test]
fn people_are_mailto_uris_asked_to_reply() {
    let lines = unfold(&ics(&invitation(meeting(42, 1, "Planning")), Method::Request).unwrap());
    assert!(value(&lines, "ORGANIZER").eq_ignore_ascii_case("mailto:ana@example.org"));
    let attendees = all(&lines, "ATTENDEE");
    assert_eq!(attendees.len(), 2);
    for (attendee, email) in attendees.iter().zip(["ben@example.com", "cleo@example.com"]) {
        assert!(attendee.to_ascii_lowercase().ends_with(&format!(":mailto:{email}")), "{attendee}");
        assert!(attendee.to_ascii_uppercase().contains("RSVP=TRUE"), "{attendee}");
    }
}

#[test]
fn one_meeting_keeps_one_uid_and_its_sequence_grows() {
    let first = unfold(&ics(&invitation(meeting(42, 1, "Planning")), Method::Request).unwrap());
    let moved = unfold(&ics(&invitation(meeting(42, 3, "Planning, moved")), Method::Request).unwrap());
    let other = unfold(&ics(&invitation(meeting(43, 1, "Planning")), Method::Request).unwrap());
    let uid = value(&first, "UID");
    assert!(uid.contains("chat.example.org"), "{uid}");
    assert_eq!(value(&moved, "UID"), uid, "a rescheduled meeting must update the entry the guest already has");
    assert_ne!(value(&other, "UID"), uid);
    let sequence = |lines: &[String]| value(lines, "SEQUENCE").parse::<u64>().unwrap();
    assert!(sequence(&moved) > sequence(&first));
}

#[test]
fn a_cancellation_cancels_the_same_entry() {
    let request = unfold(&ics(&invitation(meeting(42, 2, "Planning")), Method::Request).unwrap());
    let cancel = unfold(&ics(&invitation(meeting(42, 3, "Planning")), Method::Cancel).unwrap());
    assert_eq!(value(&cancel, "METHOD"), "CANCEL");
    assert_eq!(value(&cancel, "STATUS"), "CANCELLED");
    assert_eq!(value(&cancel, "UID"), value(&request, "UID"));
    let sequence = |lines: &[String]| value(lines, "SEQUENCE").parse::<u64>().unwrap();
    assert!(sequence(&cancel) > sequence(&request));
}

#[test]
fn long_titles_fold_without_breaking_characters() {
    let title: String = "Réunion du projet 会议 ".repeat(8).trim_end().to_owned();
    assert!(title.chars().count() <= 200);
    let text = ics(&invitation(meeting(42, 1, &title)), Method::Request).unwrap();
    for physical in text.split("\r\n") {
        assert!(physical.len() <= 75, "a physical line is longer than 75 octets: {physical:?}");
    }
    assert_eq!(unescape(&value(&unfold(&text), "SUMMARY")), title);
}

#[test]
fn addresses_and_names_cannot_inject_lines() {
    let mut inv = invitation(meeting(42, 1, "Planning"));
    inv.guests = vec![person("Eve", "eve@example.com\r\nATTENDEE:mailto:mallory@example.com")];
    assert!(matches!(ics(&inv, Method::Request), Err(InvitationError::BadAddress)));

    for bad in ["not-an-address", "two@at@example.com", "space in@example.com", "", "eve@"] {
        let mut inv = invitation(meeting(42, 1, "Planning"));
        inv.organizer = person("Ana", bad);
        assert!(matches!(ics(&inv, Method::Request), Err(InvitationError::BadAddress)), "{bad:?} was accepted");
    }

    // A name is cleaned rather than refused, and nothing in it reaches the start of a line.
    let mut inv = invitation(meeting(42, 1, "Planning"));
    inv.guests = vec![person("Eve \"Quoted\"\r\nX-INJECTED:1", "eve@example.com")];
    let lines = unfold(&ics(&inv, Method::Request).unwrap());
    assert!(all(&lines, "X-INJECTED").is_empty(), "a name started a new content line");
    assert_eq!(all(&lines, "ATTENDEE").len(), 1);
}

#[test]
fn an_unusual_address_stays_one_address() {
    // Each of these symbols may be in an address, and means something else in a mailto link.
    let mut inv = invitation(meeting(42, 1, "Planning"));
    inv.guests = vec![person("Ben", "ben+a/b?cc=x&d%41@example.com")];
    let lines = unfold(&ics(&inv, Method::Request).unwrap());
    assert!(all(&lines, "ATTENDEE")[0].ends_with(":mailto:ben+a%2Fb%3Fcc%3Dx%26d%2541@example.com"), "{lines:?}");
}

#[test]
fn what_no_calendar_can_hold_is_refused() {
    let refused = |change: fn(&mut Invitation)| {
        let mut inv = invitation(meeting(42, 1, "Planning"));
        change(&mut inv);
        ics(&inv, Method::Request).unwrap_err()
    };
    assert_eq!(refused(|inv| inv.meeting.start_ms = u64::MAX), InvitationError::BadTime);
    assert_eq!(refused(|inv| inv.stamp_ms = 1 << 60), InvitationError::BadTime);
    assert_eq!(refused(|inv| inv.link.push_str("\r\nATTENDEE:mailto:mallory@example.com")), InvitationError::BadLink);
    assert_eq!(refused(|inv| inv.uid_domain.push_str("\r\nX-A:1")), InvitationError::BadDomain);
}
