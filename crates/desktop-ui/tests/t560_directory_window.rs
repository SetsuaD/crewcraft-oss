//! T560 in the window: people are found while their name is typed, a card leads to the cards of who they report to and back, to
//! a direct message and to a call, and the person gives their own details, by keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::directory::{Card, Details, DirectoryAnswer, DirectoryAsk, Entry, Field};
use crewcraft_client_core::presence::{Choice, Presence, Shown, State};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::Key;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const PHONE: [f32; 2] = [390.0, 800.0];

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::DirectoryOffered(true));
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".to_owned()] });
    directs(&mut h, &[]);
    h.state_mut().apply(Update::MembersOffered(true));
    let own = Shown { state: State::Available, text: String::new(), until_ms: 0 };
    h.state_mut().apply(Update::PresenceOffered(true));
    let presence = Presence { choice: Choice::Automatic, own, people: Vec::new(), absence: None, absent: Vec::new() };
    h.state_mut().apply(Update::Presence(Some(presence)));
    h.run();
    h.state_mut().take_actions();
    h
}

fn directs(h: &mut Harnessed, rooms: &[(&str, &str)]) {
    let labels: BTreeMap<String, String> = rooms.iter().map(|(room, person)| ((*room).to_owned(), (*person).to_owned())).collect();
    h.state_mut().apply(Update::Directs { offered: true, labels });
}

fn entry(address: &str, given: &[(Field, &str)]) -> Entry {
    let mut details = Details::default();
    given.iter().for_each(|(field, text)| details.set(*field, *text));
    Entry { address: address.to_owned(), details }
}

fn bo() -> Entry {
    entry(BO, &[(Field::Name, "Bo Berg"), (Field::Title, "Dispatcher"), (Field::Phone, "218 555 0100"), (Field::Manager, CY)])
}

/// What the window asks of the worker, except how it reads the room that shows.
fn asked(h: &mut Harnessed) -> Vec<Command> {
    let actions = h.state_mut().take_actions().into_iter();
    let wanted = |command: &Command| {
        matches!(command, Command::Directory(_) | Command::OpenDirect { .. } | Command::CallStart { .. } | Command::CallJoin { .. })
    };
    actions.filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).filter(wanted).collect()
}

fn find(query: &str) -> Command {
    Command::Directory(DirectoryAsk::Find { query: query.to_owned() })
}

fn card_of(address: &str) -> Command {
    Command::Directory(DirectoryAsk::Card { address: address.to_owned() })
}

fn found(h: &mut Harnessed, query: &str, people: &[Entry]) {
    let answer = Ok(Some(DirectoryAnswer::Found { people: people.to_vec(), more: false }));
    h.state_mut().apply(Update::Directory { ask: DirectoryAsk::Find { query: query.to_owned() }, answer });
    h.run();
}

fn read(h: &mut Harnessed, card: Card) {
    let ask = DirectoryAsk::Card { address: card.person.address.clone() };
    h.state_mut().apply(Update::Directory { ask, answer: Ok(Some(DirectoryAnswer::Card(Box::new(card)))) });
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

fn has_focus(h: &Harnessed, label: &str) -> bool {
    h.get_by_role_and_label(Role::Button, label).accesskit_node().is_focused()
}

const FIND: &str = "Find by name, address, job title, department or location";

#[test]
fn people_are_found_while_typing_and_cards_lead_to_each_other_and_back() {
    let mut h = window([1100.0, 800.0]);
    press(&mut h, "People");
    assert_eq!(asked(&mut h), [find("")]);
    assert!(h.get_by_label(FIND).accesskit_node().is_focused());
    h.get_by_label(FIND).type_text("b");
    h.run();
    h.get_by_label(FIND).type_text("e");
    h.run();
    assert_eq!(asked(&mut h), [], "one question at a time");
    found(&mut h, "", &[bo(), entry(CY, &[])]);
    assert_eq!(asked(&mut h), [find("be")], "and then for what is typed by now");
    h.get_by_label("Looking for people...");
    found(&mut h, "be", &[bo()]);
    h.get_by_label("1 person found.");
    assert_eq!(asked(&mut h), []);

    let button = format!("Bo Berg ({BO})\nDispatcher");
    press(&mut h, &button);
    assert_eq!(asked(&mut h), [card_of(BO)]);
    let cy = entry(CY, &[(Field::Title, "Lead")]);
    read(&mut h, Card { person: bo(), manager: Some(cy.clone()), ..Card::default() });
    for line in ["Bo Berg", BO, "Job title: Dispatcher", "Phone: 218 555 0100", "Reports to"] {
        h.get_by_label(line);
    }
    assert!(h.query_by_label_contains("Offline").is_none(), "the server does not say whether someone is there who shares no room");
    assert!(has_focus(&h, "Message"));

    press(&mut h, &format!("{CY}\nLead"));
    assert_eq!(asked(&mut h), [card_of(CY)]);
    h.get_by_label("Reading the card…");
    read(&mut h, Card { person: cy, reports: vec![bo()], ..Card::default() });
    h.get_by_label("People who report to them (1)");
    // An answer for a card that was left changes nothing.
    read(&mut h, Card { person: bo(), ..Card::default() });
    h.get_by_label("People who report to them (1)");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(asked(&mut h), [card_of(BO)]);
    read(&mut h, Card { person: bo(), manager: Some(entry(CY, &[])), ..Card::default() });
    assert!(has_focus(&h, CY), "back on the button that led away");
    press(&mut h, "Back");
    assert!(has_focus(&h, &button));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label(FIND).is_none());
    assert!(has_focus(&h, "People"));
}

#[test]
fn a_card_writes_to_and_calls_its_person() {
    let mut h = window([1100.0, 800.0]);
    let members = |mine| {
        let people = [ME, BO, "service:helper"].map(|person| (person.to_owned(), MemberRole::Member)).to_vec();
        Update::Members { room: "general".into(), members: Members { people, more: false, mine, changes: Changes::Any } }
    };
    h.get_by_role_and_label(Role::Button, "general").click();
    h.run();
    press(&mut h, "Members");
    h.state_mut().apply(members(MemberRole::Member));
    h.run();
    assert!(h.query_by_label_contains("Card of service").is_none() && h.query_by_label_contains("Card of helper").is_none());
    let open = |h: &mut Harnessed| {
        press(h, &format!("Card of {BO}"));
        assert_eq!(asked(h), [card_of(BO)]);
        read(h, Card { person: bo(), ..Card::default() });
        assert!(h.query_by_role_and_label(Role::Button, "Back").is_none(), "there is nothing before it");
    };
    open(&mut h);
    press(&mut h, "Message");
    assert_eq!(asked(&mut h), [Command::OpenDirect { person: BO.to_owned() }]);
    assert!(h.get_by_role_and_label(Role::Button, "Message").accesskit_node().is_disabled(), "one at a time");
    h.state_mut().apply(Update::DirectNotOpened { reason: "Not now.".to_owned() });
    h.run();
    h.get_by_label("Not now.");
    assert!(has_focus(&h, "Message"));

    // Closed before the answer: the conversation joins the list, and the person stays where they are.
    press(&mut h, "Message");
    press(&mut h, "Done");
    assert!(has_focus(&h, &format!("Card of {BO}")));
    asked(&mut h);
    open(&mut h);
    let message = h.get_by_role_and_label(Role::Button, "Message");
    assert!(message.accesskit_node().is_disabled(), "the first answer would be taken for that of a second question");
    press(&mut h, "Done");
    let opened = |h: &mut Harnessed| {
        directs(h, &[("dm-bo", BO)]);
        h.state_mut().apply(Update::DirectOpened { room: "dm-bo".to_owned() });
        h.run();
    };
    opened(&mut h);
    assert_eq!(h.state().selected_room(), Some("general"));
    asked(&mut h);

    open(&mut h);
    // The conversation behind the card has a button of this name too.
    h.get_all_by_role_and_label(Role::Button, "Video call").last().unwrap().focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    asked(&mut h);
    opened(&mut h);
    assert_eq!(h.state().selected_room(), Some("dm-bo"));
    assert_eq!(asked(&mut h), [Command::CallStart { room: "dm-bo".to_owned(), video: true }]);
    assert!(h.query_by_role_and_label(Role::Button, "Done").is_none());

    // From the conversation with them; now it is known whether they are there.
    press(&mut h, &format!("Card of {BO}"));
    read(&mut h, Card { person: bo(), ..Card::default() });
    assert_eq!(h.query_all_by_label("Offline").count(), 2, "over the conversation and on the card");
}

#[test]
fn the_person_gives_their_own_details_but_not_those_the_administrator_gave() {
    let mut h = window(PHONE);
    press(&mut h, "People");
    found(&mut h, "", &[]);
    h.get_by_label("Nobody matches.");
    press(&mut h, "Your card");
    asked(&mut h);
    let own = |given: &[(Field, &str)]| Card { person: entry(ME, given), fixed: 1 << 1, ..Card::default() };
    read(&mut h, own(&[(Field::Title, "Lead")]));
    assert!(has_focus(&h, "Change your card"));
    assert!(h.query_by_role_and_label(Role::Button, "Message").is_none(), "nobody writes to themself from here");
    press(&mut h, "Change your card");
    h.get_by_label("Job title: Lead. The administrator gave this.");
    assert!(h.query_by_role_and_label(Role::TextInput, "Job title").is_none());
    let name = h.get_by_role_and_label(Role::TextInput, "Name");
    assert!(name.accesskit_node().is_focused());
    assert!(h.get_by_role_and_label(Role::Button, "Save").rect().height() >= 44.0);
    name.type_text("Ana Ray");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let given = [(Field::Name, "Ana Ray"), (Field::Title, "Lead")];
    let give = DirectoryAsk::Give { details: entry(ME, &given).details };
    assert_eq!(asked(&mut h), [Command::Directory(give.clone())]);
    h.state_mut().apply(Update::Directory { ask: give.clone(), answer: Err("Too fast.".to_owned()) });
    h.run();
    h.get_by_label("Too fast.");
    press(&mut h, "Save");
    h.state_mut().apply(Update::Directory { ask: give, answer: Ok(None) });
    h.run();
    assert_eq!(asked(&mut h).last(), Some(&card_of(ME)));
    read(&mut h, own(&given));
    h.get_by_label("Your card is saved.");
    h.get_by_label("Ana Ray");
    assert!(has_focus(&h, "Change your card"));

    // What was typed is gone with Cancel.
    press(&mut h, "Change your card");
    h.get_by_role_and_label(Role::TextInput, "Phone").focus();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Phone").type_text("1");
    h.run();
    press(&mut h, "Cancel");
    press(&mut h, "Change your card");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Phone").accesskit_node().value().unwrap_or_default(), "");
}

#[test]
fn a_server_without_a_directory_shows_nothing_of_it() {
    let mut h = window([1100.0, 800.0]);
    press(&mut h, "People");
    h.state_mut().apply(Update::DirectoryOffered(false));
    h.run();
    assert!(h.query_by_label(FIND).is_none());
    assert!(h.query_by_role_and_label(Role::Button, "People").is_none());
}
