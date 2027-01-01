//! T645 in the window: the tabs of a room are made, opened, put in order and removed by keyboard, and its notes are written in the
//! conversation's place, without words being lost.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::meeting_notes::Notes;
use crewcraft_client_core::tabs::{Document, Shows, Tab, TabAsk, Tabs, Target};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::library::{Document as Kept, Entry, Page, Where};
use crewcraft_ui_model::tabs::{Ask, News};
use crewcraft_ui_model::{Command, library};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ROOM: &str = "yard";
const OTHER: &str = "workshop";
const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const BO: &str = "bo@example.org";

type Harnessed = Harness<'static, Window>;

fn tab(id: u32, name: &str, shows: Shows) -> Tab {
    Tab { id, name: name.into(), by: BO.into(), shows }
}

fn document(name: &str) -> Shows {
    let document = Document { folder: 4, file: [9; 16], size: 900, name: name.into() };
    Shows::Document { entry: 6, document: Some(document) }
}

fn three() -> Vec<Tab> {
    vec![tab(1, "Map", Shows::Page("https://example.org/map".into())), tab(2, "Gate", document("gate.txt")), tab(5, "Snags", Shows::Notes)]
}

fn window(size: [f32; 2], tabs: Vec<Tab>, may_change: bool) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    for update in [
        Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into(), OTHER.into()] },
        Update::Library(library::News::Offered(true)),
        Update::Tabs(News::Offered(true)),
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    assert!(h.state_mut().open_notified(ROOM));
    tell(&mut h, News::All { room: ROOM.into(), tabs: Tabs { may_change, tabs } });
    h.state_mut().take_actions();
    h
}

fn tell(h: &mut Harnessed, news: News) {
    h.state_mut().apply(Update::Tabs(news));
    h.run();
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    key(h, Key::Enter);
}

fn write(h: &mut Harnessed, label: &str, text: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    h.get_by_label(label).type_text(text);
    h.run();
}

fn focused(h: &Harnessed, label: &str) -> bool {
    h.query_by_label(label).is_some_and(|node| node.is_focused())
}

/// What the window asked about tabs.
fn asked(h: &mut Harnessed) -> Vec<Ask> {
    let ask = |action| if let Action::Room(Command::Tabs(ask)) = action { Some(ask) } else { None };
    h.state_mut().take_actions().into_iter().filter_map(ask).collect()
}

fn change(change: TabAsk) -> Vec<Ask> {
    vec![Ask::Change { room: ROOM.into(), change }]
}

/// The server did `done`, and has `tabs` now.
fn done(h: &mut Harnessed, done: TabAsk, tabs: Vec<Tab>) {
    tell(h, News::All { room: ROOM.into(), tabs: Tabs { may_change: true, tabs } });
    tell(h, News::Changed { room: ROOM.into(), change: done, answer: Ok(()) });
}

fn notes(version: u64, text: &str) -> Notes {
    Notes { version, by: BO.into(), at_ms: 1_800_000_000_000, text: text.into() }
}

fn told(h: &mut Harnessed, notes: Notes) {
    tell(h, News::Notes { room: ROOM.into(), tab: 5, answer: Ok(notes) });
}

#[test]
fn the_first_tab_is_made_from_the_options() {
    let mut h = window(WIDE, Vec::new(), true);
    assert!(h.query_by_label("Add a tab").is_none());
    press(&mut h, "Options");
    press(&mut h, "Add a tab");
    assert!(focused(&h, "Name"));
    write(&mut h, "Name", " Map ");
    write(&mut h, "Address", "two words");
    key(&mut h, Key::Enter);
    assert!(h.query_by_label_contains("Write the address of a web page").is_some() && focused(&h, "Address"));
    assert_eq!(asked(&mut h), []);
    write(&mut h, "Address", "example.org/map");
    key(&mut h, Key::Enter);
    let add = TabAsk::Add { name: "Map".into(), target: Target::Page("https://example.org/map".into()) };
    assert_eq!(asked(&mut h), change(add.clone()));
    // Not again before the answer.
    press(&mut h, "Add");
    assert_eq!(asked(&mut h), []);
    done(&mut h, add, three()[..1].to_vec());
    assert!(h.query_by_label("Map is a tab now.").is_some() && focused(&h, "Name"));
    press(&mut h, "Shared notes");
    write(&mut h, "Name", "Snags");
    press(&mut h, "Add");
    assert_eq!(asked(&mut h), change(TabAsk::Add { name: "Snags".into(), target: Target::Notes }));
    let refused = TabAsk::Add { name: "Snags".into(), target: Target::Notes };
    tell(&mut h, News::Changed { room: ROOM.into(), change: refused, answer: Err("No room for it.".into()) });
    assert!(h.query_by_label("No room for it.").is_some() && focused(&h, "Name"));
    key(&mut h, Key::Escape);
    assert!(focused(&h, "Edit tabs"));
}

#[test]
fn tabs_are_put_in_order_renamed_and_removed_by_keyboard() {
    let mut h = window(WIDE, three(), true);
    press(&mut h, "Edit tabs");
    press(&mut h, "Down, Map");
    assert_eq!(asked(&mut h), change(TabAsk::Move { tab: 1, place: 1 }));
    key(&mut h, Key::Enter);
    assert_eq!(asked(&mut h), []);
    let [map, gate, snags] = &three()[..] else { panic!() };
    done(&mut h, TabAsk::Move { tab: 1, place: 1 }, vec![gate.clone(), map.clone(), snags.clone()]);
    assert!(focused(&h, "Down, Map"));
    key(&mut h, Key::Enter);
    assert_eq!(asked(&mut h), change(TabAsk::Move { tab: 1, place: 2 }));
    done(&mut h, TabAsk::Move { tab: 1, place: 2 }, vec![gate.clone(), snags.clone(), map.clone()]);
    // It is the last one: there is no further down.
    assert!(focused(&h, "Up, Map"));

    press(&mut h, "Rename, Gate");
    assert!(focused(&h, "New name"));
    write(&mut h, "New name", "North gate");
    key(&mut h, Key::Enter);
    let rename = TabAsk::Rename { tab: 2, name: "North gate".into() };
    assert_eq!(asked(&mut h), change(rename.clone()));
    let gate = Tab { name: "North gate".into(), ..gate.clone() };
    done(&mut h, rename, vec![gate.clone(), snags.clone(), map.clone()]);
    assert!(focused(&h, "Rename, North gate"));

    press(&mut h, "Remove, Snags");
    assert!(focused(&h, "Keep it") && h.query_by_label_contains("notes are deleted for everybody").is_some());
    key(&mut h, Key::Escape);
    assert!(focused(&h, "Remove, Snags") && asked(&mut h).is_empty());
    key(&mut h, Key::Enter);
    press(&mut h, "Remove it");
    assert_eq!(asked(&mut h), change(TabAsk::Remove { tab: 5 }));
    done(&mut h, TabAsk::Remove { tab: 5 }, vec![gate, map.clone()]);
    assert!(focused(&h, "Close"));
    key(&mut h, Key::Enter);
    assert!(focused(&h, "Edit tabs") && h.query_by_label("Snags, notes").is_none());
}

#[test]
fn a_tab_opens_what_it_shows() {
    let mut tabs = three();
    tabs.push(tab(7, "Old", Shows::Document { entry: 8, document: None }));
    tabs.push(tab(8, "Plan", document("plan.png")));
    let mut h = window(WIDE, tabs, false);
    assert!(h.query_by_label("Edit tabs").is_none());
    press(&mut h, "Map, web page");
    assert!(matches!(&h.state_mut().take_actions()[..], [Action::OpenLink { address }] if address == "https://example.org/map"));
    press(&mut h, "Old, document that is gone");
    assert!(h.query_by_label_contains("in the library no longer").is_some());
    press(&mut h, "Plan, document plan.png");
    assert!(h.state_mut().take_actions().iter().any(|action| matches!(action, Action::Room(Command::Preview { file, .. }) if *file == [9; 16])));
    key(&mut h, Key::Escape);
    h.run();
    assert!(focused(&h, "Plan, document plan.png"));
    press(&mut h, "Gate, document gate.txt");
    let folder = |action: &Action| matches!(action, Action::Room(Command::Library(library::Ask::Show { at: Where::Folder(4), .. })));
    assert!(h.state_mut().take_actions().iter().any(folder));
}

#[test]
fn notes_are_written_and_saved_when_they_are_left() {
    let mut h = window(WIDE, three(), true);
    press(&mut h, "Snags, notes");
    assert_eq!(asked(&mut h), [Ask::Notes { room: ROOM.into(), tab: 5 }]);
    told(&mut h, notes(1, "Hinge"));
    assert!(focused(&h, "Back to the messages"));
    write(&mut h, "Notes", "Hinges");
    told(&mut h, notes(2, "Hinge\nLock"));
    key(&mut h, Key::Escape);
    let save = |version, text: &str| Ask::SaveNotes { room: ROOM.into(), tab: 5, version, text: text.into() };
    assert_eq!(asked(&mut h), [save(2, "Hinges\nLock")]);
    tell(&mut h, News::NotesSaved { room: ROOM.into(), tab: 5, answer: Ok(notes(3, "Hinges\nLock")) });
    assert_eq!(asked(&mut h), [Ask::CloseNotes]);
    h.run();
    assert!(focused(&h, "Snags, notes"));
}

#[test]
fn notes_that_cannot_be_saved_stay_when_another_room_is_opened() {
    let mut h = window(WIDE, three(), true);
    press(&mut h, "Snags, notes");
    told(&mut h, notes(1, "Hinge"));
    write(&mut h, "Notes", "Hinges");
    assert!(h.state_mut().open_notified(OTHER));
    h.run();
    let saves = |h: &mut Harnessed| asked(h).iter().filter(|ask| matches!(ask, Ask::SaveNotes { .. })).count();
    assert_eq!(saves(&mut h), 1);
    tell(&mut h, News::NotesSaved { room: ROOM.into(), tab: 5, answer: Err(Some("It is too long.".into())) });
    assert!(h.query_by_label_contains("The notes Snags are not saved. It is too long.").is_some());
    assert!(h.state_mut().open_notified(ROOM));
    h.run();
    assert!(h.get_by_label("Notes").value().unwrap().contains("Hinges"));
}

#[test]
fn who_may_not_write_in_the_room_only_reads_its_notes() {
    let mut h = window(WIDE, three(), false);
    press(&mut h, "Snags, notes");
    told(&mut h, notes(1, "Hinge"));
    assert!(h.query_by_label("Hinge").is_some() && h.query_by_label("Notes").is_none() && h.query_by_label("Save the notes").is_none());
}

#[test]
fn on_a_phone_the_tabs_are_among_the_options() {
    let mut h = window(PHONE, three(), true);
    assert!(h.query_by_label("Snags, notes").is_none());
    press(&mut h, "Options");
    press(&mut h, "Snags, notes");
    told(&mut h, notes(1, "Hinge"));
    key(&mut h, Key::BrowserBack);
    assert!(h.query_by_label("Notes").is_none() && asked(&mut h).contains(&Ask::CloseNotes));
    h.run();
    assert!(focused(&h, "Snags, notes"));
    press(&mut h, "Edit tabs");
    key(&mut h, Key::BrowserBack);
    assert!(h.query_by_label("Name").is_none() && focused(&h, "Edit tabs"));
    // From the box that goes anywhere, with the options closed.
    press(&mut h, "Options");
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    h.run();
    write(&mut h, "Room, person or command", "change a tab");
    key(&mut h, Key::Enter);
    assert!(focused(&h, "Name"));
    key(&mut h, Key::Escape);
    assert!(focused(&h, "Options"));
}

#[test]
fn a_long_name_goes_to_the_next_line_and_no_further() {
    let long = "Who has which key for the building, the store and the yard gate";
    let mut h = window(PHONE, vec![tab(1, "Delivery times", Shows::Notes), tab(2, "Snags", Shows::Notes), tab(3, long, Shows::Notes)], true);
    press(&mut h, "Options");
    let place = |label: &str| h.get_by_label(label).rect();
    let (first, last) = (place("Delivery times, notes"), place(&format!("{long}, notes")));
    assert!(last.top() >= first.bottom() && last.height() == first.height() && last.right() <= PHONE[0]);
}

#[test]
fn a_document_becomes_a_tab_in_the_library() {
    let mut h = window(WIDE, Vec::new(), true);
    press(&mut h, "Library");
    let kept = Kept { version: 1, file: [9; 16], size: 900 };
    let entry = Entry { entry: 6, name: "gate.txt".into(), by: BO.into(), at_ms: 1, document: Some(kept), deleted: None };
    let page = Page { path: Vec::new(), entries: vec![entry], more: false };
    let news = library::News::Page { room: ROOM.into(), at: Where::Folder(0), after: None, answer: Ok(page) };
    h.state_mut().apply(Update::Library(news));
    h.run();
    press(&mut h, "Options for gate.txt");
    press(&mut h, "Make a tab");
    assert!(focused(&h, "Name"));
    key(&mut h, Key::Enter);
    let add = TabAsk::Add { name: "gate.txt".into(), target: Target::Document(6) };
    assert_eq!(asked(&mut h), change(add.clone()));
    done(&mut h, add, vec![tab(1, "gate.txt", document("gate.txt"))]);
    assert!(h.query_by_label("Name").is_none() && h.state().announcement().is_some_and(|said| said.contains("is a tab now")));
}
