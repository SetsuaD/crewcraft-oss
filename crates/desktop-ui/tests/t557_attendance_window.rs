//! T557: who came to a meeting: a page of the Calendar, for a meeting that goes on or was held, by keyboard, on a phone too.
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::attendance::{Attendance, Attended};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const ROOM: &str = "general";
/// Monday 2026-11-23 00:00 UTC, and Thursday of that week at 12:20 UTC.
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = 1_795_695_600_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    let details = [(ROOM.to_owned(), ("General".to_owned(), String::new()))].into();
    h.state_mut().apply(Update::RoomDetails { offered: true, details });
    h.run();
    h.state_mut().take_actions();
    h
}

fn listed(id: u64, version: u64, title: &str, state: MeetingState) -> Meeting {
    Meeting {
        id,
        room: ROOM.into(),
        version,
        owner: ME.into(),
        audience: Audience::Staff,
        start_ms: MONDAY + 3 * DAY + 15 * 60 * 60 * 1000,
        duration: 45,
        title: title.into(),
        agenda: String::new(),
        state,
    }
}

fn week(meetings: Vec<Meeting>) -> Update {
    Update::Meetings { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY, now_ms: NOW, meetings, more: false }
}

/// Open the Calendar from the app bar and give it this week with `meetings`.
fn calendar(meetings: Vec<Meeting>) -> Harness<'static, Window> {
    let mut h = window([1100.0, 760.0]);
    h.state_mut().apply(Update::AttendanceOffered(true));
    h.get_by_label("Calendar").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::ListMeetings { weeks: 0 })]);
    h.state_mut().apply(week(meetings));
    h.run();
    h
}

fn person(name: &str, guest: bool, left: Option<u64>) -> Attended {
    let came_ms = MONDAY + 60_000;
    Attended { name: name.into(), guest, came_ms, left_ms: left.map(|minutes| came_ms + minutes * 60_000), stayed_ms: 25 * 60_000 }
}

fn attendance(ended: bool, people: Vec<Attended>) -> Attendance {
    Attendance { started_ms: MONDAY, ended_ms: ended.then_some(MONDAY + 45 * 60_000), people, more: false }
}

fn asked(meeting: u64) -> Vec<Action> {
    vec![Action::Room(Command::Attendance { meeting })]
}

fn focused(h: &Harness<'static, Window>, name: &str) -> bool {
    h.get_by_role_and_label(Role::Button, name).is_focused()
}

#[test]
fn a_held_meeting_shows_who_came_and_saves_it_as_a_file() {
    let held = listed(9, 1, "Kick-off", MeetingState::Held);
    let (soon, cancelled) = (listed(7, 1, "Review", MeetingState::Scheduled), listed(10, 1, "Party", MeetingState::Cancelled));
    let mut h = calendar(vec![held, soon, cancelled]);
    assert!(h.query_by_label("Who came to Review").is_none() && h.query_by_label("Who came to Party").is_none());
    h.get_by_label("Who came to Kick-off").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state_mut().take_actions(), asked(9));
    assert!(focused(&h, "Back to the calendar"));
    h.get_by_label("Reading who came…");
    assert!(h.query_by_label("Next week").is_none(), "the page takes the place of the week");

    // An answer about another meeting, asked for before, is not shown here.
    h.state_mut().apply(Update::Attendance { meeting: 8, answer: Ok(attendance(true, vec![person("bo@example.org", false, Some(1))])) });
    h.run();
    h.get_by_label("Reading who came…");
    let people = vec![person("cy@example.org", false, Some(40)), person("Vera", true, Some(25))];
    let came = attendance(true, people);
    h.state_mut().apply(Update::Attendance { meeting: 9, answer: Ok(came.clone()) });
    h.run();
    h.get_by_label_contains(", 2 people");
    h.get_by_label("cy@example.org");
    h.get_by_label("Vera (guest)");
    assert_eq!(h.get_all_by_label_contains("there for 25 min").count(), 2);
    assert!(h.query_by_label("Read again").is_none(), "it is over");
    h.get_by_label("Save as a file for a spreadsheet").click();
    h.run();
    let wanted = Command::AttendanceFile { title: "Kick-off".into(), attendance: came, to: None };
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(wanted)]);

    // Esc closes the page, and not the calendar with it.
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().calendar_open() && focused(&h, "Who came to Kick-off"));
}

#[test]
fn a_meeting_that_goes_on_is_read_again_and_a_refusal_is_said() {
    let mut h = calendar(vec![listed(8, 1, "Stand-up", MeetingState::InProgress)]);
    h.get_by_label("Who came to Stand-up").click();
    h.run();
    h.state_mut().take_actions();
    h.state_mut().apply(Update::Attendance { meeting: 8, answer: Ok(attendance(false, vec![person(ME, false, None)])) });
    h.run();
    h.get_by_label_contains("still going, 1 person");
    h.get_by_label_contains("still there");
    h.get_by_label("Read again").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), asked(8));
    h.state_mut().apply(Update::Attendance { meeting: 8, answer: Err("That meeting was not found.".into()) });
    h.run();
    h.get_by_label("That meeting was not found.");
    assert!(h.query_by_label("Save as a file for a spreadsheet").is_none());
    h.get_by_label("Back to the calendar").click();
    h.run();
    assert!(focused(&h, "Who came to Stand-up"));

    // Closing the calendar closes the page with it.
    h.get_by_label("Who came to Stand-up").click();
    h.run();
    h.get_by_label("Close calendar").click();
    h.run();
    h.get_by_label("Calendar").click();
    h.run();
    h.get_by_role_and_label(Role::Button, "Who came to Stand-up");
}

#[test]
fn the_page_keys_scroll_a_long_list() {
    let mut h = calendar(vec![listed(9, 1, "Kick-off", MeetingState::Held)]);
    h.get_by_label("Who came to Kick-off").click();
    h.run();
    let people = (0..60).map(|n| person(&format!("p{n}@example.org"), false, Some(40))).collect();
    h.state_mut().apply(Update::Attendance { meeting: 9, answer: Ok(attendance(true, people)) });
    h.run();
    let top = |h: &Harness<'static, Window>| h.get_by_label("p5@example.org").rect().top();
    let before = top(&h);
    h.key_press(Key::PageDown);
    h.run();
    assert!(top(&h) < before);
    h.key_press(Key::PageUp);
    h.run();
    assert_eq!(top(&h), before);
}

#[test]
fn a_server_that_does_not_tell_it_has_no_button() {
    let mut h = calendar(vec![listed(9, 1, "Kick-off", MeetingState::Held)]);
    h.state_mut().apply(Update::AttendanceOffered(false));
    h.run();
    assert!(h.query_by_label("Who came to Kick-off").is_none());
    h.get_by_label("Join Kick-off");
}
