//! T572: an administrator looks after the people of the server in the window: the list, somebody's page, what is asked twice, and
//! the invitation, which is shown once.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::administration::{AdminAct, Listed, Standing};
use crewcraft_client_core::devices::OwnDevice;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::{Administered, Invited};
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const LINK: &str = "crewcraft://enroll?server=chat.example.org:7443&code=CC1-EXAMPLE";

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

fn one(address: &str, standing: Standing, devices: u16) -> Listed {
    Listed { address: address.to_owned(), standing, devices, moderator: false, administrator: false }
}

fn people(contains: &str, after: &str) -> AdminAct {
    AdminAct::People { contains: contains.to_owned(), after: after.to_owned() }
}

fn device(number: u64, name: &str) -> OwnDevice {
    OwnDevice { number, name: name.to_owned(), this: false, signed_in: true, added_ms: 1, seen_ms: 2 }
}

fn everybody() -> Administered {
    let me = Listed { administrator: true, ..one(ME, Standing::Active, 1) };
    let bo = Listed { moderator: true, ..one(BO, Standing::Active, 2) };
    Administered::People { people: vec![me, bo, one(CY, Standing::Active, 2)], more: false }
}

/// The dialog with everybody listed, opened by keyboard.
fn opened(size: [f32; 2]) -> H {
    let mut h = window(size);
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("look after the people");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(asked(&mut h), [people("", "")]);
    told(&mut h, people("", ""), Ok(everybody()));
    h.get_by_label("3 people, by address.");
    h
}

/// Cy's page, with two devices.
fn page(size: [f32; 2]) -> H {
    let mut h = opened(size);
    press(&mut h, "cy@example.org: 2 devices");
    let devices = AdminAct::Devices { person: CY.into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&devices));
    told(&mut h, devices, Ok(Administered::Devices(vec![device(4, "Laptop"), device(5, "Phone")])));
    h
}

fn focused(h: &H, label: &str) -> bool {
    h.get_by_role_and_label(Role::Button, label).is_focused()
}

#[test]
fn a_lost_device_is_removed_after_a_second_yes() {
    let mut h = page([1000.0, 760.0]);
    assert!(focused(&h, "Back to the people"));
    press(&mut h, "Remove: Phone, device 5");
    h.get_by_label("Remove Phone? It is never let in again.");
    assert!(asked(&mut h).is_empty() && focused(&h, "Remove: Phone, device 5"));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Remove Phone? It is never let in again.").is_none());
    assert!(focused(&h, "Remove: Phone, device 5"));
    press(&mut h, "Remove: Phone, device 5");
    press(&mut h, "Remove: Phone, device 5");
    let remove = AdminAct::RemoveDevice { person: CY.into(), device: 5 };
    assert_eq!(asked(&mut h), std::slice::from_ref(&remove));
    assert!(h.get_by_role_and_label(Role::Button, "Remove: Laptop, device 4").accesskit_node().is_disabled(), "one thing at a time");
    // An answer to something else is not taken for this one.
    told(&mut h, AdminAct::StartOver { person: CY.into() }, Ok(Administered::Done(2)));
    h.get_by_label("Asking the server…");
    told(&mut h, remove, Ok(Administered::Done(1)));
    h.get_by_label("The device is removed. It is never let in again.");
    assert!(h.query_by_label("Remove: Phone, device 5").is_none());
    h.get_by_label("1 device.");
    h.key_press(Key::Escape);
    h.run();
    assert!(focused(&h, "cy@example.org: 1 device"), "back where the person was, and it says so");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("People of this server").is_none());
}

#[test]
fn somebody_new_is_added_and_invited_and_the_link_is_not_kept() {
    let mut h = opened([1000.0, 760.0]);
    h.get_by_role_and_label(Role::TextInput, "Address of somebody new").focus();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Address of somebody new").type_text(" Bea@Example.org ");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let add = AdminAct::Add { person: "bea@example.org".into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&add));
    told(&mut h, add.clone(), Err("They have an account already.".into()));
    h.get_by_label("They have an account already.");
    press(&mut h, "Add");
    assert_eq!(asked(&mut h), std::slice::from_ref(&add), "what was written is still there");
    told(&mut h, add, Ok(Administered::Done(1)));
    assert!(focused(&h, "Make an invitation"));
    press(&mut h, "Make an invitation");
    let invite = AdminAct::Invite { person: "bea@example.org".into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&invite));
    told(&mut h, invite, Ok(Administered::Invited(Invited { link: LINK.into(), expires_ms: 9 })));
    assert!(focused(&h, "Copy the link"));
    assert_eq!(h.get_by_label("Invitation link").value().as_deref(), Some(LINK));
    h.key_press(Key::Enter);
    h.run_steps(1);
    h.get_by_label("The link is copied.");
    h.key_press(Key::Escape);
    h.run();
    assert!(focused(&h, "bea@example.org: has not joined yet"));
    let listed: Vec<_> =
        h.get_all_by_role(Role::Button).filter_map(|node| node.accesskit_node().label()).filter(|label| label.contains("@example.org: ")).collect();
    assert_eq!(listed.len(), 4);
    assert!(listed.is_sorted(), "{listed:?}");
    press(&mut h, "bea@example.org: has not joined yet");
    assert!(h.query_by_label("Invitation link").is_none());
}

#[test]
fn starting_over_is_said_twice_and_people_with_a_role_are_only_shown() {
    let mut h = page([390.0, 760.0]);
    press(&mut h, "Let them start over…");
    h.get_by_label_contains("None of their devices works any more");
    assert!(asked(&mut h).is_empty());
    press(&mut h, "Keep");
    assert!(focused(&h, "Let them start over…"));
    press(&mut h, "Let them start over…");
    press(&mut h, "Start over");
    let over = AdminAct::StartOver { person: CY.into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&over));
    told(&mut h, over, Ok(Administered::Done(2)));
    assert!(focused(&h, "Make an invitation"));
    assert!(h.query_by_label("Remove: Laptop, device 4").is_none());
    h.key_press(Key::BrowserBack);
    h.run();
    assert!(h.query_by_label_contains("cy@example.org").is_none(), "the server lists them again with an invitation");
    h.get_by_label("2 people, by address.");

    press(&mut h, "bo@example.org: 2 devices, moderator");
    let devices = AdminAct::Devices { person: BO.into() };
    told(&mut h, devices, Ok(Administered::Devices(vec![device(2, "Tablet")])));
    h.get_by_label_contains("looked after with the commands on the server");
    assert!(h.get_by_role_and_label(Role::Button, "Remove: Tablet, device 2").accesskit_node().is_disabled());
    for gone in ["Make an invitation", "Let them start over…"] {
        assert!(h.query_by_label(gone).is_none(), "{gone}");
    }
}

#[test]
fn a_long_list_goes_on_and_nobody_else_sees_it() {
    let mut h = opened([1000.0, 760.0]);
    h.get_by_role_and_label(Role::TextInput, "Part of an address (optional)").focus();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Part of an address (optional)").type_text("example");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(asked(&mut h), [people("example", "")]);
    let first = Administered::People { people: vec![one(ME, Standing::Active, 1), one(BO, Standing::NoDevice, 0)], more: true };
    told(&mut h, people("example", ""), Ok(first));
    h.get_by_label("The first 2 people, by address.");
    press(&mut h, "Show more people");
    assert_eq!(asked(&mut h), [people("example", BO)]);
    told(&mut h, people("example", BO), Ok(Administered::People { people: vec![one(CY, Standing::ToCome, 0)], more: false }));
    assert!(focused(&h, "cy@example.org: has not joined yet"));
    h.get_by_label("bo@example.org: no device");
    h.get_by_label("3 people, by address.");
    h.state_mut().apply(Update::AdministrationOffered(false));
    h.run();
    assert!(h.query_by_label("People of this server").is_none());

    // On a phone it is in the Account pane too, for administrators.
    let mut h = window([390.0, 760.0]);
    h.get_by_label("Account").click();
    h.run();
    h.get_by_label("People of this server").click();
    h.run();
    assert_eq!(asked(&mut h), [people("", "")]);
    h.state_mut().apply(Update::AdministrationOffered(false));
    h.run();
    assert!(h.query_by_label("People of this server").is_none());
}
