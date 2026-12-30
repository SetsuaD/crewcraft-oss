//! T574: an administrator looks after the rooms of the server in the window: the list, a room's page, what is asked once more, and
//! where the focus is.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::administration::{AdminAct, ListedRoom};
use crewcraft_client_core::members::{MemberChange, MemberRole};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const HELPER: &str = "service:helper";

type H = Harness<'static, Window>;

fn window(size: [f32; 2]) -> H {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".to_owned()] });
    h.state_mut().apply(Update::AdministrationOffered(true));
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

fn rooms(contains: &str, after: &str) -> AdminAct {
    AdminAct::Rooms { contains: contains.to_owned(), after: after.to_owned() }
}

fn make(person: &str, change: MemberChange, seen: MemberRole) -> AdminAct {
    AdminAct::RoomMember { room: "gate".into(), person: person.into(), change, seen }
}

fn inside() -> Administered {
    let people = [(BO, MemberRole::Owner), (CY, MemberRole::Member), ("dee@example.org", MemberRole::Guest), (HELPER, MemberRole::Member)];
    Administered::RoomPeople { people: people.map(|(person, role)| (person.to_owned(), role)).to_vec(), more: false }
}

fn focused(h: &H, label: &str) -> bool {
    h.get_by_role_and_label(Role::Button, label).is_focused()
}

/// The dialog with two rooms listed, opened by keyboard.
fn opened(size: [f32; 2]) -> H {
    let mut h = window(size);
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("look after the rooms");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(asked(&mut h), [rooms("", "")]);
    let listed = vec![a_room("gate", "Gate house", 4, BO), ListedRoom { archived: true, ..a_room("yard", "Yard", 1, "") }];
    told(&mut h, rooms("", ""), Ok(Administered::Rooms { rooms: listed, more: true }));
    h.get_by_label("The first 2 rooms.");
    h
}

/// The page of the gate house.
fn page(size: [f32; 2]) -> H {
    let mut h = opened(size);
    press(&mut h, "Gate house: 4 people, owner bo@example.org");
    let look = AdminAct::RoomPeople { room: "gate".into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&look));
    told(&mut h, look, Ok(inside()));
    h.get_by_label("4 people, by address.");
    assert!(focused(&h, "Back to the rooms"));
    h
}

#[test]
fn rooms_are_listed_page_by_page_and_searched() {
    let mut h = opened([1000.0, 760.0]);
    h.get_by_role_and_label(Role::Button, "Yard: 1 person, archived, no owner who can sign in");
    press(&mut h, "Show more rooms");
    assert_eq!(asked(&mut h), [rooms("", "yard")]);
    told(&mut h, rooms("", "yard"), Ok(Administered::Rooms { rooms: vec![a_room("zoo", "Zoo", 2, CY)], more: false }));
    assert!(focused(&h, "Zoo: 2 people, owner cy@example.org"));
    h.get_by_label("3 rooms.");

    let words = "Part of a room's name, or of the address of somebody in it (optional)";
    h.get_by_role_and_label(Role::TextInput, words).focus();
    h.run();
    h.get_by_role_and_label(Role::TextInput, words).type_text("nobody");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(asked(&mut h), [rooms("nobody", "")]);
    told(&mut h, rooms("nobody", ""), Ok(Administered::Rooms { rooms: Vec::new(), more: false }));
    h.get_by_label("There is no such room. Direct messages and archives are not listed.");
    assert!(h.get_by_role_and_label(Role::TextInput, words).is_focused());
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Rooms of this server").is_none());
}

#[test]
fn somebody_gets_another_role_and_the_old_owner_is_taken_out() {
    let mut h = page([1000.0, 760.0]);
    assert_eq!(h.query_all_by_label_contains("Change: ").count(), 3, "services are looked after on the server");
    press(&mut h, "Change: cy@example.org");
    assert!(focused(&h, "Make admin: cy@example.org"));
    press(&mut h, "Make owner: cy@example.org");
    let question = "Make cy@example.org an owner of Gate house? They can then change everything about it and add people.";
    h.get_by_label(question);
    assert!(asked(&mut h).is_empty() && focused(&h, "Keep"));
    press(&mut h, "Make owner: cy@example.org");
    let owner = make(CY, MemberChange::MakeOwner, MemberRole::Member);
    assert_eq!(asked(&mut h), std::slice::from_ref(&owner));
    told(&mut h, owner, Ok(Administered::Done(1)));
    h.get_by_label("cy@example.org is now an owner.");
    h.get_by_label("cy@example.org: owner");
    assert!(focused(&h, "Change: cy@example.org"));

    press(&mut h, "Change: bo@example.org");
    press(&mut h, "Remove from room: bo@example.org");
    press(&mut h, "Remove: bo@example.org");
    let remove = make(BO, MemberChange::Remove, MemberRole::Owner);
    assert_eq!(asked(&mut h), std::slice::from_ref(&remove));
    told(&mut h, remove, Ok(Administered::Done(1)));
    h.get_by_label("Removed bo@example.org.");
    assert!(h.query_by_label("bo@example.org: owner").is_none());
    press(&mut h, "Back to the rooms");
    assert!(focused(&h, "Gate house: 3 people, owner cy@example.org"));
}

#[test]
fn a_refusal_is_said_and_the_room_is_looked_at_again() {
    let mut h = page([400.0, 800.0]);
    // A guest gets no role.
    press(&mut h, "Change: dee@example.org");
    assert!(h.query_by_label("Make member: dee@example.org").is_none() && focused(&h, "Remove from room: dee@example.org"));
    // Esc takes back the question, and does not close the page.
    press(&mut h, "Remove from room: dee@example.org");
    h.key_press(Key::Escape);
    h.run();
    assert!(focused(&h, "Change: dee@example.org") && asked(&mut h).is_empty());

    press(&mut h, "Change: cy@example.org");
    press(&mut h, "Make admin: cy@example.org");
    let admin = make(CY, MemberChange::MakeAdmin, MemberRole::Member);
    assert_eq!(asked(&mut h), std::slice::from_ref(&admin));
    told(&mut h, admin, Err("They have another role by now.".into()));
    let look = AdminAct::RoomPeople { room: "gate".into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&look));
    let people = vec![(BO.to_owned(), MemberRole::Owner), (CY.to_owned(), MemberRole::Admin)];
    told(&mut h, look, Ok(Administered::RoomPeople { people, more: false }));
    h.get_by_label("They have another role by now.");
    h.get_by_label("cy@example.org: admin");
    assert!(focused(&h, "Make member: cy@example.org"));
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Rooms of this server").is_none());
}

#[test]
fn somebody_who_is_no_administrator_any_more_sees_no_rooms() {
    let mut h = page([1000.0, 760.0]);
    h.state_mut().apply(Update::AdministrationOffered(false));
    h.run();
    assert!(h.query_by_label("Gate house").is_none() && h.query_by_label("cy@example.org: member").is_none());
}
