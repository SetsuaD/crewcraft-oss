//! T444: quiet hours and pausing. When a quiet time ends, that nothing is told during one and an urgent message is told
//! after it, and the dialog, headless and from the keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::Cell;

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Clock, Notification, Update, Window, fonts};
use crewcraft_ui_model::guest::GuestUpdate;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, UserAttentionType, ViewportCommand};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const HOUR: u64 = 3_600_000;
/// 2027-01-15 00:00 UTC, which is 2027-01-14 18:00 where these people are.
const MIDNIGHT_UTC: u64 = 1_799_971_200_000;
const BEHIND: u64 = 6 * HOUR;
/// Their clocks go forward an hour at 2027-01-16 02:00 local time.
const CHANGE: u64 = MIDNIGHT_UTC + 24 * HOUR + BEHIND + 2 * HOUR;
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const NARROW: [f32; 2] = [390.0, 844.0];

thread_local!(static NOW: Cell<u64> = const { Cell::new(0) });

fn clock() -> Clock {
    Clock { now_ms: || NOW.get(), offset_seconds: |ms| if ms < CHANGE { -6 * 3600 } else { -5 * 3600 } }
}

/// `day` 15 or 16 at `hour`:`minute` local time, before the clocks change.
fn at(day: u64, hour: u64, minute: u64) -> u64 {
    MIDNIGHT_UTC + (day - 15) * 24 * HOUR + BEHIND + hour * HOUR + minute * 60_000
}

fn hours(from: u16, to: u16) -> QuietTimes {
    QuietTimes { on: true, from: from * 60, to: to * 60, paused_until: 0 }
}

fn ends(times: QuietTimes, now: u64) -> Option<u64> {
    NOW.set(now);
    times.ends(clock())
}

#[test]
fn a_quiet_time_ends_when_neither_the_hours_nor_the_pause_go_on() {
    let night = hours(22, 7);
    for (now, end) in [
        (at(15, 21, 59), None),
        (at(15, 0, 0), Some(at(15, 7, 0))),
        (at(15, 6, 59) + 59_999, Some(at(15, 7, 0))),
        (at(15, 7, 0), None),
        // This night the clocks go forward: 7:00 comes an hour sooner.
        (at(15, 22, 0), Some(at(16, 7, 0) - HOUR)),
    ] {
        assert_eq!(ends(night, now), end, "{now}");
    }
    let lunch = hours(12, 13);
    assert_eq!(ends(lunch, at(15, 12, 30)), Some(at(15, 13, 0)));
    assert_eq!(ends(lunch, at(15, 13, 0)), None);
    assert_eq!(ends(hours(9, 9), at(15, 9, 0)), None, "from and to the same: no hours");
    assert_eq!(ends(QuietTimes { on: false, ..night }, at(15, 1, 0)), None);
    // A pause that ends in the night goes on until morning, and one that goes on after it ends later.
    let paused = |until| QuietTimes { paused_until: until, ..night };
    assert_eq!(ends(paused(at(15, 1, 0)), at(14 + 1, 0, 30)), Some(at(15, 7, 0)));
    assert_eq!(ends(paused(at(15, 8, 0)), at(15, 6, 0)), Some(at(15, 8, 0)));
    assert_eq!(ends(paused(at(15, 11, 0)), at(15, 10, 0)), Some(at(15, 11, 0)));
    assert_eq!(ends(paused(at(15, 11, 0)), at(15, 11, 0)), None);
}

#[test]
fn the_file_keeps_the_times_and_one_that_is_wrong_is_refused() {
    let times = QuietTimes { on: true, from: 1439, to: 5, paused_until: at(15, 1, 0) };
    for times in [times, QuietTimes::default()] {
        assert_eq!(QuietTimes::from_file(&times.to_file()), Ok(times));
    }
    assert_eq!(QuietTimes::from_file(""), Ok(QuietTimes::default()));
    assert_eq!(
        QuietTimes::from_file("[quiet-hours]\non = \"yes\"\nfrom = \"6:05\"\n"),
        Ok(QuietTimes { on: true, from: 365, ..QuietTimes::default() })
    );
    for wrong in ["from = \"24:00\"", "to = \"7:60\"", "to = \"7\"", "to = \"+7:00\"", "from = 22", "on = \"maybe\"", "until = 5"] {
        assert!(QuietTimes::from_file(&format!("[quiet-hours]\n{wrong}\n")).is_err(), "{wrong}");
    }
    assert!(QuietTimes::from_file("[paused]\nuntil = -1\n").is_err());
    assert!(QuietTimes::from_file("[nights]\non = \"yes\"\n").is_err());
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    settle(h);
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn focused(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_label(label).is_some_and(|node| node.is_focused())
}

/// Tab to `label`, and press Enter on it.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..60 {
        if focused(h, label) {
            return press(h, Key::Enter);
        }
        press(h, Key::Tab);
    }
    panic!("Tab never reached {label}");
}

/// Ana, signed in with `general` open and `site` beside it, at `now`, with quiet hours the app keeps.
fn chat(size: [f32; 2], now: u64, times: Option<QuietTimes>) -> Harness<'static, Window> {
    NOW.set(now);
    let mut window = Window::new();
    window.set_clock(clock());
    if let Some(times) = times {
        window.set_quiet_times(times);
    }
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into(), "site".into()] });
    h
}

fn line(cursor: u64) -> Line {
    Line { cursor, author: "bo@example.org".into(), html: format!("<p>message {cursor}</p>"), edited: false }
}

/// The messages told since the last call.
fn told(h: &mut Harness<'_, Window>) -> Vec<String> {
    let asked = h.state_mut().take_notifications().into_iter().filter_map(|notification| match notification {
        Notification::Show { body, .. } => Some(body),
        Notification::Clear { .. } => None,
    });
    asked.collect()
}

/// Whether the window asks for attention in this frame.
fn asks(h: &Harness<'_, Window>) -> bool {
    let commands = h.output().viewport_output.values().flat_map(|output| &output.commands);
    commands.into_iter().any(|command| matches!(command, ViewportCommand::RequestUserAttention(kind) if *kind != UserAttentionType::Reset))
}

#[test]
fn nothing_is_told_while_it_is_quiet_and_only_an_unread_urgent_message_after() {
    let mut h = chat(DESKTOP, at(15, 23, 0), Some(hours(22, 7)));
    h.input_mut().focused = false;
    settle(&mut h);
    h.state_mut().apply(Update::Newest { room: "site".into(), line: line(1) });
    h.step();
    assert!(!asks(&h));
    h.state_mut().apply(Update::Urgent { room: "site".into(), line: Some(line(2)) });
    h.step();
    assert!(!asks(&h));
    settle(&mut h);
    assert!(told(&mut h).is_empty());
    assert!(h.query_by_label_contains("Urgent message from").is_none(), "nor is it read out");
    // Two hours of its time go by, and it is as it was.
    h.input_mut().time = Some(10_000.0);
    settle(&mut h);
    assert!(told(&mut h).is_empty());
    NOW.set(at(16, 7, 0) - HOUR);
    settle(&mut h);
    assert_eq!(told(&mut h), ["bo@example.org: message 2"]);
    // From then on it is told again in its own time, and ordinary messages are told.
    settle(&mut h);
    assert!(told(&mut h).is_empty());
    h.input_mut().time = Some(10_130.0);
    settle(&mut h);
    assert_eq!(told(&mut h).len(), 1);
    h.state_mut().apply(Update::Newest { room: "general".into(), line: line(3) });
    h.step();
    assert!(asks(&h));
    assert_eq!(told(&mut h), ["bo@example.org: message 3"]);
}

#[test]
fn a_ringing_call_and_a_waiting_guest_ask_for_attention_only_when_it_is_not_quiet() {
    for (now, expected) in [(at(15, 23, 0), false), (at(15, 12, 0), true)] {
        let mut h = chat(DESKTOP, now, Some(hours(22, 7)));
        h.input_mut().focused = false;
        for waiting in [0, 1] {
            settle(&mut h);
            assert!(!asks(&h));
            for update in [GuestUpdate::Available(true), GuestUpdate::Waiting { room: "site".into(), waiting, notify: true }] {
                h.state_mut().apply(Update::GuestLobby(update));
            }
            h.step();
        }
        assert_eq!(asks(&h), expected);
        settle(&mut h);
        let started_by = "bo@example.org".to_owned();
        let open = OpenCall { call: 7, video: false, started_by: started_by.clone(), started_ms: 0, participants: vec![started_by] };
        h.state_mut().apply(Update::Calls { room: "site".into(), open: Some(open), lines: Vec::new() });
        h.step();
        assert_eq!(asks(&h), expected);
    }
}

#[test]
fn an_urgent_message_that_was_being_told_waits_and_one_read_meanwhile_is_not_told() {
    let mut h = chat(DESKTOP, at(15, 21, 59), Some(hours(22, 7)));
    apply(&mut h, Update::Urgent { room: "site".into(), line: Some(line(1)) });
    assert_eq!(told(&mut h).len(), 1);
    NOW.set(at(15, 22, 0));
    h.input_mut().time = Some(500.0);
    settle(&mut h);
    assert!(told(&mut h).is_empty());
    NOW.set(at(16, 9, 0));
    settle(&mut h);
    assert_eq!(told(&mut h).len(), 1);
    NOW.set(at(16, 21, 30));
    settle(&mut h);
    told(&mut h);
    apply(&mut h, Update::Urgent { room: "site".into(), line: None });
    h.input_mut().time = Some(5_000.0);
    settle(&mut h);
    assert!(told(&mut h).is_empty());
}

#[test]
fn a_mention_in_a_mentions_only_room_is_not_told_either() {
    let settings = crewcraft_client_core::room_view::RoomSettings { mentions_only: true, ..Default::default() };
    for (now, times) in [(at(15, 23, 0), 0), (at(15, 12, 0), 1)] {
        let mut h = chat(DESKTOP, now, Some(hours(22, 7)));
        apply(&mut h, Update::RoomSettings { room: "site".into(), settings });
        apply(&mut h, Update::Mention { room: "site".into(), line: line(1) });
        assert_eq!(told(&mut h).len(), times);
    }
}

#[test]
fn the_dialog_pauses_and_ends_the_pause_from_the_keyboard() {
    for (size, open, on) in [(DESKTOP, "Quiet", "Quiet: on"), (NARROW, "Quiet hours", "Quiet hours: on until 15:20")] {
        let mut h = chat(size, at(15, 14, 20), Some(QuietTimes::default()));
        if size == NARROW {
            h.get_by_label("Account").click();
            settle(&mut h);
        }
        activate(&mut h, open);
        assert!(focused(&h, "Pause for 1 hour"), "{size:?}");
        assert!(h.query_by_label("Notifications are on.").is_some());
        assert!(h.get_by_label("End the pause").accesskit_node().is_disabled());
        assert_eq!(h.state_mut().take_quiet_times(), None, "nothing to keep yet");
        press(&mut h, Key::Enter);
        assert!(h.query_by_label("Quiet until 15:20.").is_some());
        assert_eq!(h.state_mut().take_quiet_times().unwrap().paused_until, at(15, 15, 20));
        assert_eq!(h.state_mut().take_quiet_times(), None, "once");
        activate(&mut h, "Pause until tomorrow");
        // The clocks go forward this night: 8:00 on the wall is an hour sooner.
        assert_eq!(h.state_mut().take_quiet_times().unwrap().paused_until, at(16, 8, 0) - HOUR);
        activate(&mut h, "Pause for 1 hour");
        press(&mut h, Key::Escape);
        assert!(h.query_by_label("Pause for 1 hour").is_none());
        assert!(focused(&h, on), "{size:?}: focus is back on the button, which says it is on");
        press(&mut h, Key::Enter);
        activate(&mut h, "End the pause");
        assert_eq!(h.state_mut().take_quiet_times().unwrap().paused_until, 0);
        activate(&mut h, "Done");
        assert!(h.query_by_label("Done").is_none() && h.query_by_label(open).is_some());
    }
}

#[test]
fn esc_closes_the_dialog_and_not_the_pane_behind_it() {
    let mut h = chat(DESKTOP, at(15, 12, 0), Some(QuietTimes::default()));
    h.get_by_label("Activity").click();
    settle(&mut h);
    let pane = |h: &Harness<'_, Window>| h.query_by_label("Mentions").is_some();
    assert!(pane(&h));
    activate(&mut h, "Quiet");
    press(&mut h, Key::Escape);
    assert!(h.query_by_label("Done").is_none() && pane(&h));
    press(&mut h, Key::Escape);
    assert!(!pane(&h));
}

#[test]
fn the_hours_are_written_as_times_and_one_that_cannot_be_read_changes_nothing() {
    let mut h = chat(DESKTOP, at(15, 12, 0), Some(QuietTimes::default()));
    let write = |h: &mut Harness<'_, Window>, label: &str, text: &str| {
        h.get_by_role_and_label(Role::TextInput, label).focus();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.run();
        h.event(Event::Text(text.into()));
        settle(h);
    };
    activate(&mut h, "Quiet");
    h.get_by_label("Quiet hours every day").click();
    settle(&mut h);
    assert_eq!(h.state_mut().take_quiet_times(), Some(hours(22, 7)));
    write(&mut h, "From", "11:30");
    assert_eq!(h.state_mut().take_quiet_times(), Some(QuietTimes { from: 690, ..hours(0, 7) }));
    assert!(h.query_by_label("Quiet until 2027-01-16 07:00.").is_some());
    write(&mut h, "To", "25:00");
    assert_eq!(h.state_mut().take_quiet_times(), None);
    assert!(h.query_by_label("Write a time like 22:00.").is_some());
    write(&mut h, "To", "11:30");
    assert!(h.query_by_label_contains("no hours are quiet").is_some());
    assert!(h.query_by_label("Notifications are on.").is_some());
}

#[test]
fn where_the_app_keeps_no_times_nothing_is_offered() {
    let h = chat(DESKTOP, at(15, 12, 0), None);
    assert!(h.query_by_label("Quiet").is_none());
}
