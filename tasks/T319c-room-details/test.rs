//! T319c: a room's name and topic in the window, on a wide window and a phone, from the keyboard (rules 1, 2 and 4 of
//! the Craft accessibility standard): rooms are shown by the name people gave them and no two read the same, the topic
//! is under the room's heading, and an admin or an owner changes both in the Members pane and hears what became of it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::room_details::Detail;
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";

use MemberRole::{Admin, Member, Owner};

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// What the server lists: each room with its name and its topic.
fn details(offered: bool, rooms: &[(&str, &str, &str)]) -> Update {
    let details: BTreeMap<String, (String, String)> =
        rooms.iter().map(|(room, name, topic)| ((*room).to_owned(), ((*name).to_owned(), (*topic).to_owned()))).collect();
    Update::RoomDetails { offered, details }
}

/// Ana, signed in to a server that names rooms, in `general` (called General chat) and `plans` (called Plans).
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MembersOffered(true));
    apply(&mut h, details(true, &[(ROOM, "General chat", ""), ("plans", "Plans", "")]));
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), "plans".into()] });
    h.state_mut().take_actions();
    h
}

/// Tab until `there` says focus is where it should be.
#[track_caller]
fn tab_until(h: &mut Harness<'_, Window>, what: &str, there: impl Fn(&Harness<'_, Window>) -> bool) {
    for _ in 0..80 {
        if there(h) {
            return;
        }
        h.key_press(Key::Tab);
        settle(h);
    }
    panic!("Tab did not reach {what:?}");
}

#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    tab_until(h, label, |h| h.query_by_label(label).is_some_and(|node| node.is_focused()));
    h.key_press(Key::Enter);
    settle(h);
}

fn field<'a>(h: &'a Harness<'_, Window>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_by_role_and_label(Role::TextInput, label)
}

fn value(h: &Harness<'_, Window>, label: &str) -> String {
    field(h, label).accesskit_node().value().unwrap_or_default()
}

/// Tab to the field named `label` and put `text` in place of what it holds.
#[track_caller]
fn retype(h: &mut Harness<'_, Window>, label: &str, text: &str) {
    tab_until(h, label, |h| h.query_by_role_and_label(Role::TextInput, label).is_some_and(|node| node.is_focused()));
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    settle(h);
    if text.is_empty() {
        h.key_press(Key::Backspace);
    } else {
        h.event(egui::Event::Text(text.into()));
    }
    settle(h);
}

/// The changes to a room's name or topic the window asked for since the last look.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands =
        h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None });
    commands.filter(|command| matches!(command, Command::DescribeRoom { .. })).collect()
}

fn describe(what: Detail, text: &str) -> Command {
    Command::DescribeRoom { room: ROOM.into(), what, text: text.into() }
}

/// The Members pane open on `general`, where Ana has this role.
fn pane(size: [f32; 2], mine: MemberRole, changes: Changes) -> Harness<'static, Window> {
    let mut h = chat(size);
    if size == PHONE {
        activate(&mut h, "General chat");
        activate(&mut h, "Options");
    }
    activate(&mut h, "Members");
    let people = vec![(ANA.to_owned(), mine), (BO.to_owned(), if mine == Owner { Member } else { Owner })];
    apply(&mut h, Update::Members { room: ROOM.into(), members: Members { mine, changes, more: false, people } });
    h.state_mut().take_actions();
    h
}

#[track_caller]
fn live(h: &Harness<'_, Window>, text: &str) {
    assert_eq!(h.get_by_label(text).accesskit_node().live(), Live::Polite, "{text:?} is said");
}

fn shown(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

#[test]
fn a_room_is_shown_by_its_name_and_its_topic_is_under_its_heading() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size);
        assert!(shown(&h, "General chat") && shown(&h, "Plans"), "the list has the names");
        assert!(!shown(&h, "general"), "and not what the app knows the room by");
        if size == PHONE {
            activate(&mut h, "General chat");
        }
        assert!(!h.query_all_by_label_contains("Topic:").any(|_| true), "a room without a topic has no topic line");

        // Someone renames the room and says what it is for: the list, the heading and the line follow.
        apply(&mut h, details(true, &[(ROOM, "Everyone", "Where we <b>talk</b>"), ("plans", "Plans", "")]));
        assert!(shown(&h, "Everyone") && !shown(&h, "General chat"));
        assert!(shown(&h, "Topic: Where we <b>talk</b>"), "what was typed is shown as typed");
        apply(&mut h, details(true, &[(ROOM, "Everyone", ""), ("plans", "Plans", "")]));
        assert!(!h.query_all_by_label_contains("Topic:").any(|_| true));
    }
}

#[test]
fn no_two_rooms_read_the_same() {
    let mut h = chat(DESKTOP);
    // Two rooms people gave one name, and a room named as the app knows another.
    apply(&mut h, details(true, &[(ROOM, "Team", ""), ("plans", "Team", "")]));
    assert!(shown(&h, "Team (general)") && shown(&h, "Team (plans)") && !shown(&h, "Team"));
    apply(&mut h, details(true, &[(ROOM, "plans", "")]));
    assert!(shown(&h, "plans (general)") && shown(&h, "plans"), "the room that has no other name keeps its own");
    // Alone with its name again, it needs nothing after it.
    apply(&mut h, details(true, &[(ROOM, "Team", ""), ("plans", "Plans", "")]));
    assert!(shown(&h, "Team") && shown(&h, "Plans") && !shown(&h, "Team (general)"));
}

#[test]
fn an_owner_renames_the_room_from_the_keyboard_and_hears_what_became_of_it() {
    for size in [DESKTOP, PHONE] {
        let mut h = pane(size, Owner, Changes::Any);
        assert_eq!(value(&h, "Room name"), "General chat", "the field starts with the name the room has");
        assert!(h.get_by_label("Rename").accesskit_node().is_disabled(), "nothing to send yet");
        retype(&mut h, "Room name", "   ");
        assert!(h.get_by_label("Rename").accesskit_node().is_disabled(), "a room is never without a name");

        retype(&mut h, "Room name", "  Plans   for May ");
        h.key_press(Key::Enter);
        settle(&mut h);
        assert_eq!(asked(&mut h), [describe(Detail::Name, "Plans for May")], "sent as the server will store it");
        live(&h, "Renaming the room...");
        assert!(field(&h, "Room name").is_focused(), "Enter sends and stays in the field");
        assert!(h.get_by_label("Rename").accesskit_node().is_disabled(), "one change at a time");
        h.key_press(Key::Enter);
        settle(&mut h);
        assert_eq!(asked(&mut h), [], "nothing is sent twice");
        assert!(shown(&h, "General chat"), "nothing changes until the server's list has it");

        apply(&mut h, details(true, &[(ROOM, "Plans for May", ""), ("plans", "Plans", "")]));
        apply(&mut h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Name });
        live(&h, "The room is now called Plans for May.");
        assert_eq!(value(&h, "Room name"), "Plans for May", "the field has what the server stored");
        assert!(shown(&h, "Members of Plans for May"), "the pane's heading follows");
        assert!(field(&h, "Room name").is_focused());
    }
}

#[test]
fn the_words_are_the_change_that_was_made_and_what_was_typed_since_is_kept() {
    let mut h = pane(DESKTOP, Owner, Changes::Any);
    retype(&mut h, "Room name", "Plans for May");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), [describe(Detail::Name, "Plans for May")]);
    // The person types on while the server answers.
    retype(&mut h, "Room name", "Plans for June");
    // The server made the change, and the connection dropped before the app could read the list again.
    apply(&mut h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Name });
    live(&h, "The room is now called Plans for May.");
    assert_eq!(value(&h, "Room name"), "Plans for June", "what was typed since is not thrown away");

    retype(&mut h, "Topic", "what we ship");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), [describe(Detail::Topic, "what we ship")]);
    apply(&mut h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Topic });
    live(&h, "The topic is now: what we ship");
}

#[test]
fn the_topic_is_set_from_its_button_refused_in_words_and_removed() {
    let mut h = pane(DESKTOP, Admin, Changes::Any);
    assert!(h.get_by_label("Set topic").accesskit_node().is_disabled(), "an empty topic for a room without one changes nothing");
    retype(&mut h, "Topic", "what we ship");
    activate(&mut h, "Set topic");
    assert_eq!(asked(&mut h), [describe(Detail::Topic, "what we ship")]);
    live(&h, "Changing the topic...");
    assert!(field(&h, "Topic").is_focused(), "focus is not left on a button that is disabled while the change waits");

    let reason = "Too many changes at once. Try again in a moment.";
    apply(&mut h, Update::RoomNotDescribed { room: ROOM.into(), what: Detail::Topic, reason: reason.into() });
    live(&h, reason);
    assert_eq!(h.state().notice(), None, "said once, where the person is looking");
    assert_eq!(value(&h, "Topic"), "what we ship", "what was typed is kept for another try");
    assert!(!h.get_by_label("Set topic").accesskit_node().is_disabled());

    activate(&mut h, "Set topic");
    assert_eq!(asked(&mut h), [describe(Detail::Topic, "what we ship")]);
    apply(&mut h, details(true, &[(ROOM, "General chat", "what we ship"), ("plans", "Plans", "")]));
    apply(&mut h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Topic });
    live(&h, "The topic is now: what we ship");
    assert!(shown(&h, "Topic: what we ship"));

    // Emptied, the button says what it will do.
    retype(&mut h, "Topic", "");
    assert!(!shown(&h, "Set topic"));
    activate(&mut h, "Remove topic");
    assert_eq!(asked(&mut h), [describe(Detail::Topic, "")]);
    apply(&mut h, details(true, &[(ROOM, "General chat", ""), ("plans", "Plans", "")]));
    apply(&mut h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Topic });
    live(&h, "The topic was removed.");
    assert!(!h.query_all_by_label_contains("Topic:").any(|_| true));
}

#[test]
fn only_an_admin_or_an_owner_of_a_room_whose_name_can_change_has_the_fields() {
    let offered = |h: &Harness<'_, Window>| h.query_by_role_and_label(Role::TextInput, "Room name").is_some();
    assert!(offered(&pane(DESKTOP, Owner, Changes::Any)) && offered(&pane(PHONE, Admin, Changes::Any)));
    assert!(offered(&pane(DESKTOP, Owner, Changes::RemovalOnly)), "a conversation that only lets people go may still be named");
    assert!(!offered(&pane(DESKTOP, Member, Changes::Any)), "a member reads the name and the topic");
    assert!(!offered(&pane(DESKTOP, Owner, Changes::Fixed)), "a direct message is named for its people");

    // A server that takes no new names still says what its rooms are called.
    let mut h = pane(DESKTOP, Owner, Changes::Any);
    apply(&mut h, details(false, &[(ROOM, "General chat", ""), ("plans", "Plans", "")]));
    assert!(!offered(&h) && shown(&h, "Members of General chat"));
}

#[test]
fn a_field_follows_the_room_until_the_person_types_in_it() {
    let mut h = pane(DESKTOP, Owner, Changes::Any);
    apply(&mut h, details(true, &[(ROOM, "Everyone", "from Bo"), ("plans", "Plans", "")]));
    assert_eq!((value(&h, "Room name"), value(&h, "Topic")), ("Everyone".to_owned(), "from Bo".to_owned()));
    assert!(h.get_by_label("Rename").accesskit_node().is_disabled(), "it is the room's name already");

    retype(&mut h, "Topic", "my draft");
    apply(&mut h, details(true, &[(ROOM, "All of us", "from Bo again"), ("plans", "Plans", "")]));
    assert_eq!((value(&h, "Room name"), value(&h, "Topic")), ("All of us".to_owned(), "my draft".to_owned()));
}

#[test]
fn an_answer_that_comes_after_the_pane_closed_is_not_lost() {
    let mut h = pane(DESKTOP, Owner, Changes::Any);
    retype(&mut h, "Room name", "Plans for May");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(asked(&mut h), [describe(Detail::Name, "Plans for May")]);
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(!shown(&h, "Close members"));
    let reason = "Only an admin or an owner of this room can change its name or topic.";
    apply(&mut h, Update::RoomNotDescribed { room: ROOM.into(), what: Detail::Name, reason: reason.into() });
    assert_eq!(h.state().notice(), Some(reason));

    // The same for a change that was made: the status line says it.
    let mut h = pane(DESKTOP, Owner, Changes::Any);
    retype(&mut h, "Room name", "Plans for May");
    h.key_press(Key::Enter);
    settle(&mut h);
    h.key_press(Key::Escape);
    settle(&mut h);
    apply(&mut h, details(true, &[(ROOM, "Plans for May", ""), ("plans", "Plans", "")]));
    apply(&mut h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Name });
    assert_eq!(h.state().announcement(), Some("The room is now called Plans for May."));
    // An answer nobody asked this window for says nothing.
    apply(&mut h, Update::RoomDescribed { room: "plans".into(), what: Detail::Name });
    assert_eq!(h.state().announcement(), Some("The room is now called Plans for May."));
}

#[test]
fn a_log_of_the_updates_has_no_name_and_no_topic() {
    let logged = format!("{:?}", details(true, &[(ROOM, "Layoffs", "who goes in May")]));
    assert!(!logged.contains("Layoffs") && !logged.contains("who goes"), "{logged}");
}
