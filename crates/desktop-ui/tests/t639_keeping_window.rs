//! T639: how long messages are kept, in the window: what everybody in a room reads, and the pages where an administrator sets it,
//! with what is asked first and where the focus is.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::administration::{AdminAct, ListedRoom};
use crewcraft_client_core::keeping::{Keep, Kept};
use crewcraft_client_core::members::MemberRole;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";

type H = Harness<'static, Window>;

fn window(size: [f32; 2]) -> H {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".to_owned()] });
    h.state_mut().apply(Update::AdministrationOffered(true));
    h.state_mut().apply(Update::KeptRooms { offered: true, rooms: BTreeMap::new() });
    h.run();
    h.state_mut().take_actions();
    h
}

fn press(h: &mut H, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

fn asked(h: &mut H) -> Vec<AdminAct> {
    let commands = h.state_mut().take_actions().into_iter();
    commands.filter_map(|action| if let Action::Room(Command::Administer(act)) = action { Some(act) } else { None }).collect()
}

fn told(h: &mut H, act: AdminAct, answer: Result<Administered, String>) {
    h.state_mut().apply(Update::Administered { act, answer });
    h.run();
}

fn a_room(room: &str, name: &str, people: u32, owner: &str) -> ListedRoom {
    ListedRoom { room: room.into(), name: name.into(), people, archived: false, owner: owner.into() }
}

fn focused(h: &H, label: &str) -> bool {
    h.get_by_role_and_label(Role::Button, label).is_focused()
}

fn kept(server: Keep, room: Keep, older: u32) -> Result<Administered, String> {
    Ok(Administered::Kept(Kept { server, room, older }))
}

fn look(room: &str) -> AdminAct {
    AdminAct::Kept { room: room.into() }
}

fn keep(room: &str, keep: Keep, now: bool) -> AdminAct {
    AdminAct::KeepFor { room: room.into(), keep, now }
}

fn choose(h: &mut H, label: &str) {
    h.get_by_role_and_label(Role::RadioButton, label).focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
}

fn chosen(h: &H, label: &str) -> bool {
    h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

fn type_days(h: &mut H, days: &str) {
    h.get_by_role_and_label(Role::TextInput, "Days").focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, "Days").type_text(days);
    h.run();
}

fn escape(h: &mut H) {
    h.key_press(Key::Escape);
    h.run();
}

const PAGE: &str = "How long messages are kept";

/// The dialog with a room listed, opened by keyboard.
fn opened(size: [f32; 2]) -> H {
    let mut h = window(size);
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("look after the rooms");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let list = AdminAct::Rooms { contains: String::new(), after: String::new() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&list));
    told(&mut h, list, Ok(Administered::Rooms { rooms: vec![a_room("gate", "Gate house", 1, BO)], more: false }));
    h
}

#[test]
fn the_time_for_the_whole_server_is_set_after_a_question() {
    let mut h = opened([1000.0, 760.0]);
    press(&mut h, PAGE);
    assert_eq!(asked(&mut h), [look("")]);
    assert!(focused(&h, "Back to the rooms") && h.query_by_label("Save").is_none());
    told(&mut h, look(""), kept(Keep::Forever, Keep::AsServer, 0));
    h.get_by_label("Messages on this server are kept forever, where a room has no time of its own.");
    assert!(chosen(&h, "Keep them forever") && h.query_by_label_contains("As on the whole server").is_none());

    choose(&mut h, "Delete them after some days");
    for wrong in ["0", "x"] {
        type_days(&mut h, wrong);
        press(&mut h, "Save");
        h.get_by_label("Give a number of days from 1 to 36500.");
        assert!(asked(&mut h).is_empty() && h.get_by_role_and_label(Role::TextInput, "Days").is_focused());
    }
    type_days(&mut h, "90");
    press(&mut h, "Save");
    let would = keep("", Keep::Days(90), false);
    assert_eq!(asked(&mut h), std::slice::from_ref(&would));
    told(&mut h, would.clone(), kept(Keep::Days(90), Keep::AsServer, 12));
    h.get_by_label_contains("When messages are deleted after 90 days, 12 are too old already. They are deleted for good");
    assert!(asked(&mut h).is_empty() && focused(&h, "Change nothing"));
    // Esc takes back the question, and what was chosen is still there.
    escape(&mut h);
    assert!(focused(&h, "Save") && chosen(&h, "Delete them after some days"));

    press(&mut h, "Save");
    assert_eq!(asked(&mut h), std::slice::from_ref(&would));
    told(&mut h, would, kept(Keep::Days(90), Keep::AsServer, 12));
    press(&mut h, "Delete older messages");
    let done = keep("", Keep::Days(90), true);
    assert_eq!(asked(&mut h), std::slice::from_ref(&done));
    told(&mut h, done, kept(Keep::Days(90), Keep::AsServer, 12));
    h.get_by_label("Saved. Messages on this server are deleted after 90 days, where a room has no time of its own.");
    assert!(focused(&h, "Save"));
    escape(&mut h);
    assert!(focused(&h, PAGE));
    h.get_by_label("Rooms of this server");
}

#[test]
fn a_room_gets_a_time_of_its_own_and_follows_the_server_again() {
    let mut h = opened([400.0, 800.0]);
    press(&mut h, "Gate house: 1 person, owner bo@example.org");
    let people = AdminAct::RoomPeople { room: "gate".into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&people));
    told(&mut h, people, Ok(Administered::RoomPeople { people: vec![(BO.to_owned(), MemberRole::Owner)], more: false }));
    press(&mut h, PAGE);
    assert_eq!(asked(&mut h), [look("gate")]);
    told(&mut h, look("gate"), kept(Keep::Days(30), Keep::Days(1), 0));
    h.get_by_label("How long messages are kept in Gate house");
    h.get_by_label("Messages in Gate house are deleted after 1 day.");
    assert!(chosen(&h, "Delete them after some days"));

    // Nothing would go, so nothing is asked.
    choose(&mut h, "As on the whole server: deleted after 30 days");
    press(&mut h, "Save");
    let would = keep("gate", Keep::AsServer, false);
    assert_eq!(asked(&mut h), std::slice::from_ref(&would));
    told(&mut h, would, kept(Keep::Days(30), Keep::AsServer, 0));
    let done = keep("gate", Keep::AsServer, true);
    assert_eq!(asked(&mut h), std::slice::from_ref(&done));
    told(&mut h, done, Err("The server could not do it.".into()));
    h.get_by_label("The server could not do it.");
    assert!(focused(&h, "Save") && chosen(&h, "As on the whole server: deleted after 30 days"));
    press(&mut h, "Back to the room");
    assert!(focused(&h, PAGE));
    h.get_by_label("bo@example.org: owner");
}

#[test]
fn a_server_that_cannot_say_it_offers_no_page() {
    let mut h = window([1000.0, 760.0]);
    h.state_mut().apply(Update::KeptRooms { offered: false, rooms: BTreeMap::new() });
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("look after the rooms");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label("Rooms of this server");
    assert!(h.query_by_label(PAGE).is_none());
}

#[test]
fn people_read_in_a_room_how_long_it_keeps_messages() {
    for size in [[1000.0, 760.0], [400.0, 800.0]] {
        let mut h = window(size);
        if size[0] < 600.0 {
            h.get_by_label_contains("general").click();
            h.run();
        }
        press(&mut h, "Options");
        assert!(h.query_by_label_contains("Messages here are deleted").is_none());
        h.state_mut().apply(Update::KeptRooms { offered: true, rooms: BTreeMap::from([("general".to_owned(), 90)]) });
        h.run();
        h.get_by_label("Messages here are deleted after 90 days, unless they are pinned or have to be kept.");
    }
}
