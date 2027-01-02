//! T646: meetings that repeat can go on differently from one of them on, in the window: more or less often, or until another
//! day; what comes of it is said before. And those to come go into one calendar file. By keyboard.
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
    h.state_mut().apply(Update::SeriesPlansOffered(true));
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

const FROM: SeriesAct = SeriesAct::From { meeting: 7 };
const ALL: &str = "This one and the 2 after it";

/// The form of Round, which has two after it, with the change for all of them.
fn form() -> Harness<'static, Window> {
    let mut h = with_round();
    press(&mut h, Role::Button, "Edit Round", Key::Enter);
    assert_eq!(asked(&mut h), [Command::Series { act: FROM }]);
    told(&mut h, FROM, Ok(weekly([2, 1, 4])));
    assert!(h.query_by_label("Last day").is_none(), "one alone does not repeat");
    press(&mut h, Role::RadioButton, ALL, Key::Space);
    h
}

fn chosen(h: &Harness<'static, Window>, label: &str) -> bool {
    h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

fn stays(meeting: u64, version: u64, weeks: u64) -> Moved {
    Moved { meeting, version, start_ms: START + weeks * 7 * DAY }
}

fn plan(every: Every, meetings: Vec<Moved>, cancelled: Vec<(u64, u64)>, starts: Vec<u64>) -> Command {
    Command::Series { act: SeriesAct::Plan { every, about: round(), meetings, cancelled, starts } }
}

#[test]
fn another_last_day_cancels_those_after_it_or_adds_more() {
    let mut h = form();
    // It opens as the series is now, which changes nothing but what the form says.
    assert!(chosen(&h, "Every week") && !chosen(&h, "Every day"));
    press(&mut h, Role::Button, "Save", Key::Enter);
    let same = SeriesAct::Change { about: round(), meetings: vec![stays(7, 1, 0), stays(8, 1, 1), stays(9, 4, 2)] };
    assert_eq!(asked(&mut h), [Command::Series { act: same.clone() }]);
    told(&mut h, same, Err((false, "Not now.".into())));

    written(&mut h, "Last day", "2026-12-03");
    h.get_by_label("2 meetings then, the last 2026-12-03 15:00: 2 stay, 1 cancelled, 0 new.");
    press(&mut h, Role::Button, "Save", Key::Enter);
    let Some(Command::Series { act }) = asked(&mut h).pop() else { panic!("nothing was asked") };
    assert_eq!(Command::Series { act: act.clone() }, plan(Every::Week, vec![stays(7, 1, 0), stays(8, 1, 1)], vec![(9, 4)], vec![]));
    told(&mut h, act, Err((false, "Not now.".into())));

    written(&mut h, "Last day", "2026-12-24");
    press(&mut h, Role::Button, "Save", Key::Enter);
    let Some(Command::Series { act }) = asked(&mut h).pop() else { panic!("nothing was asked") };
    let all = vec![stays(7, 1, 0), stays(8, 1, 1), stays(9, 4, 2)];
    assert_eq!(Command::Series { act: act.clone() }, plan(Every::Week, all, vec![], vec![START + 21 * DAY, START + 28 * DAY]));
    told(&mut h, act, Ok(weekly([2; 3])));
    assert_eq!(h.state().announcement(), Some("3 meetings from this one on: Round."));
    assert!(h.get_by_role_and_label(Role::Button, "Edit Round").is_focused(), "the form is closed");
}

#[test]
fn another_rhythm_keeps_those_that_are_in_it() {
    let mut h = form();
    press(&mut h, Role::RadioButton, "Every 2 weeks", Key::Space);
    written(&mut h, "Last day", "2026-12-24");
    h.get_by_label("3 meetings then, the last 2026-12-24 15:00: 2 stay, 1 cancelled, 1 new.");
    press(&mut h, Role::Button, "Save", Key::Enter);
    let wanted = plan(Every::TwoWeeks, vec![stays(7, 1, 0), stays(9, 4, 2)], vec![(8, 1)], vec![START + 28 * DAY]);
    assert_eq!(asked(&mut h), [wanted]);
}

#[test]
fn what_cannot_be_is_said_and_not_asked() {
    let mut h = form();
    for (day, why) in [("2026-11-25", "The last day is before this meeting."), ("soon", "Write the last day like this: ")] {
        written(&mut h, "Last day", day);
        press(&mut h, Role::Button, "Save", Key::Enter);
        h.get_by_label_contains(why);
        assert_eq!(asked(&mut h), [], "{day}");
    }
}

#[test]
fn the_last_of_a_series_can_go_on() {
    let mut h = with_round();
    press(&mut h, Role::Button, "Edit Round", Key::Enter);
    told(&mut h, FROM, Ok(weekly([1; 3])[..1].to_vec()));
    asked(&mut h);
    press(&mut h, Role::RadioButton, "This one and those to come", Key::Space);
    written(&mut h, "Last day", "2026-12-04");
    press(&mut h, Role::Button, "Save", Key::Enter);
    assert_eq!(asked(&mut h), [plan(Every::Week, vec![stays(7, 1, 0)], vec![], vec![START + 7 * DAY])]);
}

#[test]
fn a_server_that_cannot_says_nothing_of_it() {
    let mut h = with_round();
    h.state_mut().apply(Update::SeriesPlansOffered(false));
    press(&mut h, Role::Button, "Edit Round", Key::Enter);
    told(&mut h, FROM, Ok(weekly([1; 3])));
    press(&mut h, Role::RadioButton, ALL, Key::Space);
    assert!(h.query_by_label("Last day").is_none() && h.query_by_label("Every 2 weeks").is_none());
}

#[test]
fn those_to_come_go_into_one_calendar_file() {
    let mut h = with_round();
    assert!(h.query_by_label("Save Budget and those after it as a calendar file").is_none(), "it does not repeat");
    press(&mut h, Role::Button, "Save Round and those after it as a calendar file", Key::Enter);
    let meeting = listed(7, 1, "Round", MeetingState::Scheduled);
    assert_eq!(asked(&mut h), [Command::SeriesFile { meeting, place: "General".into(), to: None }]);
}
