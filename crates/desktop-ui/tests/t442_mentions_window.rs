//! T442: while someone writes a mention the window offers the people it may name, driven headless through egui's
//! accessibility tree and from the keyboard. What it puts in names exactly that person, and the box keeps the text cursor.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::{Event, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const ROOM: &str = "general";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const PEOPLE: [&str; 6] = [ME, "bo.berg@example.org", "bo@example.com", "bo@example.org", "cy@example.org", "dee.bond@example.org"];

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

/// What the window asked for, apart from reading and syncing rooms.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::Room(Command::Read { .. } | Command::Sync { .. }) => None,
        Action::Room(command) => Some(command),
        _ => None,
    });
    commands.collect()
}

fn members(people: &[&str], more: bool) -> Update {
    let people = people.iter().map(|person| ((*person).to_owned(), MemberRole::Member)).collect();
    Update::Mentionable { room: ROOM.into(), members: Members { mine: MemberRole::Member, changes: Changes::Any, more, people } }
}

/// Ana in `general`, where Cy wrote something, with the message box focused.
fn chat(size: [f32; 2], offered: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MentionsOffered(offered));
    apply(&mut h, Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into()] });
    let line = Line { cursor: 5, author: "cy@example.org".into(), html: "<p>the plan</p>".into(), edited: false };
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    if size == PHONE {
        h.state_mut().open_notified(ROOM);
        settle(&mut h);
    }
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Message").focus();
    settle(&mut h);
    h.state_mut().take_actions();
    h
}

fn ask() -> Command {
    Command::ListMentionable { room: ROOM.into() }
}

fn post(text: &str) -> Command {
    Command::Post { room: ROOM.into(), text: text.into() }
}

fn box_focused(h: &Harness<'_, Window>, label: &str) -> bool {
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, label).is_focused()
}

fn written(h: &Harness<'_, Window>, label: &str) -> String {
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, label).value().unwrap_or_default()
}

/// The people offered, in order.
fn offered(h: &Harness<'_, Window>) -> Vec<String> {
    let buttons = h.query_all_by_role(egui::accesskit::Role::Button).filter_map(|node| node.accesskit_node().label());
    buttons.filter(|label| label.contains("@example.") || label.starts_with("everyone")).collect()
}

#[test]
fn enter_puts_in_the_first_and_then_sends() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        typed(&mut h, "hi @");
        assert_eq!(asked(&mut h), [ask()], "{size:?}");
        assert!(offered(&h).is_empty(), "nobody is known yet");
        apply(&mut h, members(&PEOPLE, false));
        assert_eq!(offered(&h).last().unwrap(), "everyone (6 people)", "{size:?}");
        assert!(!offered(&h).contains(&ME.to_owned()));
        typed(&mut h, "c");
        assert_eq!(offered(&h), ["cy@example.org"]);
        press(&mut h, Key::Enter);
        assert_eq!((written(&h, "Message").as_str(), box_focused(&h, "Message")), ("hi @cy ", true), "{size:?}");
        assert!(offered(&h).is_empty() && asked(&mut h).is_empty(), "asked once, and nothing was sent");
        typed(&mut h, "and all");
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [post("hi @cy and all")], "{size:?}");
    }
}

#[test]
fn what_is_put_in_names_only_that_person() {
    let mut h = chat(DESKTOP, true);
    typed(&mut h, "@b");
    apply(&mut h, members(&PEOPLE, false));
    // Whose address starts with it comes before whose name has it further on.
    assert_eq!(offered(&h), ["bo.berg@example.org", "bo@example.com", "bo@example.org", "dee.bond@example.org"]);
    let node = h.get_by_label("4 matches. Enter takes the first; Up or Down goes to them.").accesskit_node();
    assert_eq!(node.live(), egui::accesskit::Live::Polite);
    // Two people are called bo, so theirs is the whole address.
    click(&mut h, "bo@example.org");
    assert_eq!((written(&h, "Message").as_str(), box_focused(&h, "Message")), ("@bo@example.org ", true));
    typed(&mut h, "@dee");
    press(&mut h, Key::Enter);
    assert_eq!(written(&h, "Message"), "@bo@example.org @dee.bond ");

    // In a room too big to list, others may have the short name.
    let mut h = chat(DESKTOP, true);
    typed(&mut h, "@cy");
    apply(&mut h, members(&PEOPLE, true));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "cy@example.org").click();
    settle(&mut h);
    assert_eq!(written(&h, "Message"), "@cy@example.org ");
    typed(&mut h, "@ev");
    assert_eq!(offered(&h), ["everyone in the room"]);
}

#[test]
fn a_whole_name_is_sent_by_enter_as_ever() {
    for text in ["@cy", "@everyone", "@cy@example.org", "mail cy@example.org", "@nobody"] {
        let mut h = chat(DESKTOP, true);
        typed(&mut h, "@");
        apply(&mut h, members(&PEOPLE, false));
        press(&mut h, Key::Backspace);
        asked(&mut h);
        typed(&mut h, text);
        asked(&mut h);
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [post(text)]);
    }
}

#[test]
fn the_arrow_keys_go_to_the_people_and_escape_puts_them_away() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        typed(&mut h, "ask @b today");
        for _ in 0.." today".len() {
            press(&mut h, Key::ArrowLeft);
        }
        apply(&mut h, members(&PEOPLE, false));
        press(&mut h, Key::ArrowUp);
        assert!(h.get_by_label("bo.berg@example.org").is_focused(), "{size:?}");
        press(&mut h, Key::Escape);
        assert!(offered(&h).is_empty() && box_focused(&h, "Message"), "{size:?}");
        // They stay away for this mention; another one brings them back.
        typed(&mut h, "o");
        assert!(offered(&h).is_empty() && written(&h, "Message") == "ask @bo today", "{size:?}");
        typed(&mut h, " @d");
        assert_eq!(offered(&h), ["dee.bond@example.org"], "{size:?}");
        press(&mut h, Key::ArrowDown);
        press(&mut h, Key::Enter);
        assert!(box_focused(&h, "Message"), "{size:?}");
        // The text cursor is after what was put in, and the space that was there is not doubled.
        typed(&mut h, "or not");
        assert_eq!(written(&h, "Message"), "ask @bo @dee.bond or nottoday", "{size:?}");
    }
}

#[test]
fn a_reply_in_a_thread_can_mention_someone_too() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        click(&mut h, "the plan");
        click(&mut h, "Reply");
        h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Reply in thread").focus();
        settle(&mut h);
        typed(&mut h, "@c");
        apply(&mut h, members(&PEOPLE, false));
        assert_eq!(offered(&h), ["cy@example.org"], "{size:?}");
        press(&mut h, Key::Enter);
        assert_eq!((written(&h, "Reply in thread").as_str(), box_focused(&h, "Reply in thread")), ("@cy ", true), "{size:?}");
        assert_eq!(written(&h, "Message"), "", "{size:?}");
    }
}

#[test]
fn a_server_without_it_offers_nobody() {
    let mut h = chat(DESKTOP, false);
    typed(&mut h, "@c");
    apply(&mut h, members(&PEOPLE, false));
    assert!(offered(&h).is_empty() && asked(&mut h).is_empty());
}
