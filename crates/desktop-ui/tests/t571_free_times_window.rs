//! T571: a time for a meeting that suits everybody: in the form of the Calendar, by keyboard, and which times are offered.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::free_times::{Everybody, Person, Taken, TimesAsk};
use crewcraft_client_core::work_hours::Hours;
use crewcraft_desktop_ui::free_times::{at, look_between, offers};
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const ROOM: &str = "general";
/// Monday 2026-11-23 00:00 UTC, and Thursday of that week at 12:20 UTC.
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = 1_795_695_600_000;
const HOUR: u64 = 60 * 60 * 1000;
const DAY: u64 = 24 * HOUR;
/// Thursday at 15:00.
const START: u64 = MONDAY + 3 * DAY + 15 * HOUR;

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
    h.state_mut().apply(Update::FreeTimesOffered(true));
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

fn told(h: &mut Harness<'static, Window>, ask: TimesAsk, answer: Result<Everybody, String>) {
    h.state_mut().apply(Update::FreeTimes { ask, answer });
    h.run();
}

/// Bo works from 8 to 17 and is busy on Friday morning, Cy perhaps on Thursday afternoon.
fn everybody() -> Everybody {
    let person = |person: &str, taken: Vec<Taken>| Person { person: person.to_owned(), hours: None, taken };
    let friday = Taken { from_ms: MONDAY + 4 * DAY, until_ms: MONDAY + 4 * DAY + 12 * HOUR, perhaps: false };
    let thursday = Taken { from_ms: NOW, until_ms: MONDAY + 4 * DAY, perhaps: true };
    let hours = Some(Hours { days: 0b1_1111, from: 8 * 60, to: 17 * 60, offset: 0 });
    Everybody { people: vec![person(ME, vec![]), Person { hours, ..person(BO, vec![friday]) }, person(CY, vec![thursday])], more: false }
}

fn ask() -> TimesAsk {
    TimesAsk { room: ROOM.to_owned(), besides: 0, from_ms: MONDAY + 3 * DAY, to_ms: MONDAY + 11 * DAY }
}

fn finding(h: &mut Harness<'static, Window>) {
    press(h, Role::Button, "Schedule a meeting", Key::Enter);
    written(h, "Start (your time, YYYY-MM-DD HH:MM)", "2026-11-27 09:00");
    press(h, Role::Button, "Find a time", Key::Enter);
}

#[test]
fn a_time_that_suits_everybody_is_found_and_taken() {
    let mut h = calendar(vec![]);
    finding(&mut h);
    let ask = TimesAsk { from_ms: MONDAY + 4 * DAY, to_ms: MONDAY + 12 * DAY, ..ask() };
    assert_eq!(asked(&mut h), [Command::FreeTimes { ask: ask.clone() }], "from the day of the start on");
    h.get_by_label("Looking when everybody can come…");
    // An answer to what was asked before counts no more.
    told(&mut h, self::ask(), Ok(Everybody::default()));
    h.get_by_label("Looking when everybody can come…");
    told(&mut h, ask, Ok(everybody()));
    h.get_by_label("Friday 2026-11-27 09:00: bo@example.org busy.");
    press(&mut h, Role::Button, "Friday 2026-11-27 12:00: everybody can come", Key::Enter);
    h.get_by_label("Friday 2026-11-27 12:00: everybody can come.");
    assert!(h.get_by_role_and_label(Role::Button, "Friday 2026-11-27 12:00: everybody can come").is_focused());
    written(&mut h, "Start (your time, YYYY-MM-DD HH:MM)", "2026-12-24 12:00");
    h.get_by_label_contains("Press it again for another week.");
    written(&mut h, "Length in minutes", "x");
    h.get_by_label("Write the length in minutes, to see which times are free.");
    assert!(h.query_by_label_contains("everybody can come").is_none());
    written(&mut h, "Length in minutes", "600");
    h.get_by_label("Friday 2026-11-27 12:00: bo@example.org not at work");
    written(&mut h, "Length in minutes", "60");

    // In another room, and in another form, nothing is known.
    written(&mut h, "Room", "Kitchen");
    assert!(h.query_by_label_contains("everybody can come").is_none());
    written(&mut h, "Room", "General");
    h.get_by_label("Friday 2026-11-27 12:00: everybody can come");
    press(&mut h, Role::Button, "Discard changes", Key::Enter);
    press(&mut h, Role::Button, "Schedule a meeting", Key::Enter);
    assert!(h.query_by_label_contains("everybody can come").is_none());
}

#[test]
fn a_meeting_that_is_moved_does_not_count_and_a_refusal_is_said() {
    let mut h = calendar(vec![listed(7, 1, "Round", MeetingState::Scheduled)]);
    press(&mut h, Role::Button, "Edit Round", Key::Enter);
    press(&mut h, Role::Button, "Find a time", Key::Enter);
    let ask = TimesAsk { besides: 7, ..ask() };
    assert_eq!(asked(&mut h), [Command::FreeTimes { ask: ask.clone() }]);
    told(&mut h, ask, Err("You cannot schedule meetings in that room.".into()));
    h.get_by_label("You cannot schedule meetings in that room.");
}

#[test]
fn an_older_server_finds_none() {
    let mut h = calendar(vec![]);
    h.state_mut().apply(Update::FreeTimesOffered(false));
    press(&mut h, Role::Button, "Schedule a meeting", Key::Enter);
    assert!(h.query_by_label("Find a time").is_none());
}

/// How far here is ahead of UTC.
fn clock(hours: i64) -> Clock {
    Clock { now_ms: || NOW, offset_seconds: if hours == 0 { |_| 0 } else { |_| -6 * 3600 } }
}

#[test]
fn the_best_times_come_first_in_the_hours_people_work() {
    let begin = |all: &Everybody, clock: Clock, minutes: u16| {
        let between = look_between(clock, 0).unwrap();
        offers(clock, all, between, minutes).iter().map(|one| one.line(clock)).collect::<Vec<_>>()
    };
    let mut all = everybody();
    // It is Thursday at 12:20. Nothing on the weekend, and nothing where Bo is busy while there are times at which nobody is.
    let lines = begin(&all, clock(0), 60);
    assert_eq!(lines.first().unwrap(), "Friday 2026-11-27 12:00: everybody can come");
    assert_eq!(lines.len(), 6);
    assert!(lines.iter().all(|line| line.ends_with("everybody can come") && !line.starts_with('S')), "{lines:?}");
    // Two who are perhaps busy at all other times are better than Bo, who is on Friday morning.
    let noon = Taken { from_ms: MONDAY + 4 * DAY + 12 * HOUR, until_ms: MONDAY + 30 * DAY, perhaps: true };
    all.people[2].taken.push(noon);
    all.people.push(Person { person: DEE.into(), ..all.people[2].clone() });
    let lines = begin(&all, clock(0), 60);
    assert_eq!(lines[0], "Thursday 2026-11-26 12:30: perhaps cy@example.org, dee@example.org busy");
    assert!(lines.iter().all(|line| line.contains("perhaps")), "{lines:?}");
    all.people.pop();
    // Bo is away the whole week, and Cy works in the evening only.
    all.people[1].taken = vec![Taken { from_ms: 0, until_ms: MONDAY + 30 * DAY, perhaps: false }];
    all.people[2] = Person { person: CY.into(), hours: Some(Hours { days: 0b1_1111, from: 16 * 60, to: 22 * 60, offset: 0 }), taken: vec![] };
    assert_eq!(begin(&all, clock(0), 60)[0], "Thursday 2026-11-26 16:00: bo@example.org busy");
    assert_eq!(begin(&all, clock(0), 90)[1], "Friday 2026-11-27 16:00: bo@example.org busy", "it may take longer than the day of whoever asks");
    assert!(begin(&all, clock(0), 420)[0].starts_with("Thursday 2026-11-26 12:30"), "too long for Cy at any time");
    // Where it is six hours earlier the day has just begun, and begins at 8 there.
    let lines = begin(&all, clock(-6), 60);
    assert_eq!(lines[0], "Thursday 2026-11-26 10:00: bo@example.org busy", "{lines:?}");
    let alone = Everybody { people: vec![all.people[0].clone()], more: false };
    assert_eq!(begin(&alone, clock(-6), 60)[0], "Thursday 2026-11-26 08:00: everybody can come");
    // Whoever asks works on Saturdays only.
    all.people[0].hours = Some(Hours { days: 1 << 5, from: 10 * 60, to: 11 * 60, offset: 0 });
    assert_eq!(begin(&all, clock(0), 60), ["Saturday 2026-11-28 10:00: bo@example.org busy; cy@example.org not at work"]);
}

#[test]
fn many_people_are_counted_and_a_meeting_that_ends_when_another_begins_is_fine() {
    let at_ten = Taken { from_ms: MONDAY + 10 * HOUR, until_ms: MONDAY + 11 * HOUR, perhaps: false };
    let person = |n: u32| Person { person: format!("p{n}@example.org"), hours: None, taken: vec![at_ten] };
    let mut all = Everybody { people: (0..4).map(person).collect(), more: false };
    let words = |all: &Everybody, hours: u64| at(all, MONDAY + hours * HOUR, 60).words();
    assert_eq!([9, 10, 11].map(|hours| words(&all, hours)), ["everybody can come", "4 people busy", "everybody can come"]);
    all.people.truncate(2);
    all.people[1].taken[0].perhaps = true;
    assert_eq!(words(&all, 10), "p0@example.org busy; perhaps p1@example.org busy");
}
