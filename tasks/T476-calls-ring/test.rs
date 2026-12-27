//! T476: a call that someone else starts rings: a bar with who calls and where, a notification, and the tone the app
//! plays while the window says so. Driven headless through egui's accessibility tree. That the worker reports the call
//! is `apps/crewcraft-server/tests/t476_call_rings_app.rs`; the tone itself is `apps/crewcraft/tests/t476_ringer.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{OpenCall, RoomSettings};
use crewcraft_desktop_ui::{Action, Clock, Notification, PhonePane, Update, Window, fonts, quiet::QuietTimes};
use crewcraft_ui_model::{Command, DeviceChoice};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const BAR: &str = "Call from bo@example.org in plans";
const DESKTOP: [f32; 2] = [1100.0, 700.0];

/// Ana, signed in with `general` open and `plans` beside it, on a computer that can play the tone.
fn chat_with(size: [f32; 2], mut window: Window) -> Harness<'static, Window> {
    window.set_sound_choice(DeviceChoice::default());
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "plans".into()] });
    h.run_steps(4);
    h.state_mut().take_actions();
    h
}

fn chat() -> Harness<'static, Window> {
    chat_with(DESKTOP, Window::new())
}

/// What the worker says of the call in `room`.
fn calls(h: &mut Harness<'_, Window>, room: &str, open: Option<(u64, &str, &[&str])>) {
    let open = open.map(|(call, by, participants)| OpenCall {
        call,
        video: false,
        started_by: by.into(),
        started_ms: 0,
        participants: participants.iter().map(|who| (*who).to_owned()).collect(),
    });
    h.state_mut().apply(Update::Calls { room: room.into(), open, lines: Vec::new() });
    h.run_steps(3);
}

fn ring(h: &mut Harness<'_, Window>, room: &str, call: u64, by: &str) {
    calls(h, room, Some((call, by, &[by])));
    h.state_mut().apply(Update::Ring { room: room.into(), call });
    h.run_steps(3);
}

fn tap(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

fn rings(h: &Harness<'_, Window>) -> (bool, Option<u64>) {
    (h.query_by_label("Not now").is_some(), h.state().ringing())
}

const RINGS: (bool, Option<u64>) = (true, Some(7));
const SILENT: (bool, Option<u64>) = (false, None);

#[test]
fn a_call_says_who_calls_and_join_opens_its_room() {
    let mut h = chat();
    calls(&mut h, "plans", Some((7, BO, &[BO])));
    assert_eq!(rings(&h), SILENT, "a call that was there before does not ring");
    ring(&mut h, "plans", 7, BO);
    assert_eq!(rings(&h), RINGS);
    assert!(h.query_by_label(BAR).is_some());
    assert_eq!(h.state_mut().take_notifications(), [Notification::Show { room: "plans".into(), title: "plans".into(), body: format!("{BAR}.") }]);
    h.state_mut().take_actions();

    tap(&mut h, "Join");
    let joins = Action::Room(Command::CallJoin { room: "plans".into(), call: 7 });
    assert!(h.state_mut().take_actions().contains(&joins));
    assert_eq!((h.state().selected_room(), rings(&h)), (Some("plans"), SILENT));
}

#[test]
fn it_stops_when_it_is_answered_elsewhere_or_over_or_after_a_while() {
    for others in [Some((7, BO, [BO, ANA].as_slice())), None, Some((8, BO, [BO].as_slice()))] {
        let mut h = chat();
        ring(&mut h, "plans", 7, BO);
        assert_eq!(rings(&h), RINGS);
        calls(&mut h, "plans", others);
        assert_eq!(rings(&h), SILENT, "{others:?}");
    }
    // Someone else joins: it goes on. Then nobody answers.
    let mut h = chat();
    ring(&mut h, "plans", 7, BO);
    calls(&mut h, "plans", Some((7, BO, &[BO, "cy@example.org"])));
    h.input_mut().time = Some(5.0);
    h.run_steps(2);
    assert_eq!(rings(&h), RINGS);
    h.input_mut().time = Some(120.0);
    h.run_steps(2);
    assert_eq!(rings(&h), SILENT);
}

#[test]
fn not_now_ends_it_here_and_gives_the_keyboard_back() {
    let mut h = chat();
    ring(&mut h, "plans", 7, BO);
    h.get_by_label("Not now").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(rings(&h), SILENT);
    assert!(h.get_by_label("Message").accesskit_node().is_focused());
    assert!(h.state_mut().take_actions().iter().all(|action| !matches!(action, Action::Room(Command::CallJoin { .. }))));
    // The next call of the room rings again.
    ring(&mut h, "plans", 9, BO);
    assert_eq!(rings(&h), (true, Some(9)));
}

#[test]
fn what_the_person_does_not_want_to_hear_does_not_ring() {
    // Her own call, which she has left on another device.
    let mut h = chat();
    calls(&mut h, "plans", Some((7, ANA, &[BO])));
    h.state_mut().apply(Update::Ring { room: "plans".into(), call: 7 });
    h.run_steps(3);
    assert_eq!(rings(&h), SILENT);
    // A room that notifies her of nothing.
    let settings = RoomSettings { muted: true, ..RoomSettings::default() };
    h.state_mut().apply(Update::RoomSettings { room: "plans".into(), settings });
    ring(&mut h, "plans", 8, BO);
    assert_eq!(rings(&h), SILENT);
    // Quiet hours.
    let mut window = Window::new();
    window.set_clock(Clock { now_ms: || 3_600_000, offset_seconds: |_| 0 });
    window.set_quiet_times(QuietTimes { on: true, from: 0, to: 600, paused_until: 0 });
    let mut h = chat_with(DESKTOP, window);
    ring(&mut h, "plans", 7, BO);
    assert_eq!(rings(&h), SILENT);
    assert!(h.state_mut().take_notifications().is_empty());
}

#[test]
fn in_a_call_another_one_shows_without_the_tone() {
    let mut h = chat();
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(3), reason: None });
    ring(&mut h, "plans", 7, BO);
    assert_eq!(rings(&h), (true, None));
    h.state_mut().apply(Update::InCall { room: "plans".into(), call: Some(7), reason: None });
    h.run_steps(3);
    assert_eq!(rings(&h), SILENT);
}

#[test]
fn the_tone_is_turned_off_and_the_bar_stays() {
    let mut h = chat();
    let command = |h: &mut Harness<'_, Window>, words: &str| {
        h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
        h.run_steps(4);
        h.event(egui::Event::Text(words.into()));
        h.run_steps(4);
        h.key_press(Key::Enter);
        h.run_steps(6);
    };
    let silent = DeviceChoice { no_tone: true, ..DeviceChoice::default() };
    command(&mut h, "tone for calls");
    assert_eq!(h.state_mut().take_actions(), [Action::UseSoundDevices(silent)]);
    ring(&mut h, "plans", 7, BO);
    assert_eq!(rings(&h), (true, None));
    // In the dialog too, and at once.
    command(&mut h, "speaker for calls");
    tap(&mut h, "Play a tone when someone calls");
    assert!(h.state_mut().take_actions().contains(&Action::UseSoundDevices(DeviceChoice::default())));
    assert_eq!(h.state().ringing(), Some(7));
    h.key_press(Key::Escape);
    h.run_steps(4);
    command(&mut h, "answer the call");
    let joins = Action::Room(Command::CallJoin { room: "plans".into(), call: 7 });
    assert!(h.state_mut().take_actions().contains(&joins));
}

#[test]
fn two_calls_are_answered_one_after_the_other() {
    let mut h = chat();
    ring(&mut h, "general", 7, BO);
    ring(&mut h, "plans", 8, BO);
    assert!(h.query_by_label(BAR).is_some() && h.state().ringing() == Some(8), "the newest comes first");
    tap(&mut h, "Not now");
    assert!(h.query_by_label("Call from bo@example.org in general").is_some());
    assert_eq!(rings(&h), RINGS);
}

#[test]
fn on_a_phone_the_buttons_are_large_enough_and_join_shows_the_conversation() {
    let mut h = chat_with([360.0, 640.0], Window::new());
    ring(&mut h, "plans", 7, BO);
    for label in ["Join", "Not now"] {
        let place = h.get_by_label(label).rect();
        assert!(place.height() >= 44.0 && h.ctx.content_rect().contains_rect(place), "{label} {place:?}");
    }
    tap(&mut h, "Join");
    assert_eq!((h.state().phone_pane(), h.state().selected_room()), (PhonePane::Conversation, Some("plans")));
}
