//! T495 in the window: a moderator lists the server's rooms and reads one, by keyboard too, and nothing of it stays; everybody
//! is told that moderators can; and nobody else has the way in.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::look_into::{Ask, Page, RoomPlace, SomeMessage, SomeRoom};
use crewcraft_client_core::reports::Reports;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

type Harnessed = Harness<'static, Window>;

/// Ana's window. She is a moderator.
fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::LookIntoOffered(true));
    h.state_mut().apply(Update::Reports(Some(Reports::default())));
    h.run();
    h
}

fn sent(h: &mut Harnessed) -> Vec<Ask> {
    let asks = |action| if let Action::Room(Command::LookInto(ask)) = action { Some(ask) } else { None };
    h.state_mut().take_actions().into_iter().filter_map(asks).collect()
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn answer(h: &mut Harnessed, ask: &Ask, answer: Result<(Page, bool), &str>) {
    h.state_mut().apply(Update::Looked { ask: ask.clone(), answer: answer.map_err(str::to_owned) });
    h.run();
}

fn room(slug: &str, name: &str, people: &[&str]) -> SomeRoom {
    let place = RoomPlace { last_ms: 0, room: slug.into() };
    SomeRoom { place, name: name.into(), archive: false, members: 3, people: people.iter().map(|person| (*person).to_owned()).collect() }
}

fn messages(cursors: std::ops::Range<u64>) -> Page {
    let message = |cursor| SomeMessage { cursor, sent_ms: 0, author: BO.into(), text: format!("Words {cursor}") };
    Page::Messages(cursors.rev().map(message).collect())
}

/// Opens the dialog and lists a room "Plans" and a direct message.
fn listed(h: &mut Harnessed) {
    if h.query_by_label("Reports").is_none() {
        press(h, "Account");
    }
    press(h, "Reports");
    press(h, "Look into any room");
    assert!(sent(h).is_empty(), "each list is in the audit log, so it waits for the button");
    press(h, "List rooms");
    let all = Ask::Rooms { words: String::new(), after: None };
    assert_eq!(sent(h), std::slice::from_ref(&all));
    answer(h, &all, Ok((Page::Rooms(vec![room("d", "", &[BO, CY]), room("plans", "Plans", &[])]), false)));
}

const DIRECT: &str = "Direct message of bo@example.org and cy@example.org";

#[test]
fn a_room_is_found_and_read() {
    for size in [[1100.0, 800.0], [390.0, 700.0]] {
        let mut h = window(size);
        listed(&mut h);
        assert!(h.query_by_label("2 rooms, those with the newest messages first.").is_some() && h.query_by_label("Plans, 3 people").is_some());
        assert!(h.get_by_label(DIRECT).rect().height() >= 44.0);
        press(&mut h, DIRECT);
        let newest = Ask::Messages { room: "d".into(), before: 0 };
        assert_eq!(sent(&mut h), std::slice::from_ref(&newest));
        answer(&mut h, &newest, Ok((messages(40..60), true)));
        assert!(h.get_by_label("Words 59").accesskit_node().is_focused(), "it starts at the newest");
        h.run_steps(20);
        let inside = |h: &Harnessed, label: &str| {
            // The dialog has the name of its heading.
            let heading = h.get_all_by_role(Role::Label).find(|node| node.accesskit_node().value().as_deref() == Some(DIRECT)).unwrap();
            let (top, bottom) = (heading.rect().bottom(), h.get_by_label("Done").rect().top());
            let text = h.get_by_label(label).rect();
            top <= text.top() && text.bottom() <= bottom
        };
        assert!(inside(&h, "Words 59"));

        h.get_by_label("Show older messages").focus();
        h.run();
        h.key_press(Key::Enter);
        h.run();
        let older = Ask::Messages { room: "d".into(), before: 40 };
        assert_eq!(sent(&mut h), std::slice::from_ref(&older));
        answer(&mut h, &older, Ok((messages(30..40), false)));
        h.run_steps(20);
        assert!(h.query_by_label("30 messages.").is_some() && h.query_by_label("Show older messages").is_none());
        assert!(inside(&h, "Words 40") && h.get_by_label("Words 40").accesskit_node().is_focused(), "the place is kept");
        assert!(h.get_by_label("Words 39").rect().bottom() <= h.get_by_label("Words 40").rect().top());

        // Esc goes back to the room in the list, and then closes it.
        h.key_press(Key::Escape);
        h.run();
        assert!(h.query_by_label("Words 40").is_none() && h.get_by_label(DIRECT).accesskit_node().is_focused());
        h.key_press(Key::Escape);
        h.run();
        assert!(h.query_by_label("Look into any room").is_none());
        assert!(h.get_by_label("Reports").accesskit_node().is_focused());
    }
}

#[test]
fn the_list_goes_on_and_is_searched_by_words() {
    let mut h = window([1100.0, 800.0]);
    listed(&mut h);
    h.get_by_label("Part of a room's name, or of a person's address (optional)").focus();
    h.run();
    h.get_by_label("Part of a room's name, or of a person's address (optional)").type_text(" pla ");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let ask = Ask::Rooms { words: "pla".into(), after: None };
    assert_eq!(sent(&mut h), std::slice::from_ref(&ask));
    answer(&mut h, &ask, Ok((Page::Rooms(vec![room("plans", "Plans", &[])]), true)));
    assert!(h.query_by_label(DIRECT).is_none());
    press(&mut h, "Show more rooms");
    let more = Ask::Rooms { words: "pla".into(), after: Some(RoomPlace { last_ms: 0, room: "plans".into() }) };
    assert_eq!(sent(&mut h), std::slice::from_ref(&more));
    answer(&mut h, &more, Err("Not now."));
    assert!(h.query_by_label("Not now.").is_some() && h.query_by_label("Plans, 3 people").is_some());
    press(&mut h, "Show more rooms");
    answer(&mut h, &more, Ok((Page::Rooms(vec![room("z", "Playground", &[])]), false)));
    assert!(h.query_by_label("Plans, 3 people").is_some() && h.get_by_label("Playground, 3 people").accesskit_node().is_focused());

    // The page of a room that the person left is not shown in the next one.
    press(&mut h, "Plans, 3 people");
    let newest = |room: &str| Ask::Messages { room: room.into(), before: 0 };
    answer(&mut h, &newest("plans"), Ok((messages(5..6), true)));
    press(&mut h, "Show older messages");
    press(&mut h, "Back to the rooms");
    press(&mut h, "Playground, 3 people");
    answer(&mut h, &Ask::Messages { room: "plans".into(), before: 5 }, Ok((messages(1..3), false)));
    assert!(h.query_by_label("Words 2").is_none());
    answer(&mut h, &newest("z"), Ok((messages(8..9), false)));
    assert!(h.query_by_label("Playground").is_some() && h.query_by_label("Words 8").is_some());
    press(&mut h, "Back to the rooms");

    // Nor is what comes after they closed it, the next time.
    press(&mut h, "Plans, 3 people");
    press(&mut h, "Done");
    answer(&mut h, &Ask::Messages { room: "plans".into(), before: 0 }, Ok((messages(1..3), false)));
    press(&mut h, "Reports");
    press(&mut h, "Look into any room");
    assert!(h.query_by_label("Words 2").is_none() && h.query_by_label("Plans, 3 people").is_none());
}

#[test]
fn only_a_moderator_has_it() {
    let mut h = window([1100.0, 800.0]);
    let by_keyboard = |h: &mut Harnessed| {
        h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
        h.run();
        h.get_by_label("Room, person or command").type_text("as a moderator");
        h.run();
        h.key_press(Key::Enter);
        h.run();
        h.query_by_label("List rooms").is_some()
    };
    assert!(by_keyboard(&mut h));
    // No moderator any more: what they read goes too.
    h.state_mut().apply(Update::Reports(None));
    h.run();
    assert!(h.query_by_label("List rooms").is_none());
    assert!(!by_keyboard(&mut h));
}

#[test]
fn everybody_is_told_that_moderators_can_read() {
    let mut h = window([1100.0, 800.0]);
    h.state_mut().apply(Update::Reports(None));
    h.state_mut().apply(Update::MembersOffered(true));
    h.run();
    press(&mut h, "Members");
    let mut told = |people: &[&str]| {
        let people = people.iter().map(|person| ((*person).to_owned(), MemberRole::Owner)).collect();
        let members = Members { mine: MemberRole::Owner, changes: Changes::Fixed, more: false, people };
        h.state_mut().apply(Update::Members { room: "general".into(), members });
        h.run();
        h.query_by_label_contains("Moderators of this server can read this conversation.").is_some()
    };
    assert!(told(&[ANA, BO]));
    assert!(!told(&[ANA]), "nobody reads somebody's own notes");
}

/// T554: also of a service that can, where it can: never in a direct message.
#[test]
fn everybody_is_told_that_a_service_can_read() {
    let mut h = window([1100.0, 800.0]);
    h.state_mut().apply(Update::MembersOffered(true));
    h.run();
    press(&mut h, "Members");
    let mut told = |looks: bool, changes: Changes| {
        let people = [ANA, BO].iter().map(|person| ((*person).to_owned(), MemberRole::Owner)).collect();
        h.state_mut().apply(Update::ServiceLooks(looks));
        h.state_mut().apply(Update::Members { room: "general".into(), members: Members { mine: MemberRole::Owner, changes, more: false, people } });
        h.run();
        h.query_by_label_contains("A service of this server can also read this room").is_some()
    };
    assert!(told(true, Changes::Any));
    assert!(!told(false, Changes::Any));
    assert!(!told(true, Changes::Fixed), "a direct message");
}
