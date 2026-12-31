//! T590: what a screen reader finds, and in which order: the messages before the box for the next one, a pane at the
//! side after the conversation, the tabs of a phone after what they switch; and while a dialog is open nothing but the
//! dialog, which has a name, and what is announced.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, Node};

const ROOM: &str = "design";
const WIDE: [f32; 2] = [1100.0, 700.0];
const PHONE: [f32; 2] = [390.0, 760.0];

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, html: &str| Shown::Line(Line { cursor, author: "bo@example.org".into(), html: html.into(), edited: false });
    for update in [
        Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into(), "general".into()] },
        Update::Snapshot { room: ROOM.into(), shown: vec![line(5, "<p>First words</p>"), line(6, "<p>Last words</p>")] },
        Update::Threads { room: ROOM.into(), parents: vec![] },
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    h
}

/// What a screen reader comes by, from the first to the last: AccessKit takes out what is hidden with all that is in it.
fn read(h: &Harness<'_, Window>) -> Vec<String> {
    fn walk(node: &Node<'_>, found: &mut Vec<String>) {
        let inner = node.accesskit_node();
        if inner.is_hidden() {
            return;
        }
        if matches!(inner.role(), Role::Label | Role::Button | Role::TextInput | Role::MultilineTextInput | Role::Dialog | Role::CheckBox) {
            found.push(inner.label().or(inner.value()).unwrap_or_default());
        }
        node.children().for_each(|child| walk(&child, found));
    }
    let mut found = Vec::new();
    walk(&h.root(), &mut found);
    found
}

/// The buttons and texts that were there and are not now. What waits to be read is counted in some of them.
fn gone<'a>(before: &'a [String], after: &[String]) -> Vec<&'a String> {
    let said = |name: &String| name.starts_with("Signed in to");
    before.iter().filter(|name| !said(name) && !after.iter().any(|other| other.starts_with(*name))).collect()
}

#[track_caller]
fn in_order(found: &[String], names: &[&str]) {
    let places = names.iter().map(|name| found.iter().position(|other| other == name).unwrap_or_else(|| panic!("no {name:?} in {found:?}")));
    let places: Vec<usize> = places.collect();
    assert!(places.is_sorted(), "{names:?} are at {places:?} in {found:?}");
}

fn click(h: &mut Harness<'_, Window>, button: &str) {
    h.get_by_role_and_label(Role::Button, button).click();
    h.run();
}

#[test]
fn a_conversation_is_read_from_the_top_down() {
    let mut h = chat(WIDE);
    in_order(&read(&h), &["Search rooms", "Activity", "All rooms and direct messages", "Call", "First words", "Last words", "Attach file", "Send"]);
    // A thread comes after the conversation it is beside.
    h.state_mut().apply(Update::Threads { room: ROOM.into(), parents: vec![(6, 5)] });
    h.run();
    click(&mut h, "1 reply");
    in_order(&read(&h), &["Call", "First words", "Attach file", "Send", "Last words"]);
}

#[test]
fn a_phone_is_read_from_the_top_down() {
    let mut h = chat(PHONE);
    in_order(&read(&h), &["Your rooms", ROOM, "general", "Activity", "Chats", "Account"]);
    click(&mut h, ROOM);
    in_order(&read(&h), &["< Chats", "Options", "First words", "Last words", "Attach file", "Send"]);
}

#[test]
fn behind_a_dialog_there_is_nothing_but_what_is_announced() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size);
        let before = read(&h);
        h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
        h.run();
        let news = "New messages in general: 2 unread";
        h.state_mut().apply(Update::Unread { room: "general".into(), unread: 2 });
        h.run();
        let found = read(&h);
        for name in ["All rooms and direct messages", "Calendar", "Chats", "Search rooms", "Send"] {
            assert!(!found.iter().any(|other| other == name), "{name:?} is behind the dialog: {found:?}");
        }
        in_order(&found, &["Room, person or command", "Open the calendar"]);
        assert!(found.iter().any(|name| name == news), "{found:?}");
        let dialog = h.get_by_role_and_label(Role::Dialog, "Go to");
        assert!(dialog.accesskit_node().is_modal() && dialog.children_recursive().any(|node| node.is_focused()));

        h.key_press(Key::Escape);
        h.run();
        assert_eq!(gone(&before, &read(&h)), Vec::<&String>::new());
        assert!(h.query_by_role(Role::Dialog).is_none());
    }
}
