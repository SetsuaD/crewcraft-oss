//! T569: meetings that repeat in the window: how often a new one is, which of the week's do, and whether a change or a
//! cancellation is of one or also of those after it. By keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::later::Every;
use crewcraft_client_core::series::{About, Moved, Occurrence, SeriesAct};
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const ROOM: &str = "general";
/// Monday 2026-11-23 00:00 UTC, and Thursday of that week at 12:20 UTC.
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = 1_795_695_600_000;
const DAY: u64 = 24 * 60 * 60 * 1000;
/// Thursday at 15:00.
const START: u64 = MONDAY + 3 * DAY + 15 * 60 * 60 * 1000;

/// The clock shows UTC.
fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut state = Window::new();
    state.set_clock(Clock { now_ms: || NOW, offset_seconds: |_| 0 });
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), state);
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
        start_ms: START,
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
    h.state_mut().apply(Update::SeriesOffered(true));
    h.get_by_label("Calendar").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::ListMeetings { weeks: 0 })]);
    h.state_mut().apply(week(meetings));
    h.run();
    h
}

fn press(h: &mut Harness<'static, Window>, role: Role, label: &str, key: Key) {
    h.get_by_role_and_label(role, label).focus();
    h.run();
    h.key_press(key);
    h.run();
}

/// What the window asked about meetings since it was last looked at.
fn asked(h: &mut Harness<'static, Window>) -> Vec<Command> {
    h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).collect()
}

fn written(h: &mut Harness<'static, Window>, label: &str, text: &str) {
    let field = h.get_by_role_and_label(Role::TextInput, label);
    field.focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(Role::TextInput, label).type_text(text);
    h.run();
}

fn told(h: &mut Harness<'static, Window>, act: SeriesAct, answer: Result<Vec<Occurrence>, (bool, String)>) {
    h.state_mut().apply(Update::Series { act, answer });
    h.run();
}

/// Meetings 7, 8 and 9, a week apart, seen at these versions.
fn weekly(versions: [u64; 3]) -> Vec<Occurrence> {
    let one = |(n, version): (u64, u64)| Occurrence { meeting: 7 + n, version, start_ms: START + n * 7 * DAY, every: Every::Week };
    (0..).zip(versions).map(one).collect()
}

/// This week's calendar with Round, which repeats, and Budget, which does not.
fn with_round() -> Harness<'static, Window> {
    let mut h = calendar(vec![listed(7, 1, "Round", MeetingState::Scheduled), listed(3, 1, "Budget", MeetingState::Scheduled)]);
    told(&mut h, SeriesAct::Between { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY }, Ok(weekly([1; 3])[..1].to_vec()));
    h
}

fn round() -> About {
    About { duration: 45, title: "Round".into(), agenda: String::new() }
}

#[test]
fn a_new_meeting_can_repeat_until_a_last_day() {
    let mut h = calendar(vec![]);
    press(&mut h, Role::Button, "Schedule a meeting", Key::Enter);
    written(&mut h, "Title", "Round");
    written(&mut h, "Start (your time, YYYY-MM-DD HH:MM)", "2026-11-27 09:00");
    assert!(h.query_by_label("Last day").is_none(), "once, unless said otherwise");
    press(&mut h, Role::RadioButton, "Every week", Key::Space);
    assert!(h.get_by_role_and_label(Role::Button, "Start now").accesskit_node().is_disabled(), "it would not repeat");
    written(&mut h, "Last day", "2026-11-28");
    press(&mut h, Role::Button, "Save", Key::Enter);
    h.get_by_label_contains("There is no second time");
    assert_eq!(asked(&mut h), []);
    written(&mut h, "Last day", "2026-12-12");
    h.get_by_label("These are 3 meetings, the last 2026-12-11 09:00.");
    press(&mut h, Role::Button, "Save", Key::Enter);
    let first = MONDAY + 4 * DAY + 9 * 60 * 60 * 1000;
    let about = About { duration: 30, ..round() };
    let act = SeriesAct::Make { room: ROOM.into(), every: Every::Week, about, starts: vec![first, first + 7 * DAY, first + 14 * DAY] };
    assert_eq!(asked(&mut h), [Command::Series { act: act.clone() }]);
    told(&mut h, act.clone(), Err((false, "Not now.".into())));
    assert_eq!(h.get_all_by_label("Not now.").count(), 2, "in the form, which keeps what was written, and as a notice");
    press(&mut h, Role::Button, "Save", Key::Enter);
    told(&mut h, act, Ok(weekly([1; 3])));
    assert_eq!(h.state().announcement(), Some("Scheduled 3 meetings: Round."));
    assert!(h.get_by_role_and_label(Role::Button, "Schedule a meeting").is_focused());
}

#[test]
fn a_change_is_of_one_meeting_or_also_of_those_after_it() {
    let mut h = with_round();
    h.get_by_label("2026-11-26 15:00, 45 min, every week, in General");
    h.get_by_label("2026-11-26 15:00, 45 min, in General");
    press(&mut h, Role::Button, "Edit Budget", Key::Enter);
    assert_eq!(asked(&mut h), [], "it does not repeat");
    h.key_press(Key::Escape);
    h.run();
    press(&mut h, Role::Button, "Edit Round", Key::Enter);
    let from = SeriesAct::From { meeting: 7 };
    assert_eq!(asked(&mut h), [Command::Series { act: from.clone() }]);
    h.get_by_role_and_label(Role::Button, "Save").focus();
    h.run();
    told(&mut h, from.clone(), Ok(weekly([2, 1, 4])));
    assert!(h.get_by_role_and_label(Role::Button, "Save").is_focused(), "what is below the choice keeps the focus");
    // Only this one, unless said otherwise.
    h.key_press(Key::Enter);
    h.run();
    let save = |title: &str| Command::SaveMeeting {
        room: ROOM.into(),
        meeting: 7,
        version: 1,
        start_ms: START,
        duration: 45,
        title: title.into(),
        agenda: String::new(),
    };
    assert_eq!(asked(&mut h), [save("Round")]);
    h.state_mut().apply(Update::MeetingRefused { meeting: 7, conflict: false, reason: "Not now.".into() });
    h.run();
    press(&mut h, Role::RadioButton, "This one and the 2 after it", Key::Space);
    written(&mut h, "Start (your time, YYYY-MM-DD HH:MM)", "2026-11-27 16:00");
    press(&mut h, Role::Button, "Save", Key::Enter);
    let later = DAY + 60 * 60 * 1000;
    let moved = |meeting, version, weeks: u64| Moved { meeting, version, start_ms: START + weeks * 7 * DAY + later };
    let act = SeriesAct::Change { about: round(), meetings: vec![moved(7, 1, 0), moved(8, 1, 1), moved(9, 4, 2)] };
    assert_eq!(asked(&mut h), [Command::Series { act: act.clone() }], "as this meeting was seen, and the others were told");
    // Somebody was first: nothing more is sent until it was read again, and then what follows is asked again too.
    told(&mut h, act, Err((true, "Someone changed this meeting since you opened it.".into())));
    press(&mut h, Role::Button, "Reload", Key::Enter);
    assert_eq!(asked(&mut h), [Command::ListMeetings { weeks: 0 }]);
    h.state_mut().apply(week(vec![listed(7, 2, "Round", MeetingState::Scheduled)]));
    h.run();
    assert_eq!(asked(&mut h), [Command::Series { act: from.clone() }]);
    // The last of a series has none after it.
    told(&mut h, from, Ok(weekly([2; 3])[..1].to_vec()));
    assert!(h.query_by_role(Role::RadioButton).is_none());
}

#[test]
fn a_cancellation_is_of_one_meeting_or_also_of_those_after_it() {
    let mut h = with_round();
    press(&mut h, Role::Button, "Cancel Round", Key::Enter);
    let from = SeriesAct::From { meeting: 7 };
    assert_eq!(asked(&mut h), [Command::Series { act: from.clone() }]);
    // An answer that comes late, about the meeting before, says nothing about this one.
    let before = Occurrence { meeting: 6, version: 1, start_ms: START - 7 * DAY, every: Every::Week };
    told(&mut h, SeriesAct::From { meeting: 6 }, Ok([vec![before], weekly([1; 3])].concat()));
    assert!(h.query_by_label_contains("after it").is_none());
    told(&mut h, from, Ok(weekly([3, 2, 1])));
    assert!(h.get_by_role_and_label(Role::Button, "Keep the meeting").is_focused(), "the focus stays on the safe answer");
    press(&mut h, Role::Button, "Cancel it and the 2 after it", Key::Enter);
    // This one counts as it is shown here: if it was changed since, the server says so.
    let act = SeriesAct::Cancel { meetings: vec![(7, 1), (8, 2), (9, 1)] };
    assert_eq!(asked(&mut h), [Command::Series { act: act.clone() }]);
    assert!(h.get_by_role_and_label(Role::Button, "Schedule a meeting").is_focused());
    told(&mut h, act, Ok(vec![]));
    assert_eq!(h.state().announcement(), Some("Cancelled 3 meetings."));
}

#[test]
fn an_older_server_offers_none() {
    let mut h = with_round();
    h.state_mut().apply(Update::SeriesOffered(false));
    h.run();
    h.get_by_label("Edit Round");
    assert!(h.query_by_label_contains("every week").is_none());
    press(&mut h, Role::Button, "Schedule a meeting", Key::Enter);
    assert!(h.query_by_role(Role::RadioButton).is_none());
}
