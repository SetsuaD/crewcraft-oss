//! T546: the Files area also lists the documents in the libraries of all rooms: what it asks, what it shows of one, and that it
//! is saved and shown in its folder, from the keyboard, on a wide window and a phone.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::file_pages::{self, Kind, PagedFile, Place};
use crewcraft_client_core::find::Place as Message;
use crewcraft_client_core::library::{Document, Entry, Find, FoundDocument, Page, Where};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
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

/// Three rooms, one with Ana's own notes.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::Library(News::Offered(true)));
    apply(&mut h, Update::Directs { offered: true, labels: BTreeMap::from([("own".to_owned(), "Notes (only you)".to_owned())]) });
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: Default::default() });
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), OFFICE.into(), "own".into()] });
    apply(&mut h, Update::FilePagesOffered(true));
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

/// What the window asked since the last time.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let actions = h.state_mut().take_actions().into_iter();
    actions.filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).collect()
}

fn folder(entry: u32, name: &str) -> Entry {
    Entry { entry, name: name.into(), by: BO.into(), at_ms: 0, document: None, deleted: None }
}

/// At its second version.
fn document(entry: u32, name: &str) -> Entry {
    Entry { document: Some(Document { version: 2, file: [2; 16], size: 10 }), ..folder(entry, name) }
}

fn button(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_all_by_role(Role::Button).any(|node| node.accesskit_node().label().as_deref() == Some(label))
}

fn says(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).any(|node| node.accesskit_node().live() != Live::Off)
}

fn find(ask: &Find) -> Command {
    Command::Library(Ask::Find(ask.clone()))
}

/// In two folders of a room's library.
fn deep(number: u32, name: &str) -> FoundDocument {
    FoundDocument { room: OFFICE.into(), path: vec![(4, "Site".into()), (7, "North".into())], entry: document(number, name) }
}

fn found(h: &mut Harness<'_, Window>, ask: &Find, documents: Vec<FoundDocument>, more: bool) {
    apply(h, Update::Library(News::Found { ask: ask.clone(), answer: Ok((documents, more)) }));
}

/// The Files area, with what the libraries have.
fn libraries(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = chat(size);
    activate(&mut h, "Files");
    asked(&mut h);
    activate(&mut h, "In libraries");
    assert_eq!(asked(&mut h), [find(&Find::default())]);
    assert!(says(&h, "Loading files"));
    h
}

#[test]
fn a_document_of_a_library_is_found_saved_and_shown_where_it_is() {
    for size in [WIDE, PHONE] {
        let mut h = libraries(size);
        let own = FoundDocument { room: "own".into(), path: vec![], entry: document(1, "List.txt") };
        found(&mut h, &Find::default(), vec![deep(9, "Gates.txt"), own], false);
        assert!(says(&h, "2 files."));
        assert!(h.query_by_label_contains("in Library of office / Site / North, version 2, bo@example.org").is_some());
        assert!(h.query_by_label_contains("in Your files, version 2").is_some());
        activate(&mut h, "Save Gates.txt");
        assert_eq!(asked(&mut h), [Command::Save { file: [2; 16], size: 10, name: "Gates.txt".into(), to: None }]);
        activate(&mut h, "Show in library Gates.txt");
        let shown = Command::Library(Ask::Show { room: OFFICE.into(), at: Where::Folder(7) });
        assert_eq!(asked(&mut h).iter().filter(|asked| matches!(asked, Command::Library(_))).collect::<Vec<_>>(), [&shown]);
        assert_eq!(h.state().selected_room(), Some(OFFICE));
        let path = vec![(4, "Site".to_owned()), (7, "North".to_owned())];
        let answer = Ok(Page { path, entries: vec![folder(8, "Old"), document(9, "Gates.txt")], more: false });
        apply(&mut h, Update::Library(News::Page { room: OFFICE.into(), at: Where::Folder(7), after: None, answer }));
        assert_eq!(focus(&h), "Options for Gates.txt", "{size:?}");
    }
}

#[test]
fn the_words_the_kind_and_the_room_go_along_from_one_list_to_the_other() {
    let mut h = libraries(WIDE);
    found(&mut h, &Find::default(), vec![], false);
    assert!(says(&h, "No files in your libraries yet."));
    h.get_by_label("Search files").focus();
    settle(&mut h);
    h.get_by_label("Search files").type_text(" gate");
    settle(&mut h);
    key(&mut h, Key::Enter);
    let gate = Find { text: "gate".into(), ..Find::default() };
    assert_eq!(asked(&mut h), [find(&gate)]);
    activate(&mut h, "Documents");
    let documents = Find { kind: Kind::Documents, ..gate.clone() };
    assert_eq!(asked(&mut h), [find(&documents)]);
    // What was asked before is no answer to this.
    found(&mut h, &gate, vec![deep(9, "Gates.png")], false);
    assert!(!button(&h, "Save Gates.png"));
    found(&mut h, &documents, vec![], false);
    assert!(says(&h, "No files match."));
    // The same is asked of the messages; what the libraries say then is not shown there.
    activate(&mut h, "In messages");
    let ask = file_pages::Ask { text: "gate".into(), kind: Kind::Documents, ..file_pages::Ask::default() };
    assert_eq!(asked(&mut h), [Command::FindFiles(ask.clone())]);
    found(&mut h, &documents, vec![deep(9, "Gates.txt")], false);
    assert!(!button(&h, "Save Gates.txt") && says(&h, "Loading files"));
    let place = Place { message: Message { sent_ms: 0, room: ROOM.into(), cursor: 3 }, nth: 0 };
    let sent = PagedFile { place, file: [5; 16], sender: BO.into(), name: "Sent.txt".into(), size: 3 };
    apply(&mut h, Update::FilePage { ask, answer: Ok((vec![sent], false)) });
    assert!(button(&h, "Show message with Sent.txt"));
    // The area opens with the messages.
    activate(&mut h, "In libraries");
    activate(&mut h, "Chat");
    asked(&mut h);
    activate(&mut h, "Files");
    assert_eq!(asked(&mut h), [Command::FindFiles(file_pages::Ask::default())]);
}

#[test]
fn older_documents_follow_and_a_failure_can_be_tried_again() {
    let mut h = libraries(PHONE);
    let first = deep(9, "Gates.txt");
    found(&mut h, &Find::default(), vec![first.clone()], true);
    activate(&mut h, "Show older files");
    let next = Find { after: Some(first.spot()), ..Find::default() };
    assert_eq!(asked(&mut h), [find(&next)]);
    apply(&mut h, Update::Library(News::Found { ask: next.clone(), answer: Err("Not connected.".into()) }));
    assert!(says(&h, "Not connected.") && button(&h, "Save Gates.txt"));
    activate(&mut h, "Try again");
    assert_eq!(asked(&mut h), [find(&next)]);
    found(&mut h, &next, vec![deep(3, "Doors.txt")], false);
    assert!(says(&h, "2 files.") && !button(&h, "Show older files"));
}

#[test]
fn a_server_without_libraries_offers_no_choice() {
    let mut h = chat(WIDE);
    apply(&mut h, Update::Library(News::Offered(false)));
    activate(&mut h, "Files");
    assert!(button(&h, "Refresh files") && !button(&h, "In libraries"));
}
