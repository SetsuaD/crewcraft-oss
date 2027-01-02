//! T595: reacting to a message, pinning, saving, changing and answering it, and what is attached, with the keyboard only
//! (docs/ACCESSIBILITY.md, gap 7). A button that goes away with what it did leaves the keyboard on the message, or in the
//! box to write in.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{PinnedMessage, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    h.run();
    h.run();
}

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, author: &str, text: &str| Shown::Line(Line { cursor, author: author.into(), html: format!("<p>{text}</p>"), edited: false });
    let state = h.state_mut();
    state.apply(Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into()] });
    state.apply(Update::Snapshot { room: ROOM.into(), shown: vec![line(5, BO, "the plan"), line(6, ME, "on it")] });
    h.run();
    h.state_mut().take_actions();
    h
}

#[track_caller]
fn assert_focused(h: &Harness<'_, Window>, label: &str) {
    assert!(h.query_all_by_label(label).any(|node| node.is_focused()), "focus is not on {label:?}");
}

/// Tab, or Shift+Tab, to the control named `label`, and press Enter there.
#[track_caller]
fn enter(h: &mut Harness<'_, Window>, label: &str, back: bool) {
    for _ in 0..40 {
        h.key_press_modifiers(if back { Modifiers::SHIFT } else { Modifiers::NONE }, Key::Tab);
        h.run();
        if h.query_all_by_label(label).any(|node| node.is_focused()) {
            return press(h, Key::Enter);
        }
    }
    panic!("Tab did not reach {label:?}");
}

fn sent(h: &mut Harness<'_, Window>) -> Command {
    match h.state_mut().take_actions().as_slice() {
        [Action::Room(command)] => command.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reaction_a_pin_and_a_saved_message_leave_the_keyboard_on_the_message() {
    let mut h = chat([1100.0, 760.0]);
    let room = || ROOM.to_owned();
    for (button, command) in [
        ("Like", Command::React { room: room(), target: 5, reaction: 1.into(), on: true }),
        ("Pin message", Command::Pin { room: room(), target: 5, on: true }),
        ("Save message", Command::SaveMessage { room: room(), target: 5, on: true }),
    ] {
        enter(&mut h, "the plan", false);
        enter(&mut h, button, false);
        assert_eq!(sent(&mut h), command);
        assert_focused(&h, "the plan");
    }
}

#[test]
fn one_s_own_reaction_is_taken_back() {
    let mut h = chat([1100.0, 760.0]);
    let reactions = |who: &str| vec![(5, vec![(1.into(), vec![who.to_owned()])])];
    h.state_mut().apply(Update::Reactions { room: ROOM.into(), reactions: reactions(ME) });
    h.run();
    enter(&mut h, "Like 1", false);
    assert_eq!(sent(&mut h), Command::React { room: ROOM.into(), target: 5, reaction: 1.into(), on: false });
    h.state_mut().apply(Update::Reactions { room: ROOM.into(), reactions: Vec::new() });
    h.run();
    assert_focused(&h, "the plan");
    // One that others have as well stays where it is.
    h.state_mut().apply(Update::Reactions { room: ROOM.into(), reactions: reactions(BO) });
    h.run();
    enter(&mut h, "Like 1", false);
    assert_focused(&h, "Like 1");
}

#[test]
fn a_message_gets_other_words() {
    let mut h = chat([1100.0, 760.0]);
    enter(&mut h, "on it", false);
    enter(&mut h, "Edit", false);
    assert_focused(&h, "Message");
    h.event(Event::Text(" now".into()));
    h.run();
    press(&mut h, Key::Enter);
    assert_eq!(sent(&mut h), Command::Edit { room: ROOM.into(), target: 6, text: "on it now".into() });
    assert_focused(&h, "Message");
    // Not after all.
    enter(&mut h, "on it", true);
    enter(&mut h, "Edit", false);
    enter(&mut h, "Cancel editing", true);
    assert_focused(&h, "Message");
    assert!(h.state_mut().take_actions().is_empty());
}

#[test]
fn a_message_is_answered_and_sent_with_the_button() {
    let mut h = chat([1100.0, 760.0]);
    enter(&mut h, "the plan", false);
    enter(&mut h, "Reply", false);
    assert_eq!(h.state().open_thread(), Some((ROOM, 5)));
    assert_focused(&h, "Reply in thread");
    h.event(Event::Text("yes".into()));
    h.run();
    enter(&mut h, "Send reply", false);
    assert_eq!(sent(&mut h), Command::Reply { room: ROOM.into(), parent: 5, text: "yes".into() });
    // One's own reply gets other words in the same box.
    let line = |cursor, author: &str, text: &str| Shown::Line(Line { cursor, author: author.into(), html: format!("<p>{text}</p>"), edited: false });
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: vec![line(5, BO, "the plan"), line(7, ME, "yes")] });
    h.state_mut().apply(Update::Threads { room: ROOM.into(), parents: vec![(7, 5)] });
    h.run();
    enter(&mut h, "yes", true);
    enter(&mut h, "Edit", false);
    h.event(Event::Text(" please".into()));
    h.run();
    enter(&mut h, "Save", false);
    assert_eq!(sent(&mut h), Command::Edit { room: ROOM.into(), target: 7, text: "yes please".into() });
    press(&mut h, Key::Escape);
    assert_focused(&h, "the plan");
    h.get_by_label("Message").focus();
    h.event(Event::Text("hello".into()));
    h.run();
    enter(&mut h, "Send", false);
    assert!(matches!(sent(&mut h), Command::Post { .. }));
    assert_focused(&h, "Message");
}

#[test]
fn a_pin_and_a_file_are_taken_away() {
    let mut h = chat([1100.0, 760.0]);
    h.state_mut().apply(Update::Uploaded { room: ROOM.into(), file: FileChip { file: [1; 16], name: "plan.pdf".into(), size: 9 } });
    h.run();
    enter(&mut h, "Remove plan.pdf", false);
    assert!(h.state().pending_files(ROOM).is_empty());
    assert_focused(&h, "Message");
    let pin = PinnedMessage { target: 5, author: BO.into(), html: "<p>the plan</p>".into(), edited: false };
    h.state_mut().apply(Update::Pin { room: ROOM.into(), pinned: Some(pin) });
    h.run();
    enter(&mut h, "Unpin", false);
    assert_eq!(sent(&mut h), Command::Pin { room: ROOM.into(), target: 5, on: false });
    h.state_mut().apply(Update::Pin { room: ROOM.into(), pinned: None });
    h.run();
    assert_focused(&h, "the plan");
}

#[test]
fn a_phone_does_not_show_its_keyboard_unasked() {
    let mut h = chat([390.0, 844.0]);
    let tap = |h: &mut Harness<'_, Window>, label: &str| {
        h.get_by_label(label).click();
        h.run();
        h.run();
        assert!(!h.ctx.text_edit_focused(), "{label} put the keyboard in a box to write in");
    };
    tap(&mut h, ROOM);
    for button in ["on it", "Edit", "Cancel editing", "on it", "Reply"] {
        tap(&mut h, button);
    }
}
