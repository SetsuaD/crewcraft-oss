//! T573: an administrator ends the place of somebody who left, in the window: what it means comes first, and it is done only as it
//! was shown.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::administration::{AdminAct, Farewell, Listed, Standing};
use crewcraft_client_core::devices::OwnDevice;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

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

fn leaves(successor: &str, now: bool) -> AdminAct {
    AdminAct::Leaves { person: CY.into(), successor: successor.into(), now }
}

fn farewell(owner: &str) -> Administered {
    let (handed, kept) = (vec![("Gate".to_owned(), owner.to_owned())], vec!["Alone".to_owned()]);
    Administered::Farewell(Farewell { devices: 2, rooms: 1, conversations: 4, handed, kept, more: false })
}

fn focused(h: &H, role: Role, label: &str) -> bool {
    h.get_by_role_and_label(role, label).is_focused()
}

const COLLEAGUE: &str = "Colleague who gets those rooms, where they are a member (optional)";

#[test]
fn it_is_done_only_as_it_was_shown() {
    let mut h = page([1000.0, 760.0]);
    press(&mut h, "They left…");
    assert!(asked(&mut h).is_empty() && focused(&h, Role::TextInput, COLLEAGUE));
    assert!(h.query_by_label("Take them out").is_none());
    h.key_press(Key::Escape);
    h.run();
    assert!(focused(&h, Role::Button, "They left…"));
    h.key_press(Key::Enter);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(asked(&mut h), [leaves("", false)], "Enter in the field shows what it means");
    told(&mut h, leaves("", false), Ok(farewell(ME)));
    h.get_by_label("Nothing is changed yet. See what it means.");
    h.get_by_label("New owner of Gate: ana@example.org.");
    h.get_by_label("Still theirs, because nobody else there can become the owner: Alone.");
    assert!(focused(&h, Role::Button, "Take them out"));

    // With another colleague it means something else, which has to be shown first.
    h.get_by_role_and_label(Role::TextInput, COLLEAGUE).focus();
    h.run();
    h.get_by_role_and_label(Role::TextInput, COLLEAGUE).type_text(" Bo@example.org");
    h.run();
    assert!(h.query_by_label("Take them out").is_none() && h.query_by_label("New owner of Gate: ana@example.org.").is_none());
    press(&mut h, "See what it means");
    assert_eq!(asked(&mut h), [leaves(BO, false)]);
    told(&mut h, leaves(BO, false), Ok(farewell(BO)));
    press(&mut h, "Take them out");
    assert_eq!(asked(&mut h), [leaves(BO, true)]);
    // Refused, it can be tried again without looking again.
    told(&mut h, leaves(BO, true), Err("The server could not do it.".into()));
    press(&mut h, "Take them out");
    assert_eq!(asked(&mut h), [leaves(BO, true)]);
    told(&mut h, leaves(BO, true), Ok(farewell(BO)));

    h.get_by_label("cy@example.org is taken out.");
    h.get_by_label("No longer on this server.");
    h.get_by_label("New owner of Gate: bo@example.org.");
    assert!(focused(&h, Role::Button, "Back to the people"));
    for gone in ["Remove: Laptop, device 4", "Make an invitation", "Let them start over…", "They left…"] {
        assert!(h.query_by_label(gone).is_none(), "{gone}");
    }
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label_contains("cy@example.org").is_none());
    h.get_by_label("2 people, by address.");
}

#[test]
fn what_was_shown_is_forgotten_with_the_question_and_people_with_a_role_have_none() {
    let mut h = page([390.0, 760.0]);
    press(&mut h, "They left…");
    press(&mut h, "See what it means");
    asked(&mut h);
    told(&mut h, leaves("", false), Ok(farewell(BO)));
    press(&mut h, "Keep");
    press(&mut h, "They left…");
    assert!(h.query_by_label("Take them out").is_none());
    h.key_press(Key::BrowserBack);
    h.run();
    h.key_press(Key::BrowserBack);
    h.run();
    press(&mut h, "bo@example.org: 2 devices, moderator");
    told(&mut h, AdminAct::Devices { person: BO.into() }, Ok(Administered::Devices(Vec::new())));
    assert!(h.query_by_label("They left…").is_none());
}
