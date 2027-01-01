//! T657: an administrator makes a group of people in the window, puts somebody in and takes somebody out, with the keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::people_groups::{GroupAct, GroupsNow};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type H = Harness<'static, Window>;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const TITLE: &str = "Groups of people";
const FIRST: &str = "The address of the first person in it";
const SOMEBODY: &str = "The address of somebody to put in this group";

fn window(size: [f32; 2]) -> H {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    for update in [
        Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] },
        Update::AdministrationOffered(true),
        Update::GroupChangesOffered(true),
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    h.state_mut().take_actions();
    h
}

fn key(h: &mut H, key: Key) {
    h.key_press(key);
    h.run();
    h.run();
}

fn press(h: &mut H, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run();
    key(h, Key::Enter);
}

/// Type in the field that has the focus.
fn typed(h: &mut H, text: &str) {
    h.event(egui::Event::Text(text.to_owned()));
    h.run();
}

fn asked(h: &mut H) -> Vec<GroupAct> {
    let commands = h.state_mut().take_actions().into_iter();
    commands.filter_map(|action| if let Action::Room(Command::Administer(AdminAct::Groups(act))) = action { Some(act) } else { None }).collect()
}

fn told(h: &mut H, act: GroupAct, answer: Result<GroupsNow, &str>) {
    let answer = answer.map(Administered::Groups).map_err(str::to_owned);
    h.state_mut().apply(Update::Administered { act: AdminAct::Groups(act), answer });
    h.run();
    h.run();
}

fn focused(h: &H, role: Role, label: &str) -> bool {
    h.query_by_role_and_label(role, label).is_some_and(|node| node.is_focused())
}

fn open(h: &mut H) {
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::K);
    h.run();
    typed(h, "Change the groups of people");
    key(h, Key::Enter);
}

fn all(groups: &[(&str, u32)]) -> GroupsNow {
    GroupsNow::All(groups.iter().map(|(name, people)| ((*name).to_owned(), *people)).collect())
}

fn one(group: &str, people: &[&str]) -> GroupsNow {
    GroupsNow::One { group: group.into(), people: people.iter().map(|person| (*person).to_owned()).collect() }
}

const READ: GroupAct = GroupAct::Read { group: None };

#[test]
fn an_administrator_makes_a_group_with_the_keyboard() {
    let mut h = window([1100.0, 1000.0]);
    open(&mut h);
    assert_eq!(asked(&mut h), [READ]);
    told(&mut h, READ, Ok(all(&[])));
    h.get_by_label("There are no groups yet.");
    typed(&mut h, "@On-Call");
    h.get_by_role_and_label(Role::TextInput, FIRST).focus();
    h.run();
    typed(&mut h, "bo@example.org ");
    key(&mut h, Key::Enter);
    let make = GroupAct::PutIn { group: "on-call".into(), person: BO.into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&make));
    told(&mut h, make.clone(), Err("There is nobody with this address."));
    h.get_by_label("There is nobody with this address.");
    assert!(focused(&h, Role::TextInput, "Its name, such as on-call"), "what was typed is still there to be mended");
    press(&mut h, "Make the group");
    assert_eq!(asked(&mut h), std::slice::from_ref(&make));
    told(&mut h, make, Ok(one("on-call", &[BO])));
    assert_eq!(h.state().announcement(), None);
    h.get_by_label("bo@example.org is in on-call now.");

    // The next one is put in right away.
    assert!(focused(&h, Role::TextInput, SOMEBODY));
    typed(&mut h, ANA);
    key(&mut h, Key::Enter);
    let put = GroupAct::PutIn { group: "on-call".into(), person: ANA.into() };
    assert_eq!(asked(&mut h), std::slice::from_ref(&put));
    told(&mut h, put, Ok(one("on-call", &[ANA, BO])));
    h.get_by_label("2 people");
    key(&mut h, Key::Escape);
    assert!(focused(&h, Role::Button, "on-call: 2 people"));
    key(&mut h, Key::Escape);
    assert!(h.query_by_label(TITLE).is_none());
}

#[test]
fn somebody_is_taken_out_and_the_last_one_takes_the_group_along() {
    let mut h = window([1100.0, 1000.0]);
    open(&mut h);
    asked(&mut h);
    told(&mut h, READ, Ok(all(&[("kitchen", 2), ("office", 1)])));
    assert!(focused(&h, Role::Button, "kitchen: 2 people"));
    key(&mut h, Key::Enter);
    let look = GroupAct::Read { group: Some("kitchen".into()) };
    assert_eq!(asked(&mut h), std::slice::from_ref(&look));
    told(&mut h, look, Ok(one("kitchen", &[ANA, BO])));
    for (person, left, says) in [(BO, &[ANA][..], "bo@example.org is not in kitchen any more."), (ANA, &[], "kitchen is gone: nobody is in it.")] {
        press(&mut h, &format!("Take out: {person}"));
        let out = GroupAct::TakeOut { group: "kitchen".into(), person: person.into() };
        assert_eq!(asked(&mut h), std::slice::from_ref(&out));
        told(&mut h, out, Ok(one("kitchen", left)));
        h.get_by_label(says);
        assert!(h.query_by_role_and_label(Role::Button, &format!("Take out: {person}")).is_none());
    }
    h.get_by_role_and_label(Role::Button, "office: 1 person");
    for gone in ["kitchen: 1 person", "kitchen: 0 people"] {
        assert!(h.query_by_role_and_label(Role::Button, gone).is_none());
    }

    // What comes late belongs to a page that is closed.
    press(&mut h, "office: 1 person");
    let look = GroupAct::Read { group: Some("office".into()) };
    key(&mut h, Key::Escape);
    told(&mut h, look, Ok(one("office", &[BO])));
    h.get_by_label(TITLE);
    assert!(h.query_by_label(SOMEBODY).is_none());
}

#[test]
fn a_phone_has_it_in_the_account_pane_while_somebody_is_an_administrator() {
    let mut h = window([390.0, 760.0]);
    press(&mut h, "Account");
    press(&mut h, TITLE);
    told(&mut h, READ, Ok(all(&[("kitchen", 1)])));
    press(&mut h, "kitchen: 1 person");
    told(&mut h, GroupAct::Read { group: Some("kitchen".into()) }, Ok(one("kitchen", &[BO])));
    let out = h.get_by_role_and_label(Role::Button, "Take out: bo@example.org").rect();
    assert!(out.height() >= 44.0 && out.right() <= 390.0, "{out:?}");
    h.state_mut().apply(Update::AdministrationOffered(false));
    h.run();
    h.run();
    assert!(h.query_by_role_and_label(Role::Button, "Take out: bo@example.org").is_none(), "the dialog goes with the rights");
    assert!(h.query_by_role_and_label(Role::Button, TITLE).is_none());
}
