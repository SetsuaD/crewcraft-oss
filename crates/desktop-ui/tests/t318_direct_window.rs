//! T318: the Direct message form and the names of direct messages, on a wide window and a phone, from the keyboard
//! (rules 1, 2 and 4 of the Craft accessibility standard): the person reads whom they are writing to, never the short
//! name the server made up.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::room_view::{RoomSetting, RoomSettings};
use crewcraft_desktop_ui::{Action, SearchResult, Update, Window, fonts};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_ui_model::Command;
use egui::Key;
use egui::accesskit::{Live, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const WITH_BO: &str = "ana.bo.0123456789abcdef";
const NOTES: &str = "Notes (only you)";
const FIND: &str = "Find people by email address";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn directs(labels: &[(&str, &str)]) -> Update {
    let labels: BTreeMap<String, String> = labels.iter().map(|(room, label)| ((*room).to_owned(), (*label).to_owned())).collect();
    Update::Directs { offered: true, labels }
}

fn signed_in(rooms: &[&str]) -> Update {
    Update::SignedIn { email: "ana@example.org".into(), rooms: rooms.iter().map(|room| (*room).to_owned()).collect() }
}

/// Signed in, in `rooms`, of which `labels` are direct messages: in the order the worker says it.
fn chat(size: [f32; 2], rooms: &[&str], labels: &[(&str, &str)]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::CreateRoomsOffered(true));
    apply(&mut h, directs(labels));
    apply(&mut h, signed_in(rooms));
    h.state_mut().take_actions();
    h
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
    commands.filter(|command| matches!(command, Command::OpenDirect { .. } | Command::CreateRoom { .. } | Command::SetRoomSetting { .. })).collect()
}

fn open(person: &str) -> Command {
    Command::OpenDirect { person: person.into() }
}

/// The room is open, and its conversation shows.
#[track_caller]
fn assert_open(h: &Harness<'_, Window>, room: &str) {
    assert_eq!(h.state().selected_room(), Some(room));
    assert!(h.query_by_label("Message").is_some(), "its conversation shows");
}

#[test]
fn a_direct_message_is_opened_from_the_keyboard_and_named_by_the_other_person() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, &[], &[]);
        activate(&mut h, "Direct message");
        assert!(h.get_by_role_and_label(Role::TextInput, FIND).is_focused());
        apply(&mut h, people("", &[BO, CY]));
        assert_eq!(h.get_by_label("2 people found.").accesskit_node().live(), Live::Polite);
        // Enter in the search writes to nobody.
        h.key_press(Key::Enter);
        settle(&mut h);
        assert_eq!(asked(&mut h), []);
        assert!(h.get_by_role_and_label(Role::TextInput, FIND).is_focused());
        activate(&mut h, BO);
        assert_eq!(asked(&mut h), [open(BO)]);
        assert!(h.get_by_label(CY).accesskit_node().is_disabled(), "one at a time");
        assert_eq!(h.get_by_label("Opening...").accesskit_node().live(), Live::Polite);

        apply(&mut h, directs(&[(WITH_BO, BO)]));
        apply(&mut h, Update::DirectOpened { room: WITH_BO.into() });
        assert_open(&h, WITH_BO);
        assert_eq!(h.state().announcement(), Some("Opened bo@example.org."));
        assert!(h.query_by_role_and_label(Role::Label, BO).is_some(), "the conversation is headed by the person");
        assert!(h.query_all_by_label_contains(WITH_BO).next().is_none());
    }
}

/// T552: a service people may write to is found with them, and says what it is; it is not one of those to put in a room.
#[test]
fn a_service_is_written_to_like_a_person_and_offered_for_no_room() {
    const HELPER: &str = "service:helper";
    let mut h = chat(DESKTOP, &["general"], &[]);
    activate(&mut h, "Direct message");
    apply(&mut h, people("", &[BO, HELPER]));
    activate(&mut h, "helper (service)");
    assert_eq!(asked(&mut h), [open(HELPER)]);
    activate(&mut h, "Cancel");
    activate(&mut h, "New room");
    apply(&mut h, people("", &[BO, HELPER]));
    assert!(h.query_by_label("1 person found.").is_some());
    assert!(h.query_by_role_and_label(Role::CheckBox, BO).is_some());
    assert!(h.query_all_by_label_contains("helper").next().is_none());
}

#[test]
fn notes_are_opened_without_looking_for_anyone() {
    let mut h = chat(DESKTOP, &["general"], &[]);
    activate(&mut h, "Direct message");
    activate(&mut h, NOTES);
    assert_eq!(asked(&mut h), [open("")]);
}

#[test]
fn a_refusal_keeps_what_was_typed_and_goes_back_to_the_search() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, &["general"], &[]);
        activate(&mut h, "Direct message");
        apply(&mut h, people("", &[BO]));
        type_text(&mut h, "bo");
        apply(&mut h, people("bo", &[BO]));
        activate(&mut h, BO);
        apply(&mut h, Update::DirectNotOpened { reason: "bo@example.org cannot use this server any more.".into() });
        assert_eq!(h.get_by_label("bo@example.org cannot use this server any more.").accesskit_node().live(), Live::Polite);
        let find = h.get_by_role_and_label(Role::TextInput, FIND);
        assert!(find.is_focused());
        assert_eq!(find.accesskit_node().value().as_deref(), Some("bo"));
        assert!(!h.get_by_role_and_label(Role::Button, BO).accesskit_node().is_disabled());
    }
}

#[test]
fn coming_back_after_a_refusal_starts_in_the_search_without_the_old_reason() {
    let mut h = chat(DESKTOP, &["general"], &[]);
    activate(&mut h, "Direct message");
    apply(&mut h, people("", &[BO]));
    activate(&mut h, BO);
    apply(&mut h, Update::DirectNotOpened { reason: "Not today.".into() });
    h.get_by_role_and_label(Role::Button, "general").click();
    settle(&mut h);
    activate(&mut h, "Direct message");
    assert!(h.get_by_role_and_label(Role::TextInput, FIND).is_focused());
    assert!(h.query_by_label("Not today.").is_none());
}

#[test]
fn escape_or_cancel_goes_back_to_the_button_and_an_answer_to_it_opens_nothing() {
    for size in [DESKTOP, PHONE] {
        for by_key in [true, false] {
            let mut h = chat(size, &["general"], &[]);
            activate(&mut h, "Direct message");
            apply(&mut h, people("", &[BO]));
            activate(&mut h, BO);
            if by_key {
                h.key_press(Key::Escape);
                settle(&mut h);
            } else {
                activate(&mut h, "Cancel");
            }
            assert!(h.query_by_label(FIND).is_none());
            assert!(h.get_by_label("Direct message").is_focused());
            // A second try is still waiting when the answer to the first comes.
            activate(&mut h, "Direct message");
            apply(&mut h, people("", &[BO, CY]));
            activate(&mut h, CY);
            apply(&mut h, directs(&[(WITH_BO, BO)]));
            apply(&mut h, Update::DirectOpened { room: WITH_BO.into() });
            assert_ne!(h.state().selected_room(), Some(WITH_BO));
            assert_eq!(h.state().announcement(), Some("bo@example.org is in your room list."));
            assert!(h.get_by_role_and_label(Role::Button, CY).accesskit_node().is_disabled(), "still waiting");
        }
    }
}

#[test]
fn the_two_forms_do_not_touch_each_other() {
    let mut h = chat(DESKTOP, &["general"], &[]);
    activate(&mut h, "New room");
    apply(&mut h, people("", &[BO, CY]));
    type_text(&mut h, "Plans");
    h.get_by_role_and_label(Role::CheckBox, CY).click();
    settle(&mut h);
    activate(&mut h, "Direct message");
    assert!(h.query_by_label("Create room").is_none(), "one form at a time");
    apply(&mut h, people("", &[BO, CY]));
    activate(&mut h, BO);
    apply(&mut h, Update::DirectNotOpened { reason: "Not today.".into() });
    activate(&mut h, "New room");
    apply(&mut h, people("", &[BO, CY]));
    assert!(h.query_by_label("Not today.").is_none());
    assert!(!h.get_by_label("Create room").accesskit_node().is_disabled(), "it waits for nothing");
    asked(&mut h);
    activate(&mut h, "Create room");
    assert_eq!(asked(&mut h), [Command::CreateRoom { name: "Plans".into(), people: vec![CY.into()] }]);
}

#[test]
fn the_name_is_kept_when_the_connection_comes_back() {
    let mut h = chat(DESKTOP, &["apples", WITH_BO], &[(WITH_BO, BO)]);
    assert_eq!(h.state().selected_room(), Some("apples"), "first by what is shown, not by short name");
    // The worker says it again only when it changed.
    apply(&mut h, signed_in(&["apples", WITH_BO]));
    assert!(h.query_all_by_label_contains(WITH_BO).next().is_none());
    assert!(h.query_all_by_label_contains(BO).next().is_some());

    // Another person at this device does not read it.
    apply(&mut h, Update::SignedOut);
    apply(&mut h, signed_in(&["apples", WITH_BO]));
    assert!(h.query_all_by_label_contains(BO).next().is_none());
}

#[test]
fn a_message_from_someone_new_is_announced_by_who_wrote_it() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, &["general", "plans"], &[]);
        tab_to(&mut h, "plans");
        apply(&mut h, directs(&[(WITH_BO, BO)]));
        apply(&mut h, Update::RoomsAdded { rooms: vec![WITH_BO.into()] });
        assert_eq!(h.state().announcement(), Some("bo@example.org is in your room list now."));
        assert!(h.get_by_label("plans").is_focused());
        apply(&mut h, Update::Unread { room: WITH_BO.into(), unread: 1 });
        assert_eq!(h.state().announcement(), Some("New messages in bo@example.org: 1 unread"));
    }
}

#[test]
fn opening_a_hidden_direct_message_shows_it_again_with_focus_on_something_there() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, &["general", WITH_BO], &[(WITH_BO, BO)]);
        apply(&mut h, Update::RoomSettings { room: WITH_BO.into(), settings: RoomSettings { hidden: true, ..RoomSettings::default() } });
        h.state_mut().take_actions();
        activate(&mut h, "Direct message");
        apply(&mut h, people("", &[BO]));
        activate(&mut h, BO);
        asked(&mut h);
        apply(&mut h, Update::DirectOpened { room: WITH_BO.into() });
        assert_eq!(asked(&mut h), [Command::SetRoomSetting { room: WITH_BO.into(), setting: RoomSetting::Hidden, on: false }]);
        assert_open(&h, WITH_BO);
        // From where focus is, the keyboard reaches the message box.
        tab_to(&mut h, "Message");
    }
}

#[test]
fn a_hidden_direct_message_that_opens_behind_another_area_is_in_the_list_as_said() {
    let mut h = chat(DESKTOP, &["general", WITH_BO], &[(WITH_BO, BO)]);
    apply(&mut h, Update::RoomSettings { room: WITH_BO.into(), settings: RoomSettings { hidden: true, ..RoomSettings::default() } });
    for cancelled in [true, false] {
        activate(&mut h, "Direct message");
        apply(&mut h, people("", &[BO]));
        activate(&mut h, BO);
        if cancelled {
            activate(&mut h, "Cancel");
        } else {
            h.get_by_label("Calendar").click();
            settle(&mut h);
        }
        asked(&mut h);
        apply(&mut h, Update::DirectOpened { room: WITH_BO.into() });
        assert_eq!(asked(&mut h).is_empty(), cancelled, "only one they still wanted is shown again");
        assert_eq!(h.state().announcement() == Some("bo@example.org is in your room list."), !cancelled);
    }
}

#[test]
fn a_message_found_by_a_search_says_who_the_conversation_is_with() {
    let mut h = chat(DESKTOP, &["general", WITH_BO], &[(WITH_BO, BO)]);
    let result = SearchResult { room: WITH_BO.into(), cursor: 1, author: "ana@example.org".into(), snippet: "lunch".into() };
    apply(&mut h, Update::SearchResults { query: "lunch".into(), results: vec![result] });
    assert!(h.query_by_label("ana@example.org in bo@example.org: lunch").is_some());
}

#[test]
fn a_meeting_is_scheduled_with_the_room_named_by_the_other_person() {
    let mut h = chat(DESKTOP, &["general", WITH_BO], &[(WITH_BO, BO)]);
    h.get_by_label("Calendar").click();
    settle(&mut h);
    apply(&mut h, Update::Meetings { from_ms: 0, to_ms: 1, now_ms: 1_800_000_000_000, meetings: Vec::new(), more: false });
    activate(&mut h, "Schedule a meeting");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Room").accesskit_node().value().as_deref(), Some(BO));
    tab_to(&mut h, "Title");
    type_text(&mut h, "Catch up");
    h.state_mut().take_actions();
    activate(&mut h, "Save");
    let saved =
        h.state_mut().take_actions().into_iter().any(|action| matches!(action, Action::Room(Command::SaveMeeting { room, .. }) if room == WITH_BO));
    assert!(saved, "the server is told the room, not its label");
}

#[test]
fn a_long_address_leaves_the_call_buttons_on_a_phone() {
    let long = format!("{}@example.org", "a".repeat(60));
    let mut h = chat(PHONE, &[WITH_BO], &[(WITH_BO, &long)]);
    h.get_by_role_and_label(Role::Button, &long).click();
    settle(&mut h);
    // On a phone the call buttons are among the room's options (T427).
    h.get_by_label("Options").click();
    settle(&mut h);
    for button in ["Options", "Video call", "Call"] {
        let rect = h.get_by_label(button).rect();
        assert!(rect.left() >= 0.0 && rect.right() <= PHONE[0], "{button} is on the screen: {rect:?}");
    }
}

#[test]
fn a_server_without_direct_messages_shows_no_button() {
    let mut h = chat(DESKTOP, &["general"], &[]);
    activate(&mut h, "Direct message");
    apply(&mut h, Update::Directs { offered: false, labels: BTreeMap::new() });
    assert!(h.query_by_label("Direct message").is_none() && h.query_by_label(FIND).is_none());
}

/// Nobody could answer a call in one's own notes, or in a direct message with a service.
#[test]
fn a_call_is_offered_only_where_somebody_could_answer() {
    for (label, offered) in [(BO, true), (NOTES, false), ("service:helper", false)] {
        let mut h = chat(DESKTOP, &["one"], &[("one", label)]);
        assert_eq!(h.query_by_role_and_label(Role::Button, "Call").is_some(), offered, "{label}");
        h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::K);
        settle(&mut h);
        type_text(&mut h, "video call");
        assert_eq!(h.query_all_by_label_contains("Start a video call").next().is_some(), offered, "{label}");
    }
}
