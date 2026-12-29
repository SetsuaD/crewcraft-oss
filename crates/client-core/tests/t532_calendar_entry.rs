//! T532: the calendar file a member puts in a calendar of their own, read back the way a calendar program does. The times
//! were worked out by hand from the Unix epoch.
#![allow(clippy::unwrap_used)]

use crewcraft_client_core::invitation::{InvitationError, entry, file_name};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};

/// 2027-01-15 15:00:00 UTC: 2027-01-01 is 1,798,761,600 s, plus 14 days and 15 hours.
const START_MS: u64 = 1_800_025_200_000;
/// 2027-01-10 09:30:00 UTC.
const STAMP_MS: u64 = 1_799_573_400_000;

const SERVER: &str = "chat.example.org";

fn meeting(title: &str, agenda: &str) -> Meeting {
    Meeting {
        id: 7,
        room: "general".into(),
        version: 3,
        owner: "ana@example.org".into(),
        audience: Audience::Guests,
        start_ms: START_MS,
        duration: 45,
        title: title.into(),
        agenda: agenda.into(),
        state: MeetingState::Scheduled,
    }
}

/// The content lines of the file, each folded line in one piece.
fn lines(meeting: &Meeting, place: &str) -> Vec<String> {
    let text = entry(meeting, place, SERVER, STAMP_MS).unwrap();
    assert!(text.ends_with("END:VCALENDAR\r\n") && text.split("\r\n").all(|line| line.len() <= 75 && !line.contains(['\r', '\n'])), "{text}");
    text.replace("\r\n ", "").lines().map(str::to_owned).collect()
}

#[test]
fn it_is_an_event_that_asks_nobody_for_an_answer() {
    assert_eq!(
        lines(&meeting("Budget", "Numbers, then plans\nQuestions"), "General"),
        [
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "PRODID:-//CrewCraft//CrewCraft//EN",
            "METHOD:PUBLISH",
            "BEGIN:VEVENT",
            &format!("UID:meeting-7@{SERVER}"),
            "SEQUENCE:3",
            "STATUS:CONFIRMED",
            "DTSTAMP:20270110T093000Z",
            "DTSTART:20270115T150000Z",
            "DTEND:20270115T154500Z",
            "SUMMARY:Budget",
            "LOCATION:CrewCraft\\, General",
            "DESCRIPTION:Numbers\\, then plans\\nQuestions\\n\\nJoin from the Calendar in CrewCraft.",
            "END:VEVENT",
            "END:VCALENDAR",
        ]
    );
}

#[test]
fn what_people_wrote_adds_no_line_of_its_own() {
    let wicked = "x\r\nATTACH:file://files.example.org/x\nBEGIN:VALARM";
    let found = lines(&meeting(wicked, wicked), wicked);
    assert_eq!(found.len(), lines(&meeting("Budget", ""), "General").len(), "{found:?}");
    assert!(!found.iter().any(|line| line.starts_with("ATTACH") || line.starts_with("BEGIN:VALARM")));
}

#[test]
fn a_server_without_a_name_or_a_time_no_calendar_has_makes_no_file() {
    let budget = meeting("Budget", "");
    assert_eq!(entry(&budget, "General", "chat example", STAMP_MS), Err(InvitationError::BadDomain));
    assert_eq!(entry(&Meeting { start_ms: u64::MAX, ..budget }, "General", SERVER, STAMP_MS), Err(InvitationError::BadTime));
}

#[test]
fn any_title_makes_a_file_name() {
    for (title, name) in [
        ("Budget 2027", "Meeting Budget 2027.ics"),
        ("Plan: a/b\\c?", "Meeting Plan_ a_b_c_.ics"),
        ("..", "Meeting __.ics"),
        ("Müller", "Meeting Müller.ics"),
    ] {
        assert_eq!(file_name(title), name);
    }
    assert!(file_name(&"\u{20000}".repeat(200)).len() < 250);
}
