//! T427: a conversation on a phone. What can be done with the room is behind one Options button, so the messages get
//! the space; a call that is going on stays in sight; Back, Escape, and leaving the room put the options away; and the
//! composer says nothing about keys and dragging, which a phone does not have.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, PhonePane, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const OPTIONS: [&str; 5] = ["Mark as unread", "Pin to top", "Mute", "Hide from list", "Video call"];

fn conversation(width: f32) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([width, 844.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::Enrolled { server: "chat.example.org".to_owned() });
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned(), "design".to_owned()] });
    h.run();
    h.get_by_label("general").click();
    h.run();
    let _ = h.state_mut().take_actions();
    h
}

fn shown(h: &Harness<'_, Window>) -> Vec<&'static str> {
    OPTIONS.into_iter().filter(|label| h.query_by_label(label).is_some()).collect()
}

fn tap(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    for pressed in [true, false] {
        h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    }
    h.run();
}

fn expanded(h: &Harness<'_, Window>) -> Option<bool> {
    h.get_by_label("Options").accesskit_node().data().is_expanded()
}

#[test]
fn the_options_open_and_close_and_do_what_they_say() {
    let mut h = conversation(390.0);
    assert!(shown(&h).is_empty(), "the messages get the space");
    assert_eq!(expanded(&h), Some(false));
    let top = h.get_by_label("Options").rect().bottom();
    tap(&mut h, "Options");
    assert_eq!(shown(&h), OPTIONS);
    assert_eq!(expanded(&h), Some(true));
    for label in OPTIONS {
        let rect = h.get_by_label(label).rect();
        assert!(rect.top() >= top && rect.right() <= 390.0, "{label} is on the screen, under the room's name");
    }
    tap(&mut h, "Mark as unread");
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::MarkUnread { room: "general".to_owned(), target: 0 })]);
    tap(&mut h, "Options");
    assert!(shown(&h).is_empty());
}

#[test]
fn back_and_escape_put_the_options_away_before_the_conversation() {
    for key in [Key::BrowserBack, Key::Escape] {
        let mut h = conversation(390.0);
        tap(&mut h, "Options");
        press(&mut h, key);
        assert!(shown(&h).is_empty(), "{key:?}");
        assert_eq!(h.state().phone_pane(), PhonePane::Conversation);
        assert!(h.get_by_label("Options").is_focused(), "{key:?}: focus goes to the button that opened them");
    }
}

#[test]
fn a_call_that_is_going_on_stays_in_sight() {
    let mut h = conversation(390.0);
    assert!(h.query_by_label("Call").is_none());
    let open = OpenCall { call: 7, video: false, started_by: "bo@example.org".into(), started_ms: 0, participants: vec!["bo@example.org".into()] };
    h.state_mut().apply(Update::Calls { room: "general".into(), open: Some(open), lines: Vec::new() });
    h.run();
    h.get_by_label("Call in progress (1)");
    tap(&mut h, "Join call");
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::CallJoin { room: "general".into(), call: 7 })]);
}

#[test]
fn a_room_starts_without_its_options() {
    let mut h = conversation(390.0);
    tap(&mut h, "Options");
    tap(&mut h, "< Chats");
    tap(&mut h, "general");
    assert!(shown(&h).is_empty(), "the same room, opened again");
    // Marked as unread, the room gives way to the list by itself.
    tap(&mut h, "Options");
    h.state_mut().apply(Update::MarkedUnread { room: "general".to_owned() });
    h.run();
    tap(&mut h, "design");
    assert!(shown(&h).is_empty(), "another room");
}

#[test]
fn the_composer_speaks_of_what_a_phone_has() {
    let mut h = conversation(390.0);
    h.get_by_label("Message").focus();
    h.run();
    h.get_by_label("Message").type_text("on my way");
    h.run();
    tap(&mut h, "Send");
    assert!(matches!(h.state_mut().take_actions().as_slice(), [Action::Room(Command::Post { .. })]));
    assert!(h.query_by_label_contains("Drop a file").is_none());

    let wide = conversation(1000.0);
    wide.get_by_label_contains("Drop a file");
    assert_eq!(shown(&wide), OPTIONS, "a wide window has the space");
    assert!(wide.query_by_label("Options").is_none());
}
