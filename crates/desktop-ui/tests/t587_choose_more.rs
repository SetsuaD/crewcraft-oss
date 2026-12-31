//! T587: the computer's file chooser also for a room's library, the next version of a document, a shared document and the
//! person's picture; and a typed path for each where there is no chooser.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use crewcraft_client_core::directory::{Card, DirectoryAnswer, DirectoryAsk, Entry as Person};
use crewcraft_client_core::library::{Document, Entry, Page, TOP, Where};
use crewcraft_client_core::library_shares::{Ask as Links, Shared};
use crewcraft_desktop_ui::{Action, FilesFor, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, LinkAnswer, News, Put};
use egui::Key;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ANA: &str = "ana@example.org";
const ROOM: &str = "site";
const SHARE: [u8; 16] = [1; 16];
const DOCUMENT: Document = Document { version: 2, file: [2; 16], size: 10 };

type Harnessed = Harness<'static, Window>;

fn apply(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    h.run();
    h.run();
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run();
    key(h, Key::Enter);
}

/// The button or field called `label` has the keyboard.
fn at(h: &Harnessed, label: &str) -> bool {
    h.query_all_by_label(label).any(|node| node.is_focused())
}

fn window() -> Harnessed {
    let mut h = Harness::builder()
        .with_size([1100.0, 800.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let updates = [
        Update::Enrolled { server: "chat.example.org:7443".into() },
        Update::ChoosesFiles,
        Update::Library(News::Offered(true)),
        Update::DirectoryOffered(true),
        Update::PicturesOffered(true),
        Update::Directs { offered: true, labels: BTreeMap::new() },
        Update::ArchivedRooms { offered: true, rooms: Default::default() },
        Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into()] },
    ];
    updates.into_iter().for_each(|update| apply(&mut h, update));
    h.state_mut().take_actions();
    h
}

fn library() -> Harnessed {
    let mut h = window();
    press(&mut h, "Library");
    let entry = Entry { entry: 2, name: "Gates.txt".into(), by: ANA.into(), at_ms: 0, document: Some(DOCUMENT), deleted: None };
    let answer = Ok(Page { path: vec![], entries: vec![entry], more: false });
    apply(&mut h, Update::Library(News::Page { room: ROOM.into(), at: Where::Folder(TOP), after: None, answer }));
    h.state_mut().take_actions();
    h
}

fn shared() -> Harnessed {
    let mut h = window();
    let link = format!("crewcraft://share?server=chat.example.org:7443&share={:032x}", u128::from_be_bytes(SHARE));
    assert!(h.state_mut().open_place(&link));
    let shared =
        Shared { name: "Gates.txt".into(), document: DOCUMENT, may_save: true, by: ANA.into(), at_ms: 0, until_ms: 0, shared_by: ANA.into() };
    let answer = Ok(LinkAnswer::Shared(Box::new(shared)));
    apply(&mut h, Update::Library(News::Share { ask: Links::Open { share: SHARE }, answer }));
    h.state_mut().take_actions();
    h
}

fn own_card() -> Harnessed {
    let mut h = window();
    read_own_card(&mut h);
    h
}

fn read_own_card(h: &mut Harnessed) {
    press(h, "People");
    press(h, "Your card");
    let card = Card { person: Person { address: ANA.into(), details: Default::default() }, ..Card::default() };
    let answer = Ok(Some(DirectoryAnswer::Card(Box::new(card))));
    apply(h, Update::Directory { ask: DirectoryAsk::Card { address: ANA.into() }, answer });
    h.state_mut().take_actions();
}

fn files(count: usize) -> Vec<PathBuf> {
    (0..count).map(|number| std::env::temp_dir().join(format!("plan-{number}.pdf"))).collect()
}

fn put(put: Put, path: PathBuf) -> Action {
    Action::Room(Command::Library(Ask::Put { room: ROOM.into(), put, path }))
}

fn for_library(put: Put) -> FilesFor {
    FilesFor::Library { room: ROOM.into(), put }
}

#[test]
fn files_chosen_for_a_library_go_there() {
    let mut h = library();
    let new = Put::New { folder: TOP };
    press(&mut h, "Add file");
    assert_eq!(h.state_mut().take_actions(), [Action::ChooseFiles(for_library(new))]);
    assert!(at(&h, "Add file") && h.query_by_label("Path of the file to add").is_none());
    apply(&mut h, Update::FilesChosen { wanted: for_library(new), files: files(2) });
    let sent: Vec<Action> = files(2).into_iter().map(|path| put(new, path)).collect();
    assert_eq!(h.state_mut().take_actions(), sent);
    h.get_by_label("Adding 2 files...");

    // One file is the next version of a document.
    press(&mut h, "Options for Gates.txt");
    press(&mut h, "New version");
    let next = Put::Version { entry: 2, seen: 2 };
    assert_eq!(h.state_mut().take_actions(), [Action::ChooseFiles(for_library(next))]);
    assert!(!for_library(next).several() && for_library(new).several());
    apply(&mut h, Update::FilesChosen { wanted: for_library(next), files: files(2) });
    assert_eq!(h.state_mut().take_actions(), [put(next, files(1).remove(0))]);
}

#[test]
fn a_shared_document_gets_the_file_that_was_chosen() {
    let mut h = shared();
    let next = Put::Share { share: SHARE, seen: 2 };
    press(&mut h, "Save a new version");
    assert_eq!(h.state_mut().take_actions(), [Action::ChooseFiles(for_library(next))]);
    apply(&mut h, Update::FilesChosen { wanted: for_library(next), files: files(1) });
    assert_eq!(h.state_mut().take_actions(), [put(next, files(1).remove(0))]);
    h.get_by_label("Sending your version...");
}

#[test]
fn a_picture_is_chosen_too() {
    let mut h = own_card();
    press(&mut h, "Add a picture");
    assert_eq!(h.state_mut().take_actions(), [Action::ChooseFiles(FilesFor::Picture)]);
    assert!(at(&h, "Add a picture"));
    apply(&mut h, Update::FilesChosen { wanted: FilesFor::Picture, files: files(1) });
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::SetPicture { path: files(1).pop() })]);
    apply(&mut h, Update::PictureSet(Ok(())));
    h.get_by_label("Your picture is saved.");
}

#[test]
fn without_a_chooser_each_asks_for_a_path() {
    let next = Put::Version { entry: 2, seen: 2 };
    let share = Put::Share { share: SHARE, seen: 2 };
    let asks = [
        (library(), for_library(Put::New { folder: TOP }), "Path of the file to add"),
        (library(), for_library(next), "Path of the new version"),
        (shared(), for_library(share), "Path of the new version"),
        (own_card(), FilesFor::Picture, "Path of the picture"),
    ];
    for (mut h, wanted, field) in asks {
        apply(&mut h, Update::NoFileChooser(wanted.clone()));
        assert!(at(&h, field), "{wanted:?}");
        // From now on it is so from the start.
        key(&mut h, Key::Escape);
        assert!(h.query_by_label(field).is_none(), "{wanted:?}");
        h.state_mut().take_actions();
        let button = match wanted {
            FilesFor::Picture => "Add a picture",
            FilesFor::Library { put: Put::New { .. }, .. } => "Add file",
            FilesFor::Library { put: Put::Share { .. }, .. } => "Save a new version",
            _ => "New version",
        };
        press(&mut h, button);
        assert!(at(&h, field) && h.state_mut().take_actions().is_empty(), "{wanted:?}");
    }

    // Nobody is there any more: nothing opens later either.
    for wanted in [for_library(Put::New { folder: TOP }), for_library(share), FilesFor::Picture] {
        let mut h = window();
        apply(&mut h, Update::NoFileChooser(wanted));
        press(&mut h, "Library");
        assert!(h.query_all_by_label_contains("Path of the").next().is_none());
        read_own_card(&mut h);
        assert!(h.query_all_by_label_contains("Path of the").next().is_none());
    }
}
