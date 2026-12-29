//! T349: the window asks for attention in the taskbar or dock for news that came while it does not have the
//! keyboard, a message that gets a notification or a call that starts ringing, and stops asking once it has the
//! keyboard again. Only what the window asks of the system is checked here; the flash itself is the system's.

use crewcraft_client_core::room_view::{OpenCall, RoomSettings};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::{UserAttentionType, ViewportCommand, ViewportId};
use egui_kittest::Harness;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

/// Ana, signed in with `general` open and `plans` in her list. The window has the keyboard.
fn chat() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "plans".into()] });
    h.run();
    h
}

/// Draw one frame and return the attention the window asked for in it.
fn asked(h: &mut Harness<'static, Window>) -> Vec<UserAttentionType> {
    h.step();
    let commands = h.output().viewport_output.get(&ViewportId::ROOT).map(|viewport| viewport.commands.clone()).unwrap_or_default();
    commands.into_iter().filter_map(|command| if let ViewportCommand::RequestUserAttention(kind) = command { Some(kind) } else { None }).collect()
}

fn focus(h: &mut Harness<'static, Window>, focused: bool) {
    h.input_mut().focused = focused;
}

fn message(h: &mut Harness<'static, Window>, room: &str, cursor: u64, author: &str) {
    h.state_mut()
        .apply(Update::Newest { room: room.into(), line: Line { cursor, author: author.into(), html: "<p>hello</p>".into(), edited: false } });
}

fn ring(h: &mut Harness<'static, Window>, room: &str, call: u64) {
    let open = OpenCall { call, video: false, started_by: BO.into(), started_ms: 0, participants: vec![BO.into()] };
    h.state_mut().apply(Update::Calls { room: room.into(), open: Some(open), lines: Vec::new() });
}

#[test]
fn a_message_she_is_notified_of_asks_once_while_the_window_is_away_and_stops_when_she_is_back() {
    let mut h = chat();
    message(&mut h, "plans", 2, BO);
    assert_eq!(asked(&mut h), [], "the window has the keyboard: the room list already shows it");

    focus(&mut h, false);
    assert_eq!(asked(&mut h), [], "what came while she was here does not ask later");
    message(&mut h, "plans", 3, BO);
    assert_eq!(asked(&mut h), [UserAttentionType::Informational]);
    assert_eq!(asked(&mut h), [], "asked once, not at every frame");
    message(&mut h, "general", 2, BO);
    assert_eq!(asked(&mut h), [UserAttentionType::Informational], "the next message asks again");

    focus(&mut h, true);
    assert_eq!(asked(&mut h), [UserAttentionType::Reset], "back at the window, it stops");
    assert_eq!(asked(&mut h), [], "and is told to stop once");
}

#[test]
fn what_gets_no_notification_does_not_ask() {
    let mut h = chat();
    h.state_mut().apply(Update::RoomSettings { room: "plans".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    focus(&mut h, false);
    assert_eq!(asked(&mut h), []);
    message(&mut h, "plans", 2, BO);
    assert_eq!(asked(&mut h), [], "a muted room");
    message(&mut h, "general", 2, ANA);
    assert_eq!(asked(&mut h), [], "her own message from another device");
    message(&mut h, "general", 2, BO);
    assert_eq!(asked(&mut h), [], "a message she was already told of");

    // Nothing was asked for, so coming back has nothing to stop.
    focus(&mut h, true);
    assert_eq!(asked(&mut h), []);
}

#[test]
fn a_call_that_starts_ringing_asks_more_urgently_even_in_a_muted_room() {
    let mut h = chat();
    h.state_mut().apply(Update::RoomSettings { room: "plans".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    ring(&mut h, "general", 7);
    assert_eq!(asked(&mut h), [], "the window has the keyboard: the call's notice is in front of her");

    focus(&mut h, false);
    assert_eq!(asked(&mut h), []);
    // A message and a ring in the same frame ask once, as the more urgent of the two.
    message(&mut h, "general", 2, BO);
    ring(&mut h, "plans", 8);
    assert_eq!(asked(&mut h), [UserAttentionType::Critical]);
    // The same call reported again is not a new ring.
    ring(&mut h, "plans", 8);
    assert_eq!(asked(&mut h), []);
    // In the other order the ring is still what counts.
    ring(&mut h, "general", 9);
    message(&mut h, "general", 3, BO);
    assert_eq!(asked(&mut h), [UserAttentionType::Critical]);

    focus(&mut h, true);
    assert_eq!(asked(&mut h), [UserAttentionType::Reset]);
}
