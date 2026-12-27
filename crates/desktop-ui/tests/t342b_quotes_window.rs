//! T342b: quote replies in the window, driven headless through egui's accessibility tree and, where it says so, from the
//! keyboard. A quote reply shows whom and what it quotes, and that control leads to the quoted message; Quote on a
//! message quotes it in the next one, with a way to take that back.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{QuoteLine, Quoted, Shown, Unloaded};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role};
use egui::{Event, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];

fn line(cursor: u64, author: &str, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.into(), html: html.into(), edited: false })
}

fn quote(of: u64, author: &str, says: Quoted) -> QuoteLine {
    QuoteLine { of, author: author.into(), says }
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    settle(h);
}

fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    settle(h);
}

/// Type into whatever has keyboard focus, as a keyboard does.
fn typed(h: &mut Harness<'_, Window>, text: &str) {
    h.event(Event::Text(text.into()));
    settle(h);
}

/// Tab to the control named `label` and press Enter on it.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..60 {
        press(h, Key::Tab);
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            return press(h, Key::Enter);
        }
    }
    panic!("Tab did not reach {label:?}");
}

/// What the window asked for, apart from reading and syncing rooms.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::Room(Command::Read { .. } | Command::Sync { .. }) => None,
        Action::Room(command) => Some(command),
        _ => None,
    });
    commands.collect()
}

/// Bo's plan and Ana's own note, on a server that takes quote replies if `offered`.
fn chat(size: [f32; 2], offered: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::QuotesOffered(offered));
    apply(&mut h, Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into()] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![line(5, BO, "<p>the plan</p>"), line(6, ME, "<p>my note</p>")] });
    if size == PHONE {
        click(&mut h, ROOM);
    }
    h.state_mut().take_actions();
    h
}

#[test]
fn a_message_is_quoted_from_the_keyboard() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        activate(&mut h, "the plan");
        activate(&mut h, "Quote");
        h.get_by_label("Quoting bo@example.org: the plan");
        assert!(h.get_by_label("Message").is_focused(), "the message is written next");
        typed(&mut h, "  agreed  ");
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [Command::Quote { room: ROOM.into(), quoted: 5, text: "agreed".into(), files: vec![] }]);

        // Only that message quotes it.
        assert!(h.query_by_label("Cancel quote").is_none());
        typed(&mut h, "and more");
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [Command::Post { room: ROOM.into(), text: "and more".into() }]);
    }
}

#[test]
fn a_quote_can_be_taken_back_and_what_was_written_stays() {
    for by_key in [true, false] {
        let mut h = chat(DESKTOP, true);
        activate(&mut h, "my note");
        activate(&mut h, "Quote");
        typed(&mut h, "never mind");
        if by_key {
            press(&mut h, Key::Escape);
        } else {
            click(&mut h, "Cancel quote");
        }
        assert_eq!(h.state().quoting(ROOM), None);
        assert!(h.get_by_label("my note").is_focused(), "focus goes back to the message");
        click(&mut h, "Send");
        assert_eq!(asked(&mut h), [Command::Post { room: ROOM.into(), text: "never mind".into() }]);
    }
}

#[test]
fn files_go_with_the_quote() {
    let mut h = chat(DESKTOP, true);
    click(&mut h, "the plan");
    click(&mut h, "Quote");
    apply(&mut h, Update::Uploaded { room: ROOM.into(), file: FileChip { file: [7; 16], name: "map.png".into(), size: 9 } });
    click(&mut h, "Send");
    assert_eq!(asked(&mut h), [Command::Quote { room: ROOM.into(), quoted: 5, text: String::new(), files: vec![[7; 16]] }]);
    assert_eq!(h.state().quoting(ROOM), None);
}

#[test]
fn an_edit_and_a_quote_are_not_mixed() {
    let mut h = chat(DESKTOP, true);
    click(&mut h, "the plan");
    click(&mut h, "Quote");
    click(&mut h, "my note");
    click(&mut h, "Edit");
    assert_eq!(h.state().quoting(ROOM), None);
    click(&mut h, "the plan");
    click(&mut h, "Quote");
    assert!(h.query_by_label("Cancel editing").is_none());
    h.get_by_label("Message").type_text("yes");
    settle(&mut h);
    click(&mut h, "Send");
    assert_eq!(asked(&mut h), [Command::Quote { room: ROOM.into(), quoted: 5, text: "yes".into(), files: vec![] }]);
}

#[test]
fn a_message_deleted_while_it_is_being_quoted_is_not_quoted() {
    let mut h = chat(DESKTOP, true);
    click(&mut h, "the plan");
    click(&mut h, "Quote");
    typed(&mut h, "yes");
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![line(6, ME, "<p>my note</p>")] });
    let said = h.get_by_label("The message you were quoting was deleted, so your message quotes nothing now.");
    assert_eq!(said.accesskit_node().live(), Live::Polite);
    click(&mut h, "Send");
    assert_eq!(asked(&mut h), [Command::Post { room: ROOM.into(), text: "yes".into() }]);
}

#[test]
fn quoting_is_offered_only_where_it_works() {
    let mut h = chat(DESKTOP, false);
    for message in ["the plan", "my note"] {
        click(&mut h, message);
        h.get_by_label("Reply");
        assert!(h.query_by_label("Quote").is_none(), "{message:?} on a server without quote replies");
    }
}

#[test]
fn a_quote_reply_shows_what_it_quotes_and_leads_there() {
    let mut h = chat(DESKTOP, true);
    let shown = vec![line(5, BO, "<p>the plan</p>"), line(6, ME, "<p>one</p>"), line(7, ME, "<p>two</p>"), line(8, BO, "<p>three</p>")];
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown });
    let long = "word ".repeat(60);
    let quotes = vec![
        (6, quote(5, BO, Quoted::Text("the plan".into()))),
        (7, quote(5, BO, Quoted::Edited("<p>the <b>new</b> plan</p>".into()))),
        (8, quote(3, ME, Quoted::Text(long))),
    ];
    apply(&mut h, Update::Quotes { room: ROOM.into(), quotes });
    h.get_by_label("Quoting bo@example.org: the new plan");
    let cut = h.get_by_label_contains("Quoting ana@example.org: word word").accesskit_node().label().unwrap();
    assert!(cut.ends_with("...") && cut.len() < 200, "{cut:?}");

    // Enter on the quote goes to the quoted message.
    assert_eq!(h.get_by_label("Quoting bo@example.org: the plan").accesskit_node().role(), Role::Button);
    activate(&mut h, "Quoting bo@example.org: the plan");
    assert!(h.get_by_label("the plan").is_focused());

    // A quoted message that is not loaded is asked for.
    apply(&mut h, Update::Unloaded { room: ROOM.into(), ranges: vec![Unloaded { after: 0, before: 5 }] });
    asked(&mut h);
    h.get_by_label_contains("Quoting ana@example.org").click();
    settle(&mut h);
    assert_eq!(asked(&mut h), [Command::LoadAround { room: ROOM.into(), target: 3 }]);

    // A message without words has files.
    apply(&mut h, Update::Quotes { room: ROOM.into(), quotes: vec![(6, quote(5, BO, Quoted::Text(String::new())))] });
    h.get_by_label("Quoting bo@example.org: Message with attachments");

    // Once it is deleted, the quote says so and leads nowhere.
    apply(&mut h, Update::Quotes { room: ROOM.into(), quotes: vec![(6, quote(5, "", Quoted::Gone))] });
    assert_eq!(h.get_by_label("The quoted message was deleted.").accesskit_node().role(), Role::Label);
    assert!(h.query_by_label_contains("Quoting").is_none());
}

#[test]
fn quotes_do_not_outlast_the_sign_in() {
    let mut h = chat(DESKTOP, true);
    apply(&mut h, Update::Quotes { room: ROOM.into(), quotes: vec![(6, quote(5, BO, Quoted::Text("the plan".into())))] });
    click(&mut h, "the plan");
    click(&mut h, "Quote");
    apply(&mut h, Update::SignedOut);
    assert_eq!(h.state().quoting(ROOM), None);
    apply(&mut h, Update::SignedIn { email: BO.into(), rooms: vec![ROOM.into()] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![line(6, ME, "<p>my note</p>")] });
    assert!(h.query_by_label_contains("Quoting").is_none());
    click(&mut h, "my note");
    assert!(h.query_by_label("Quote").is_none(), "the next server has not offered it");
}
