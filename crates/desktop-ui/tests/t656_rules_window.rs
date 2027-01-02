//! T656: the window leaves out what the organization does not let its person do and says so where it is tried all the same; and
//! an administrator sets the rules in a dialog, with the keyboard, and sees what one person may do and why.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::room_view::{Importance, Shown};
use crewcraft_client_core::rules::{Barred, Doing, RuleAct, RulesNow, Who};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::server_rules::why_line;
use crewcraft_desktop_ui::{Action, FilesFor, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

type H = Harness<'static, Window>;

const ANA: &str = "ana@example.org";
const ROOM: &str = "general";
const TITLE: &str = "What people may do";

fn window(size: [f32; 2]) -> H {
    let mut window = Window::new();
    window.offer_voice();
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    let line = |cursor, text: &str| Shown::Line(Line { cursor, author: ANA.into(), html: format!("<p>{text}</p>"), edited: false });
    for update in [
        Update::Teams { offered: true, teams: Vec::new() },
        Update::MarksOffered(true),
        Update::CreateRoomsOffered(true),
        Update::ChoosesFiles,
        Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into()] },
        Update::AdministrationOffered(true),
        Update::RulesOffered(true),
        Update::Snapshot { room: ROOM.into(), shown: vec![line(5, "on it")] },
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

fn choose(h: &mut H, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run();
    key(h, Key::Space);
}

fn bar(h: &mut H, doings: &[Doing]) {
    let barred = doings.iter().fold(Barred::default(), |barred, doing| barred.with(*doing));
    h.state_mut().apply(Update::Barred(barred));
    h.run();
    h.run();
}

/// Whether the list of all commands has `command`.
fn has_command(h: &mut H, command: &str) -> bool {
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::K);
    h.run();
    h.event(egui::Event::Text(command.to_owned()));
    h.run();
    let found = h.query_all_by_role(Role::Button).any(|node| node.accesskit_node().label().is_some_and(|label| label.starts_with(command)));
    key(h, Key::Escape);
    found
}

fn asked(h: &mut H) -> Vec<RuleAct> {
    let commands = h.state_mut().take_actions().into_iter();
    commands.filter_map(|action| if let Action::Room(Command::Administer(AdminAct::Rules(act))) = action { Some(act) } else { None }).collect()
}

fn told(h: &mut H, act: RuleAct, answer: Result<RulesNow, &str>) {
    let answer = answer.map(Administered::Rules).map_err(str::to_owned);
    h.state_mut().apply(Update::Administered { act: AdminAct::Rules(act), answer });
    h.run();
    h.run();
}

fn focused(h: &H, label: &str) -> bool {
    h.query_all_by_label(label).any(|node| node.is_focused())
}

fn open(h: &mut H) {
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::K);
    h.run();
    h.event(egui::Event::Text("Say what people may do".to_owned()));
    h.run();
    key(h, Key::Enter);
}

fn groups(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn now(rules: &[(Doing, Who)]) -> RulesNow {
    RulesNow { rules: rules.to_vec(), groups: groups(&["leads", "temps"]), theirs: Vec::new() }
}

#[test]
fn what_somebody_may_not_do_is_not_offered() {
    let mut h = window([1400.0, 900.0]);
    h.get_by_label("on it").focus();
    h.run();
    key(&mut h, Key::Enter);
    for (doing, labels) in [
        (Doing::EditMessages, &["Edit"][..]),
        (Doing::DeleteMessages, &["Delete"]),
        (Doing::CreateRooms, &["New room", "New team"]),
        (Doing::SendFiles, &["Attach file", "Record a voice message"]),
        (Doing::StartCalls, &["Call", "Video call"]),
    ] {
        let there = |h: &H| labels.iter().filter(|label| h.query_by_role_and_label(Role::Button, label).is_some()).count();
        assert_eq!(there(&h), labels.len(), "{doing:?}");
        bar(&mut h, &[doing]);
        assert_eq!(there(&h), 0, "{doing:?}");
        bar(&mut h, &[]);
    }
    for (doing, command) in [
        (Doing::CreateRooms, "Make a new room"),
        (Doing::CreateRooms, "Make a new team"),
        (Doing::SendFiles, "Attach a file"),
        (Doing::SendFiles, "Record a voice message"),
        (Doing::StartCalls, "Start a call in this room"),
    ] {
        assert!(has_command(&mut h, command), "{command}");
        bar(&mut h, &[doing]);
        assert!(!has_command(&mut h, command), "{command}");
        bar(&mut h, &[]);
    }
}

#[test]
fn what_was_begun_goes_no_further() {
    let mut h = window([1400.0, 900.0]);
    press(&mut h, "Importance");
    press(&mut h, "Urgent");
    assert_eq!(h.state().importance(ROOM), Some(Importance::Urgent));
    bar(&mut h, &[Doing::UrgentMessages, Doing::SendFiles]);
    assert_eq!(h.state().importance(ROOM), Some(Importance::Important));
    press(&mut h, "Make it normal");
    press(&mut h, "Importance");
    assert!(h.query_by_role_and_label(Role::Button, "Urgent").is_none());
    h.get_by_label("Your organization does not let you send urgent messages.");

    // A file that the system's dialog brings, or that is dropped, does not go, and the person hears why.
    h.state_mut().take_actions();
    h.state_mut().apply(Update::FilesChosen { wanted: FilesFor::Message { room: ROOM.into() }, files: vec![PathBuf::from("plan.pdf")] });
    h.run();
    h.get_by_label("Your organization does not let you send files.");
    assert!(h.state_mut().take_actions().is_empty());
}

#[test]
fn an_administrator_sets_a_rule_with_the_keyboard() {
    let mut h = window([1100.0, 1000.0]);
    open(&mut h);
    assert_eq!(asked(&mut h), [RuleAct::Read { person: None }]);
    told(&mut h, RuleAct::Read { person: None }, Ok(now(&[(Doing::SendFiles, Who::Except(groups(&["interns", "temps"])))])));
    assert!(focused(&h, "Change: Change messages they sent"));
    h.get_by_label("everybody except interns, temps");

    press(&mut h, "Change: Send files and voice messages");
    assert!(focused(&h, "Everybody except the people of these groups"));
    // A group whose last person left is still named, so that it can be taken out.
    choose(&mut h, Role::CheckBox, "interns (nobody is in it)");
    choose(&mut h, Role::CheckBox, "temps");
    press(&mut h, "Save");
    h.get_by_label("Choose at least one group.");
    assert_eq!(asked(&mut h), []);
    choose(&mut h, Role::RadioButton, "Only the people of these groups");
    choose(&mut h, Role::CheckBox, "leads");
    press(&mut h, "Save");
    let set = RuleAct::Set { doing: Doing::SendFiles, who: Who::Only(groups(&["leads"])) };
    assert_eq!(asked(&mut h), std::slice::from_ref(&set));
    told(&mut h, set.clone(), Err("The server could not do it."));
    h.get_by_label("The server could not do it.");
    press(&mut h, "Save");
    assert_eq!(asked(&mut h), std::slice::from_ref(&set));
    told(&mut h, set, Ok(now(&[(Doing::SendFiles, Who::Only(groups(&["leads"])))])));
    h.get_by_label("Saved. Send files and voice messages: only leads.");
    assert!(focused(&h, "Change: Send files and voice messages"));

    press(&mut h, "Change: Start calls and schedule meetings");
    choose(&mut h, Role::RadioButton, "Nobody");
    key(&mut h, Key::Escape);
    assert!(focused(&h, "Change: Start calls and schedule meetings"), "back, and nothing is changed");
    assert_eq!(asked(&mut h), []);
    key(&mut h, Key::Escape);
    assert!(h.query_by_label(TITLE).is_none());
}

#[test]
fn it_says_what_one_person_may_do_and_why() {
    let mut h = window([1100.0, 1000.0]);
    open(&mut h);
    let rules = [(Doing::CreateRooms, Who::Only(groups(&["leads"]))), (Doing::StartCalls, Who::Only(Vec::new()))];
    told(&mut h, RuleAct::Read { person: None }, Ok(now(&rules)));
    asked(&mut h);
    h.get_by_role_and_label(Role::TextInput, "Their address").focus();
    h.run();
    h.event(egui::Event::Text("bo@example.org".to_owned()));
    h.run();
    key(&mut h, Key::Enter);
    let read = RuleAct::Read { person: Some("bo@example.org".into()) };
    assert_eq!(asked(&mut h), std::slice::from_ref(&read));
    told(&mut h, read, Ok(RulesNow { theirs: groups(&["leads"]), ..now(&rules) }));
    h.get_by_label("bo@example.org is in leads.");
    h.get_by_label("Make rooms, teams and channels: Yes, because they are in leads (only leads).");
    h.get_by_label("Start calls and schedule meetings: No, nobody may.");
    h.get_by_label("Send urgent messages: Yes, everybody may.");
    let temps = groups(&["temps"]);
    assert_eq!(why_line(&Who::Except(temps.clone()), &temps), "No, because they are in temps (everybody except temps)");
    assert_eq!(why_line(&Who::Except(temps.clone()), &[]), "Yes, because they are in none of these groups (everybody except temps)");
}

#[test]
fn a_phone_has_it_in_the_account_pane_and_others_do_not() {
    let mut h = window([390.0, 760.0]);
    press(&mut h, "Account");
    press(&mut h, TITLE);
    assert_eq!(asked(&mut h), [RuleAct::Read { person: None }]);
    told(&mut h, RuleAct::Read { person: None }, Ok(RulesNow::default()));
    press(&mut h, "Change: Send urgent messages");
    h.get_by_label("There are no groups of people here yet. An administrator makes them under Groups of people, or the operator on the server.");
    assert!(h.query_by_label("Only the people of these groups").is_none());
    h.get_by_label("Nobody");
    h.state_mut().apply(Update::AdministrationOffered(false));
    h.run();
    h.run();
    assert!(h.query_by_label("Nobody").is_none(), "the dialog goes with the rights");
}
