//! T543: a file of a message goes into a library, and a document of a library into a message, in the window: which room is
//! asked first, from the keyboard, on a wide window and a phone.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::library::{Change, Document, Entry, Page, TOP, Where};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, News};
use egui::accesskit::{Live, Role};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "site";
/// Shown by its name, `Gate office`.
const OFFICE: &str = "office";
const PLAN: [u8; 16] = [7; 16];

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn key(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    settle(h);
}

fn chip(file: [u8; 16], name: &str) -> FileChip {
    FileChip { file, name: name.into(), size: 10 }
}

/// Bo's message with a plan in one of three rooms.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::Library(News::Offered(true)));
    apply(&mut h, Update::Directs { offered: true, labels: BTreeMap::from([("own".to_owned(), "Notes (only you)".to_owned())]) });
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: Default::default() });
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), OFFICE.into(), "own".into()] });
    let line = Line { cursor: 5, author: BO.into(), html: "<p>the plan</p>".into(), edited: false };
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    apply(&mut h, Update::Attachments { room: ROOM.into(), files: vec![(5, vec![chip(PLAN, "Plan.pdf")])] });
    h.state_mut().take_actions();
    h
}

fn focus(h: &Harness<'_, Window>) -> String {
    let button = h.query_all_by_role(Role::Button).find(|node| node.is_focused());
    button.and_then(|node| node.accesskit_node().label()).unwrap_or_default()
}

/// Tab to the button called `label`, and press Enter.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..80 {
        if focus(h) == label {
            return key(h, Key::Enter);
        }
        key(h, Key::Tab);
    }
    panic!("Tab did not reach {label:?}");
}

/// What the window asked of the library since the last time.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Ask> {
    let actions = h.state_mut().take_actions().into_iter();
    actions.filter_map(|action| if let Action::Room(Command::Library(ask)) = action { Some(ask) } else { None }).collect()
}

fn change(change: Change) -> Ask {
    Ask::Change { room: ROOM.into(), change }
}

fn show(at: Where) -> Ask {
    Ask::Show { room: ROOM.into(), at }
}

fn folder(entry: u32, name: &str) -> Entry {
    Entry { entry, name: name.into(), by: BO.into(), at_ms: 0, document: None, deleted: None }
}

/// At its second version.
fn document(entry: u32, name: &str) -> Entry {
    Entry { document: Some(Document { version: 2, file: [2; 16], size: 10 }), ..folder(entry, name) }
}

/// The worker says what is there.
fn page(h: &mut Harness<'_, Window>, at: Where, path: &[(u32, &str)], entries: &[Entry]) {
    let path = path.iter().map(|(folder, name)| (*folder, (*name).to_owned())).collect();
    let answer = Ok(Page { path, entries: entries.to_vec(), more: false });
    apply(h, Update::Library(News::Page { room: ROOM.into(), at, after: None, answer }));
}

/// The top, with a folder and a document.
fn top(h: &mut Harness<'_, Window>) {
    page(h, Where::Folder(TOP), &[], &[folder(1, "Site"), document(2, "Gates.txt")]);
}

fn done(h: &mut Harness<'_, Window>, change: Change) {
    apply(h, Update::Library(News::Changed { room: ROOM.into(), change, answer: Ok(()) }));
}

/// The room is open, and its library.
fn library(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = chat(size);
    activate(&mut h, ROOM);
    if size == PHONE {
        activate(&mut h, "Options");
    }
    activate(&mut h, "Library");
    assert_eq!(asked(&mut h), [show(Where::Folder(TOP))]);
    top(&mut h);
    h
}

fn button(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_all_by_role(Role::Button).any(|node| node.accesskit_node().label().as_deref() == Some(label))
}

fn says(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).any(|node| node.accesskit_node().live() != Live::Off)
}

fn selected(h: &Harness<'_, Window>) -> Option<String> {
    h.state().selected_room().map(str::to_owned)
}

#[test]
fn a_file_of_a_message_is_kept_in_a_library() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size);
        activate(&mut h, ROOM);
        h.get_by_label("the plan").focus();
        settle(&mut h);
        key(&mut h, Key::Enter);
        activate(&mut h, "Keep Plan.pdf in a library");
        // Most often it is this room's. Esc leaves it, back to the message.
        assert_eq!(focus(&h), "Open Library of site");
        key(&mut h, if size == PHONE { Key::BrowserBack } else { Key::Escape });
        assert!(h.get_by_label("the plan").is_focused(), "{size:?}");
        key(&mut h, Key::Enter);
        activate(&mut h, "Keep Plan.pdf in a library");
        asked(&mut h);
        key(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [show(Where::Folder(TOP))]);
        top(&mut h);
        assert_eq!(focus(&h), "Copy here");
        // It comes along into a folder.
        activate(&mut h, "Open Site");
        asked(&mut h);
        page(&mut h, Where::Folder(1), &[(1, "Site")], &[]);
        assert_eq!(focus(&h), "Copy here");
        key(&mut h, Key::Enter);
        let made = Change::NewDocument { folder: 1, name: "Plan.pdf".into(), file: PLAN };
        assert_eq!(asked(&mut h), [change(made.clone())]);
        done(&mut h, made);
        assert!(says(&h, "The copy is here.") && !button(&h, "Copy here"));
    }
}

#[test]
fn a_document_is_sent_in_a_message_of_the_room_that_is_chosen() {
    for size in [WIDE, PHONE] {
        let mut h = library(size);
        activate(&mut h, "Options for Gates.txt");
        activate(&mut h, "Send in a message");
        assert_eq!(focus(&h), "Attach to a message to site");
        key(&mut h, if size == PHONE { Key::BrowserBack } else { Key::Escape });
        assert_eq!(focus(&h), "Options for Gates.txt");
        activate(&mut h, "Send in a message");
        asked(&mut h);
        // Nothing is attached before the room is.
        let office = h.query_all_by_role(Role::Button).rfind(|node| node.accesskit_node().label().as_deref() == Some(OFFICE)).unwrap();
        office.focus();
        settle(&mut h);
        key(&mut h, Key::Enter);
        assert!(asked(&mut h).is_empty() && focus(&h) == "Attach to a message to office");
        key(&mut h, Key::Enter);
        let attach = Ask::Attach { room: OFFICE.into(), file: [2; 16], name: "Gates.txt".into(), size: 10 };
        assert_eq!(asked(&mut h), [Ask::Close, attach]);
        assert_eq!(selected(&h).as_deref(), Some(OFFICE));
        assert!(says(&h, "Adding 1 file"));
        apply(&mut h, Update::Uploaded { room: OFFICE.into(), file: chip([3; 16], "Gates.txt") });
        assert!(!says(&h, "Adding") && h.state().pending_files(OFFICE) == [chip([3; 16], "Gates.txt")]);
    }
}

#[test]
fn a_file_that_cannot_be_attached_says_why() {
    let mut h = library(WIDE);
    activate(&mut h, "Options for Gates.txt");
    activate(&mut h, "Send in a message");
    key(&mut h, Key::Enter);
    let why = "Your storage is full.".to_owned();
    apply(&mut h, Update::Library(News::NotAttached { room: ROOM.into(), name: "Gates.txt".into(), why }));
    assert!(says(&h, "Gates.txt is not attached. Your storage is full.") && !says(&h, "Adding"));

    for number in 0..10 {
        apply(&mut h, Update::Uploaded { room: ROOM.into(), file: chip([number; 16], "Photo.jpg") });
    }
    activate(&mut h, "Library");
    top(&mut h);
    activate(&mut h, "Options for Gates.txt");
    activate(&mut h, "Send in a message");
    asked(&mut h);
    key(&mut h, Key::Enter);
    assert!(says(&h, "has 10 files already") && asked(&mut h).is_empty());
    assert_eq!(focus(&h), "Attach to a message to site");
}

#[test]
fn a_document_goes_to_another_library_and_a_persons_own_files_are_one() {
    let mut h = library(WIDE);
    activate(&mut h, "Options for Gates.txt");
    activate(&mut h, "Copy to another library");
    asked(&mut h);
    assert!(button(&h, "Library of office"));
    activate(&mut h, "Your files");
    assert_eq!(focus(&h), "Open Your files");
    key(&mut h, Key::Enter);
    assert_eq!(asked(&mut h), [Ask::Close, Ask::Show { room: "own".into(), at: Where::Folder(TOP) }]);
    assert_eq!(focus(&h), "Copy here");
    key(&mut h, Key::Enter);
    let made = Change::NewDocument { folder: TOP, name: "Gates.txt".into(), file: [2; 16] };
    assert_eq!(asked(&mut h), [Ask::Change { room: "own".into(), change: made }]);
}

#[test]
fn nothing_is_kept_without_libraries_or_when_the_file_is_not_there() {
    let mut h = chat(WIDE);
    apply(&mut h, Update::Attachments { room: ROOM.into(), files: vec![(5, vec![chip([0; 16], "Lost.pdf")])] });
    activate(&mut h, ROOM);
    h.get_by_label("the plan").focus();
    settle(&mut h);
    key(&mut h, Key::Enter);
    assert!(button(&h, "Save message") && h.query_by_label_contains("in a library").is_none());
    apply(&mut h, Update::Attachments { room: ROOM.into(), files: vec![(5, vec![chip(PLAN, "Plan.pdf")])] });
    assert!(button(&h, "Keep Plan.pdf in a library"));
    apply(&mut h, Update::Library(News::Offered(false)));
    assert!(!button(&h, "Keep Plan.pdf in a library"));
}
