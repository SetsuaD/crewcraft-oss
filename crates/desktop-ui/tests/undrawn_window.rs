//! While the window is minimized or behind another one it is not drawn, and the app calls `out_of_sight` and `undrawn` in
//! place of `ui`: the person is still told of what comes, and a call does not ring for ever.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{OpenCall, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Notification, Update, Window, fonts};
use crewcraft_ui_model::{Command, DeviceChoice};
use egui_kittest::Harness;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn line(cursor: u64) -> Line {
    Line { cursor, author: BO.into(), html: format!("<p>message {cursor}</p>"), edited: false }
}

/// Ana, reading `general` in a window that has the keyboard, with `plans` beside it.
fn chat() -> Harness<'static, Window> {
    let mut window = Window::new();
    window.set_sound_choice(DeviceChoice::default());
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "plans".into()] });
    h.state_mut().apply(Update::PresenceOffered(true));
    h.state_mut().apply(Update::Snapshot { room: "general".into(), shown: vec![Shown::Line(line(1))] });
    h.run_steps(6);
    h.state_mut().take_actions();
    h.state_mut().take_notifications();
    h
}

/// What the app does in place of a frame, `now` seconds after it started. Gives back what the system is to show anew.
fn undrawn(h: &mut Harness<'static, Window>, now: f64, news: Vec<Update>) -> usize {
    let context = h.ctx.clone();
    let window = h.state_mut();
    window.out_of_sight();
    news.into_iter().for_each(|update| window.apply(update));
    window.undrawn(&context, now);
    window.take_notifications().iter().filter(|notification| matches!(notification, Notification::Show { .. })).count()
}

fn newest(room: &str, cursor: u64) -> Update {
    Update::Newest { room: room.into(), line: line(cursor) }
}

#[test]
fn a_message_in_the_open_room_is_told_and_nobody_is_said_to_read_it() {
    let mut h = chat();
    h.state_mut().apply(newest("general", 2));
    assert_eq!(h.state_mut().take_notifications(), [], "she sees it come");
    assert_eq!(undrawn(&mut h, 5.0, vec![newest("general", 3)]), 1);
    assert!(h.state_mut().take_actions().contains(&Action::Room(Command::Looking { at: None })));
    assert_eq!(undrawn(&mut h, 6.0, vec![newest("general", 3)]), 0, "told once");
    // Back in sight, she reads it.
    h.run_steps(3);
    assert_eq!(h.state_mut().take_notifications(), [Notification::Clear { room: "general".into() }]);
}

#[test]
fn a_call_rings_and_stops_by_itself() {
    let mut h = chat();
    let open = OpenCall { call: 7, video: false, started_by: BO.into(), started_ms: 0, participants: vec![BO.into()] };
    let news = vec![Update::Calls { room: "plans".into(), open: Some(open), lines: Vec::new() }, Update::Ring { room: "plans".into(), call: 7 }];
    assert_eq!(undrawn(&mut h, 5.0, news), 1);
    assert_eq!(h.state().ringing(), Some(7));
    undrawn(&mut h, 10.0, Vec::new());
    assert_eq!(h.state().ringing(), Some(7));
    undrawn(&mut h, 100.0, Vec::new());
    assert_eq!(h.state().ringing(), None);
}

#[test]
fn an_urgent_message_is_told_again() {
    let mut h = chat();
    let urgent = Update::Urgent { room: "plans".into(), line: Some(line(4)) };
    assert_eq!(undrawn(&mut h, 5.0, vec![urgent]), 1);
    assert_eq!(undrawn(&mut h, 20.0, Vec::new()), 0);
    assert_eq!(undrawn(&mut h, 1000.0, Vec::new()), 1);
}
