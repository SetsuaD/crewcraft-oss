//! T319a: a room the person is no longer in leaves the window, and the window says so without taking the keyboard from
//! what they are doing (rules 1 and 4 of the Craft accessibility standard); a reconnect keeps the open room open.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{PhonePane, Update, Window, fonts};
use egui::Key;
use egui::accesskit::Live;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const BO: &str = "bo@example.org";
const WITH_BO: &str = "ana.bo.0123456789abcdef";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn signed_in(rooms: &[&str]) -> Update {
    Update::SignedIn { email: "ana@example.org".into(), rooms: rooms.iter().map(|room| (*room).to_owned()).collect() }
}

fn gone(room: &str) -> Update {
    Update::RoomGone { room: room.into() }
}

/// Signed in, in `rooms`, the first of them open.
fn chat(size: [f32; 2], rooms: &[&str]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::Directs { offered: true, labels: BTreeMap::from([(WITH_BO.to_owned(), BO.to_owned())]) });
    apply(&mut h, signed_in(rooms));
    h.state_mut().take_actions();
    h
}

/// Tab to the control named `label`.
#[track_caller]
fn tab_to(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..60 {
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            return;
        }
        h.key_press(Key::Tab);
        settle(h);
    }
    panic!("Tab did not reach {label:?}");
}

fn message(h: &Harness<'_, Window>) -> Option<String> {
    h.query_by_label("Message").map(|field| field.accesskit_node().value().unwrap_or_default())
}

#[test]
fn a_room_taken_away_while_the_person_writes_elsewhere_leaves_them_writing() {
    let mut h = chat(DESKTOP, &["general", "plans"]);
    tab_to(&mut h, "Message");
    h.event(egui::Event::Text("half a sent".into()));
    settle(&mut h);

    apply(&mut h, gone("plans"));
    assert!(h.query_by_label("plans").is_none(), "it is off the list");
    assert_eq!(h.get_by_label("You are no longer in plans.").accesskit_node().live(), Live::Polite);
    assert_eq!(h.state().selected_room(), Some("general"));
    assert!(h.get_by_label("Message").is_focused(), "the keyboard stays where it was");
    assert_eq!(message(&h).as_deref(), Some("half a sent"));
}

#[test]
fn the_open_room_taken_away_closes_and_no_other_opens_in_its_place() {
    let mut h = chat(DESKTOP, &["general", "plans"]);
    tab_to(&mut h, "Message");
    h.event(egui::Event::Text("lost words".into()));
    settle(&mut h);

    apply(&mut h, gone("general"));
    assert_eq!(h.state().selected_room(), None);
    assert!(message(&h).is_none(), "its conversation is gone");
    assert_eq!(h.state().announcement(), Some("You are no longer in general."));
    assert!(!h.get_by_label("plans").is_focused(), "and focus is not put on another room");

    // The next room has its own draft: what was typed belongs to the room that went.
    tab_to(&mut h, "plans");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(h.state().selected_room(), Some("plans"));
    assert_eq!(message(&h).as_deref(), Some(""));
}

#[test]
fn on_a_phone_the_room_list_takes_the_place_of_a_conversation_that_went() {
    let mut h = chat(PHONE, &["general", "plans"]);
    tab_to(&mut h, "plans");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation);

    // Another room going changes nothing the person sees but the announcement.
    apply(&mut h, gone("general"));
    assert_eq!((h.state().phone_pane(), h.state().selected_room()), (PhonePane::Conversation, Some("plans")));
    apply(&mut h, gone("plans"));
    assert_eq!((h.state().phone_pane(), h.state().selected_room()), (PhonePane::Chats, None));
    assert_eq!(h.get_by_label("You are no longer in plans.").accesskit_node().live(), Live::Polite);
}

#[test]
fn a_direct_message_that_went_is_named_by_the_other_person() {
    let mut h = chat(DESKTOP, &["general", WITH_BO]);
    apply(&mut h, gone(WITH_BO));
    assert_eq!(h.state().announcement(), Some("You are no longer in bo@example.org."));
}

#[test]
fn after_a_reconnect_the_room_that_was_open_is_open() {
    let mut h = chat(DESKTOP, &["general", "plans"]);
    tab_to(&mut h, "plans");
    h.key_press(Key::Enter);
    settle(&mut h);
    apply(&mut h, signed_in(&["general", "plans"]));
    assert_eq!(h.state().selected_room(), Some("plans"), "not the first room of the list");

    // Unless the person is not in it any more: then none is, and the window says why.
    apply(&mut h, signed_in(&["general"]));
    assert_eq!(h.state().selected_room(), None);
    apply(&mut h, gone("plans"));
    assert_eq!(h.state().announcement(), Some("You are no longer in plans."));
}

#[test]
fn a_message_that_was_not_sent_waits_in_the_room_for_the_person_to_be_back() {
    let mut h = chat(DESKTOP, &["general", "plans"]);
    apply(&mut h, gone("plans"));
    apply(&mut h, Update::Unsent { room: "plans".into(), text: "see you at nine".into() });
    assert!(h.state().notice().is_some_and(|notice| notice.contains("plans") && notice.contains("not sent")));

    apply(&mut h, Update::RoomsAdded { rooms: vec!["plans".into()] });
    tab_to(&mut h, "plans  draft");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(message(&h).as_deref(), Some("see you at nine"));
}

#[test]
fn a_message_that_was_not_sent_is_kept_with_what_was_typed_after_it() {
    let mut h = chat(DESKTOP, &["general", "plans"]);
    tab_to(&mut h, "plans");
    h.key_press(Key::Enter);
    settle(&mut h);
    h.get_by_label("Message").focus();
    h.get_by_label("Message").type_text("and bring the keys");
    settle(&mut h);
    apply(&mut h, gone("plans"));
    apply(&mut h, Update::Unsent { room: "plans".into(), text: "see you at nine".into() });

    apply(&mut h, Update::RoomsAdded { rooms: vec!["plans".into()] });
    tab_to(&mut h, "plans  draft");
    h.key_press(Key::Enter);
    settle(&mut h);
    let kept = message(&h).unwrap_or_default();
    assert!(kept.contains("see you at nine") && kept.contains("and bring the keys"), "both are kept: {kept:?}");
    assert!(kept.find("see you at nine") < kept.find("and bring the keys"), "in the order they were written: {kept:?}");
}

#[test]
fn rooms_that_go_in_the_same_moment_are_announced_together() {
    let mut h = chat(DESKTOP, &["general", "ops", "plans"]);
    // Both arrive before the window draws again, as they do after a reconnection.
    h.state_mut().apply(gone("ops"));
    h.state_mut().apply(gone("plans"));
    settle(&mut h);
    let said = h.state().announcement().unwrap_or_default().to_owned();
    assert!(said.contains('2') && !said.contains("plans"), "one line for both, not only the last: {said:?}");

    // One that goes later is said by its name.
    apply(&mut h, gone("general"));
    assert!(h.state().announcement().is_some_and(|said| said.contains("general")), "{:?}", h.state().announcement());
}

#[test]
fn a_room_shown_because_there_is_space_now_is_not_called_new() {
    let mut h = chat(DESKTOP, &["general"]);
    apply(&mut h, Update::RoomsShown { rooms: vec!["plans".into()] });
    assert!(h.query_by_label("plans").is_some());
    assert!(h.state().announcement().is_none_or(|said| !said.contains("added")), "nobody added the person to anything");
}
