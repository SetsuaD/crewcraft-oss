//! T317: the New room form, on a wide window and a phone, from the keyboard (rules 1, 2 and 4 of the Craft accessibility
//! standard): it is found where the rooms are, says how many people match, keeps what was typed and picked until the
//! room is made or the person cancels, and gives focus back.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role, Toggled};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// Signed in to a server that lets people make rooms, in `rooms`.
fn chat(size: [f32; 2], rooms: &[&str]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, signed_in(rooms));
    apply(&mut h, Update::CreateRoomsOffered(true));
    h.state_mut().take_actions();
    h
}

fn signed_in(rooms: &[&str]) -> Update {
    Update::SignedIn { email: "ana@example.org".into(), rooms: rooms.iter().map(|room| (*room).to_owned()).collect() }
}

fn people(query: &str, people: &[&str]) -> Update {
    Update::People {
        query: query.into(),
        found: Some(FoundPeople { people: people.iter().map(|person| (*person).to_owned()).collect(), more: false }),
    }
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

#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    tab_to(h, label);
    h.key_press(Key::Enter);
    settle(h);
}

fn type_text(h: &mut Harness<'_, Window>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    settle(h);
}

fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands =
        h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None });
    commands.filter(|command| matches!(command, Command::FindPeople { .. } | Command::CreateRoom { .. })).collect()
}

fn find(query: &str) -> Command {
    Command::FindPeople { query: query.into() }
}

fn name_field<'h>(h: &'h Harness<'_, Window>) -> egui_kittest::Node<'h> {
    h.get_by_role_and_label(Role::TextInput, "Room name")
}

#[test]
fn a_room_is_made_from_the_keyboard_and_opens() {
    for size in [DESKTOP, PHONE] {
        // The first room of someone who is in none.
        let mut h = chat(size, &[]);
        activate(&mut h, "New room");
        assert!(name_field(&h).is_focused());
        assert!(h.get_by_label("Create room").accesskit_node().is_disabled(), "it needs a name");
        assert_eq!(asked(&mut h), [find("")]);
        apply(&mut h, people("", &[BO, CY]));
        assert_eq!(h.get_by_label("2 people found.").accesskit_node().live(), Live::Polite);

        type_text(&mut h, "Summer plans");
        // Enter goes on to the people; it does not make a room nobody was picked for.
        h.key_press(Key::Enter);
        settle(&mut h);
        assert!(h.get_by_role_and_label(Role::TextInput, "Find people by email address").is_focused());
        type_text(&mut h, "c");
        type_text(&mut h, "y");
        assert_eq!(asked(&mut h), [find("c")], "one search at a time");
        apply(&mut h, people("c", &[CY]));
        assert_eq!(asked(&mut h), [find("cy")], "then the one for what is typed now");
        assert!(h.query_by_label(CY).is_none(), "an answer to an older search is not shown as this one's");
        apply(&mut h, people("cy", &[CY]));
        tab_to(&mut h, CY);
        h.key_press(Key::Space);
        settle(&mut h);
        assert_eq!(h.get_by_role_and_label(Role::CheckBox, CY).accesskit_node().toggled(), Some(Toggled::True));

        activate(&mut h, "Create room");
        assert_eq!(asked(&mut h), [Command::CreateRoom { name: "Summer plans".into(), people: vec![CY.into()] }]);
        assert!(h.get_by_label("Create room").accesskit_node().is_disabled(), "it is not made twice");
        apply(&mut h, Update::RoomMade { room: "summer-plans".into() });
        assert!(h.query_by_label("Create room").is_none());
        assert!(h.query_by_label("Message").is_some(), "the new room is open");
        assert_eq!(h.state().announcement(), Some("Made the room summer-plans."));
    }
}

#[test]
fn a_refusal_keeps_what_was_typed_and_picked() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, &["general"]);
        activate(&mut h, "New room");
        apply(&mut h, people("", &[BO, CY]));
        type_text(&mut h, "Plans");
        for person in [BO, CY] {
            h.get_by_role_and_label(Role::CheckBox, person).click();
            settle(&mut h);
        }
        activate(&mut h, "Create room");
        apply(&mut h, Update::RoomNotMade { reason: "bo@example.org cannot be put in a room any more.".into() });
        assert_eq!(h.get_by_label("bo@example.org cannot be put in a room any more.").accesskit_node().live(), Live::Polite);
        assert!(h.get_by_label("Create room").is_focused(), "waiting took focus from it");
        assert_eq!(name_field(&h).accesskit_node().value().as_deref(), Some("Plans"));

        // Taking one person out leaves the other, and focus stays in the form.
        activate(&mut h, "Remove bo@example.org");
        assert!(h.query_by_label("Remove bo@example.org").is_none());
        assert!(h.query_by_label("bo@example.org cannot be put in a room any more.").is_none(), "that was put right");
        assert!(h.get_by_role_and_label(Role::TextInput, "Find people by email address").is_focused());
        asked(&mut h);
        activate(&mut h, "Create room");
        assert_eq!(asked(&mut h), [Command::CreateRoom { name: "Plans".into(), people: vec![CY.into()] }]);
    }
}

#[test]
fn escape_or_cancel_forgets_the_form_and_goes_back_to_new_room() {
    for size in [DESKTOP, PHONE] {
        for by_key in [true, false] {
            let mut h = chat(size, &["general"]);
            activate(&mut h, "New room");
            apply(&mut h, people("", &[BO]));
            type_text(&mut h, "Plans");
            if by_key {
                h.key_press(Key::Escape);
                settle(&mut h);
            } else {
                activate(&mut h, "Cancel");
            }
            assert!(h.query_by_label("Create room").is_none());
            assert!(h.get_by_label("New room").is_focused());
            activate(&mut h, "New room");
            assert_eq!(name_field(&h).accesskit_node().value().as_deref().unwrap_or_default(), "");
        }
    }
}

#[test]
fn going_elsewhere_keeps_the_draft_and_a_room_made_meanwhile_does_not_interrupt() {
    let mut h = chat(DESKTOP, &["general"]);
    activate(&mut h, "New room");
    apply(&mut h, people("", &[BO]));
    type_text(&mut h, "Plans");
    // The room that was already open.
    h.get_by_role_and_label(Role::Button, "general").click();
    settle(&mut h);
    assert!(h.query_by_label("Create room").is_none() && h.query_by_label("Message").is_some());
    activate(&mut h, "New room");
    assert_eq!(name_field(&h).accesskit_node().value().as_deref(), Some("Plans"));
    apply(&mut h, people("", &[BO]));

    activate(&mut h, "Create room");
    h.get_by_label("Calendar").click();
    settle(&mut h);
    apply(&mut h, Update::RoomMade { room: "plans".into() });
    assert!(h.query_by_label("Message").is_none(), "the calendar stays");
    h.get_by_label("Chat").click();
    settle(&mut h);
    assert!(h.query_by_label("plans").is_some() && h.query_by_label("Create room").is_none());
}

#[test]
fn an_answer_to_a_cancelled_form_leaves_the_next_one_alone() {
    let mut h = chat(DESKTOP, &["general"]);
    for (name, made) in [("First", true), ("Second", false)] {
        activate(&mut h, "New room");
        type_text(&mut h, name);
        activate(&mut h, "Create room");
        activate(&mut h, "Cancel");
        activate(&mut h, "New room");
        type_text(&mut h, "Third");
        activate(&mut h, "Create room");
        apply(&mut h, if made { Update::RoomMade { room: "first".into() } } else { Update::RoomNotMade { reason: "Not that one.".into() } });
        assert_eq!(name_field(&h).accesskit_node().value().as_deref(), Some("Third"));
        assert!(h.get_by_label("Create room").accesskit_node().is_disabled(), "Third is still being made");
        apply(&mut h, Update::RoomNotMade { reason: "Not this one.".into() });
        assert!(!h.get_by_label("Create room").accesskit_node().is_disabled());
        activate(&mut h, "Cancel");
    }
    assert!(h.query_by_label("first").is_some());
}

#[test]
fn a_room_that_may_have_been_made_is_said_when_the_person_comes_back_to_the_form() {
    let mut h = chat(DESKTOP, &["general"]);
    activate(&mut h, "New room");
    type_text(&mut h, "Plans");
    activate(&mut h, "Create room");
    h.get_by_label("Calendar").click();
    settle(&mut h);
    apply(&mut h, Update::RoomNotMade { reason: "Look for the room first.".into() });
    apply(&mut h, Update::CreateRoomsOffered(true));
    apply(&mut h, signed_in(&["general"]));
    h.get_by_label("Chat").click();
    settle(&mut h);
    activate(&mut h, "New room");
    assert!(h.query_by_label("Look for the room first.").is_some());
}

#[test]
fn an_answer_that_comes_after_signing_out_is_not_shown_to_the_next_person() {
    let mut h = chat(DESKTOP, &["general"]);
    activate(&mut h, "New room");
    type_text(&mut h, "Plans");
    activate(&mut h, "Create room");
    apply(&mut h, Update::SignedOut);
    apply(&mut h, Update::RoomNotMade { reason: "Look for the room first.".into() });
    apply(&mut h, Update::CreateRoomsOffered(true));
    apply(&mut h, signed_in(&["general"]));
    activate(&mut h, "New room");
    assert!(h.query_by_label("Look for the room first.").is_none());
}

#[test]
fn a_form_used_after_the_window_changed_layout_still_opens_its_room() {
    let mut h = chat(PHONE, &["general"]);
    h.get_by_label("Account").click();
    settle(&mut h);
    h.set_size(DESKTOP.into());
    settle(&mut h);
    activate(&mut h, "New room");
    type_text(&mut h, "Plans");
    activate(&mut h, "Create room");
    apply(&mut h, Update::RoomMade { room: "plans".into() });
    assert_eq!(h.state().selected_room(), Some("plans"));
}

#[test]
fn a_lost_connection_leaves_the_form_ready_to_use_again() {
    let mut h = chat(DESKTOP, &["general"]);
    activate(&mut h, "New room");
    type_text(&mut h, "Plans");
    activate(&mut h, "Create room");
    asked(&mut h);
    // The search was never answered either.
    apply(&mut h, Update::RoomNotMade { reason: "The connection was lost.".into() });
    apply(&mut h, signed_in(&["general"]));
    apply(&mut h, Update::CreateRoomsOffered(true));
    assert_eq!(asked(&mut h), [find("")], "it looks for people again");
    assert_eq!(name_field(&h).accesskit_node().value().as_deref(), Some("Plans"));
    assert!(!h.get_by_label("Create room").accesskit_node().is_disabled());

    // Another person at this device starts with nothing.
    apply(&mut h, Update::SignedOut);
    apply(&mut h, signed_in(&["general"]));
    assert!(h.query_by_label("New room").is_none(), "this server did not offer it");
    apply(&mut h, Update::CreateRoomsOffered(true));
    activate(&mut h, "New room");
    assert_eq!(name_field(&h).accesskit_node().value().as_deref().unwrap_or_default(), "");
}

#[test]
fn a_room_someone_else_added_the_person_to_is_said_and_leaves_focus_where_it_is() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, &["general", "plans"]);
        tab_to(&mut h, "plans");
        apply(&mut h, Update::RoomsAdded { rooms: vec!["alpha".into()] });
        assert!(h.query_by_label("alpha").is_some());
        assert!(h.get_by_label("plans").is_focused(), "a room listed above it does not take its focus");
        // Its first message does not take the place of that news; later ones are said as usual.
        apply(&mut h, Update::Unread { room: "alpha".into(), unread: 1 });
        assert_eq!(h.state().announcement(), Some("You were added to alpha."));
        apply(&mut h, Update::Unread { room: "alpha".into(), unread: 2 });
        assert_eq!(h.state().announcement(), Some("New messages in alpha: 2 unread"));
        h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
        settle(&mut h);
        assert!(h.get_by_role_and_label(Role::Button, "general").is_focused());
    }
}
