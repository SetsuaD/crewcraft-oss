//! T592: a screen reader says what others see happen: a message that comes into the open conversation, that one's own was
//! sent, that a file is ready to be sent, and how many messages a search found. Nothing of it moves the focus.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{FileChip, SearchResult, Update, Window, fonts};
use egui::Modifiers;
use egui::accesskit::Live;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn chat() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.into(), rooms: vec!["design".into(), "general".into()] });
    h.run();
    h.get_by_label("Message").focus();
    h.run();
    h
}

fn news(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn newest(room: &str, cursor: u64, author: &str, words: &str) -> Update {
    let line = Line { cursor, author: author.into(), html: format!("<p>{words}</p>"), edited: false };
    Update::Newest { room: room.into(), line }
}

/// The node that says `text`, when it is one that a screen reader says by itself.
fn said(h: &Harness<'_, Window>, text: &str) -> Option<String> {
    let node = h.query_by_label(text)?;
    assert_eq!(node.accesskit_node().live(), Live::Polite);
    Some(format!("{:?}", node.accesskit_node().id()))
}

#[test]
fn a_message_in_the_open_room_is_said_and_one_elsewhere_is_not() {
    let mut h = chat();
    news(&mut h, newest("design", 5, BO, "The paint is dry."));
    assert!(said(&h, "bo@example.org: The paint is dry.").is_some());
    assert!(h.get_by_label("Message").is_focused());
    news(&mut h, newest("general", 9, BO, "Elsewhere"));
    // Once more, as after a new connection.
    news(&mut h, newest("design", 5, BO, "The paint is dry again."));
    for other in ["bo@example.org: Elsewhere", "bo@example.org: The paint is dry again."] {
        assert!(h.query_by_label(other).is_none(), "{other}");
    }
    let long = "word ".repeat(400);
    news(&mut h, newest("design", 6, "service:builds", &long));
    let start = h.root().children_recursive().filter_map(|node| node.accesskit_node().value()).find(|value| value.contains("(service): word"));
    assert!(start.is_some_and(|start| start.ends_with("...") && start.len() < long.len()));
}

#[test]
fn the_same_words_are_said_again_and_go_after_a_while() {
    let mut h = chat();
    news(&mut h, newest("design", 5, ME, "One"));
    let first = said(&h, "Sent.").unwrap();
    news(&mut h, newest("design", 6, ME, "Two"));
    assert_ne!(said(&h, "Sent.").unwrap(), first, "words that do not change are not said");
    let time = h.ctx.time();
    h.input_mut().time = Some(time + 60.0);
    h.run();
    assert!(said(&h, "Sent.").is_none());
}

#[test]
fn nobody_looking_nothing_is_said() {
    let mut h = chat();
    h.input_mut().focused = false;
    h.run();
    news(&mut h, newest("design", 5, BO, "The paint is dry."));
    assert!(said(&h, "bo@example.org: The paint is dry.").is_none());
}

#[test]
fn files_and_results_are_said_also_over_a_dialog() {
    let mut h = chat();
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, egui::Key::K);
    h.run();
    let file = |name: &str| Update::Uploaded { room: "design".into(), file: FileChip { file: [1; 16], name: name.into(), size: 9 } };
    // Two in one frame are said together.
    h.state_mut().apply(file("plan.pdf"));
    news(&mut h, file("list.pdf"));
    assert!(said(&h, "plan.pdf is ready to be sent. list.pdf is ready to be sent.").is_some());
    h.key_press(egui::Key::Escape);
    h.run();
    let found = |count: usize| {
        let result = |at| SearchResult { room: "design".into(), cursor: at as u64 + 1, author: BO.into(), snippet: "paint".into() };
        Update::SearchResults { query: "paint".into(), results: (0..count).map(result).collect() }
    };
    for (count, text) in [(2, "2 messages found."), (1, "1 message found."), (0, "No messages found.")] {
        news(&mut h, found(count));
        assert!(said(&h, text).is_some());
    }
}
