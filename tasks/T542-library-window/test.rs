//! T542: a room's library in the window, on a wide one and a phone, from the keyboard: opening folders, changing what is
//! there, the versions of a document, the bin, and files on their way to it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewcraft_client_core::library::{Change, Document, Entry, Page, TOP, Version, Where};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, News, NotPut, Put};
use egui::accesskit::{Live, Role};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "site";
const SITE: Where = Where::Folder(1);

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
}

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

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::Library(News::Offered(true)));
    apply(&mut h, Update::Directs { offered: true, labels: BTreeMap::from([("own".to_owned(), "Notes (only you)".to_owned())]) });
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: Default::default() });
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), "own".into()] });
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

fn type_text(h: &mut Harness<'_, Window>, text: &str) {
    let field = h.query_all_by_role(Role::TextInput).find(|node| node.is_focused()).unwrap();
    field.type_text(text);
    settle(h);
    key(h, Key::Enter);
}

fn announced(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).any(|node| node.accesskit_node().live() == Live::Polite)
}

fn button(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some()
}

fn back(h: &mut Harness<'_, Window>, size: [f32; 2]) {
    key(h, if size == PHONE { Key::BrowserBack } else { Key::Escape });
}

#[test]
fn folders_are_opened_and_left_from_the_keyboard() {
    for size in [WIDE, PHONE] {
        let mut h = library(size);
        assert!(announced(&h, "2 entries.") && h.query_by_label_contains("Version 2, bo@example.org").is_some());
        assert_eq!(focus(&h), "Close library");
        activate(&mut h, "Open Site");
        assert_eq!(asked(&mut h), [show(SITE)]);
        assert!(announced(&h, "Reading the library..."));
        page(&mut h, SITE, &[(1, "Site")], &[folder(3, "Plans"), folder(4, "Photos")]);
        assert_eq!(focus(&h), "Open Plans");
        key(&mut h, Key::Enter);
        page(&mut h, Where::Folder(3), &[(1, "Site"), (3, "Plans")], &[]);
        assert!(announced(&h, "Nothing is here yet.") && focus(&h) == "Close library");
        asked(&mut h);
        activate(&mut h, "Site, folder above");
        assert_eq!(asked(&mut h), [show(SITE)]);
        page(&mut h, SITE, &[(1, "Site")], &[folder(3, "Plans")]);
        activate(&mut h, "Open Plans");
        page(&mut h, Where::Folder(3), &[(1, "Site"), (3, "Plans")], &[]);
        asked(&mut h);
        key(&mut h, Key::Escape);
        assert_eq!(asked(&mut h), [show(SITE)]);
        // What the worker says of a folder that was left is not shown.
        top(&mut h);
        assert!(announced(&h, "Reading the library..."));
        page(&mut h, SITE, &[(1, "Site")], &[folder(3, "Plans")]);
        // Back goes up a folder, and from the top to the conversation.
        back(&mut h, size);
        assert_eq!(asked(&mut h), [show(Where::Folder(TOP))]);
        top(&mut h);
        back(&mut h, size);
        assert_eq!(asked(&mut h), [Ask::Close]);
        assert_eq!(focus(&h), "Library");
        assert!(!button(&h, "Close library"));
    }

    // One's own notes have one's own files; opening a room puts the library away.
    let mut h = chat(WIDE);
    activate(&mut h, "Notes (only you)");
    activate(&mut h, "Your files");
    assert!(h.query_by_label("Your files").is_some() && button(&h, "Close library"));
    asked(&mut h);
    activate(&mut h, ROOM);
    assert!(!button(&h, "Close library") && button(&h, "Library"));
    assert_eq!(asked(&mut h), [Ask::Close]);
    apply(&mut h, Update::Library(News::Offered(false)));
    assert!(!button(&h, "Library"));
}

#[test]
fn an_entry_is_made_renamed_moved_copied_and_deleted() {
    for size in [WIDE, PHONE] {
        let mut h = library(size);
        activate(&mut h, "New folder");
        type_text(&mut h, " Photos ");
        let made = Change::NewFolder { folder: TOP, name: "Photos".into() };
        assert_eq!(asked(&mut h), [change(made.clone())]);
        // Refused: the form stays, with what was typed.
        let refused = News::Changed { room: ROOM.into(), change: made.clone(), answer: Err("That name is taken.".into()) };
        apply(&mut h, Update::Library(refused));
        top(&mut h);
        assert!(announced(&h, "That name is taken."));
        key(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [change(made.clone())]);
        done(&mut h, made);
        page(&mut h, Where::Folder(TOP), &[], &[folder(5, "Photos"), folder(1, "Site"), document(2, "Gates.txt")]);
        assert!(announced(&h, "The folder is made.") && focus(&h) == "New folder");

        activate(&mut h, "Options for Gates.txt");
        activate(&mut h, "Rename");
        type_text(&mut h, "2");
        let renamed = Change::Rename { entry: 2, name: "Gates.txt2".into() };
        assert_eq!(asked(&mut h), [change(renamed.clone())]);
        done(&mut h, renamed);
        page(&mut h, Where::Folder(TOP), &[], &[folder(1, "Site"), document(2, "Gates.txt2")]);
        assert_eq!(focus(&h), "Options for Gates.txt2");

        // Taken up here, and put down in another folder.
        for (word, here, put) in [
            ("Move", "Move here", Change::Move { entry: 2, folder: 1 }),
            ("Copy", "Copy here", Change::NewDocument { folder: 1, name: "Gates.txt2".into(), file: [2; 16] }),
        ] {
            activate(&mut h, word);
            assert_eq!(focus(&h), here);
            activate(&mut h, "Open Site");
            page(&mut h, SITE, &[(1, "Site")], &[]);
            assert_eq!(focus(&h), here);
            asked(&mut h);
            key(&mut h, Key::Enter);
            assert_eq!(asked(&mut h), [change(put.clone())]);
            done(&mut h, put);
            page(&mut h, SITE, &[(1, "Site")], &[document(2, "Gates.txt2")]);
            assert!(!button(&h, here) && focus(&h).ends_with("Gates.txt2"));
            activate(&mut h, "All folders");
            page(&mut h, Where::Folder(TOP), &[], &[folder(1, "Site"), document(2, "Gates.txt2")]);
            activate(&mut h, "Options for Gates.txt2");
        }

        // Deleted after a question, whose safe answer has the focus.
        activate(&mut h, "Delete");
        assert_eq!(focus(&h), "Keep it");
        back(&mut h, size);
        assert_eq!(focus(&h), "Options for Gates.txt2");
        activate(&mut h, "Delete");
        asked(&mut h);
        activate(&mut h, "Delete it");
        let deleted = Change::Delete { entry: 2 };
        assert_eq!(asked(&mut h), [change(deleted.clone())]);
        done(&mut h, deleted);
        page(&mut h, Where::Folder(TOP), &[], &[folder(1, "Site")]);
        assert!(announced(&h, "It can be restored from the bin") && focus(&h) == "Open Site");

        activate(&mut h, "Bin");
        page(&mut h, Where::Bin, &[], &[Entry { deleted: Some((0, BO.into())), ..document(2, "Gates.txt2") }]);
        assert!(h.query_by_label_contains("Deleted by bo@example.org").is_some() && !button(&h, "Options for Gates.txt2"));
        asked(&mut h);
        activate(&mut h, "Restore Gates.txt2");
        assert_eq!(asked(&mut h), [change(Change::Restore { entry: 2 })]);
    }
}

#[test]
fn a_document_has_its_versions_and_gets_another() {
    let mut h = library(WIDE);
    activate(&mut h, "Options for Gates.txt");
    activate(&mut h, "Versions");
    assert_eq!(asked(&mut h), [Ask::Versions { room: ROOM.into(), entry: 2 }]);
    let version = |number: u16| Version { number, file: [u8::try_from(number).unwrap(); 16], size: 10, by: BO.into(), at_ms: 0 };
    apply(&mut h, Update::Library(News::Versions { room: ROOM.into(), entry: 2, answer: Ok(vec![version(2), version(1)]) }));
    assert!(announced(&h, "2 versions, the newest first.") && focus(&h) == "Hide versions");
    assert!(!button(&h, "Use again, version 2"));
    activate(&mut h, "Save version 1");
    let saved = Command::Save { file: [1; 16], size: 10, name: "Gates.txt".into(), to: None };
    assert!(h.state_mut().take_actions().iter().any(|action| matches!(action, Action::Room(command) if *command == saved)));
    activate(&mut h, "Use again, version 1");
    assert_eq!(asked(&mut h), [change(Change::NewVersion { entry: 2, seen: 2, file: [1; 16] })]);
    done(&mut h, Change::NewVersion { entry: 2, seen: 2, file: [1; 16] });
    top(&mut h);
    assert_eq!(focus(&h), "Options for Gates.txt");

    let path = if cfg!(windows) { r"C:\plans\new gates.txt" } else { "/plans/new gates.txt" };
    activate(&mut h, "New version");
    type_text(&mut h, "gates.txt");
    assert!(announced(&h, "full path") && asked(&mut h).is_empty());
    h.query_all_by_role(Role::TextInput).find(|node| node.is_focused()).unwrap();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    settle(&mut h);
    type_text(&mut h, path);
    let put = Put::Version { entry: 2, seen: 2 };
    assert_eq!(asked(&mut h), [Ask::Put { room: ROOM.into(), put, path: PathBuf::from(path) }]);
    assert!(announced(&h, "Adding 1 file..."));

    // Somebody else deleted it meanwhile: its options go, and the focus is somewhere.
    page(&mut h, Where::Folder(TOP), &[], &[folder(1, "Site")]);
    assert_eq!(focus(&h), "Close library");
}

#[test]
fn files_go_into_the_folder_that_is_shown() {
    let mut h = library(WIDE);
    let path = if cfg!(windows) { r"C:\plans\Gates.txt" } else { "/plans/Gates.txt" };
    activate(&mut h, "Add file");
    type_text(&mut h, path);
    let put = Put::New { folder: TOP };
    assert_eq!(asked(&mut h), [Ask::Put { room: ROOM.into(), put, path: PathBuf::from(path) }]);
    let news = |answer| Update::Library(News::Put { room: ROOM.into(), name: "Gates.txt".into(), answer });
    // The folder has one of that name: it can become its next version.
    apply(&mut h, news(Err(NotPut::Taken { entry: 2, seen: 2, file: [9; 16] })));
    assert!(announced(&h, "There is a document called Gates.txt already.") && !announced(&h, "Adding"));
    activate(&mut h, "Save as next version");
    assert_eq!(asked(&mut h), [change(Change::NewVersion { entry: 2, seen: 2, file: [9; 16] })]);
    assert!(!button(&h, "Leave it out"));
    done(&mut h, Change::NewVersion { entry: 2, seen: 2, file: [9; 16] });
    apply(&mut h, news(Err(NotPut::Refused("Your storage is full.".into()))));
    assert!(announced(&h, "Gates.txt is not in the library. Your storage is full."));

    // One that was stopped is not on its way any more. A dropped file goes into the library, not to the next message.
    h.input_mut().dropped_files.push(Arc::new(Dropped(PathBuf::from(path))));
    h.run_ok();
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::Library(Ask::Put { room: ROOM.into(), put, path: PathBuf::from(path) }))]);
    assert!(announced(&h, "Adding 1 file..."));
    apply(&mut h, news(Err(NotPut::Stopped)));
    assert!(!announced(&h, "Adding"));

    // With the page closed it is said all the same.
    activate(&mut h, "Close library");
    apply(&mut h, news(Ok(())));
    assert!(announced(&h, "Library of site: Gates.txt is there now."));

    // On a phone they come from its own pickers.
    let mut h = chat(PHONE);
    apply(&mut h, Update::PicksFiles);
    activate(&mut h, ROOM);
    activate(&mut h, "Options");
    activate(&mut h, "Library");
    top(&mut h);
    h.state_mut().take_actions();
    for (label, photos) in [("Add photo", true), ("Add file", false)] {
        activate(&mut h, label);
        let actions = h.state_mut().take_actions();
        let picks = |action: &Action| matches!(action, Action::PickForLibrary { room, put: Put::New { folder: TOP }, photos: of } if room == ROOM && *of == photos);
        assert!(actions.iter().any(picks), "{actions:?}");
    }
    apply(&mut h, Update::Library(News::Adding { room: ROOM.into(), files: 2 }));
    assert!(announced(&h, "Adding 2 files..."));
}

#[test]
fn a_reader_changes_nothing_and_a_large_folder_comes_in_parts() {
    let mut h = library(WIDE);
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: [ROOM.to_owned()].into() });
    assert!(h.query_by_label_contains("but not change it").is_some());
    assert!(!button(&h, "New folder") && !button(&h, "Add file") && !button(&h, "Options for Site"));
    activate(&mut h, "Options for Gates.txt");
    assert!(button(&h, "Versions") && !button(&h, "Delete") && !button(&h, "Move"));

    let first = Page { path: vec![], entries: vec![folder(1, "Site")], more: true };
    let told = |after, answer| Update::Library(News::Page { room: ROOM.into(), at: Where::Folder(TOP), after, answer });
    apply(&mut h, told(None, Ok(first)));
    asked(&mut h);
    activate(&mut h, "Show more");
    let after = folder(1, "Site").place();
    assert_eq!(asked(&mut h), [Ask::More { room: ROOM.into(), at: Where::Folder(TOP), after: after.clone() }]);
    apply(&mut h, told(Some(after), Ok(Page { path: vec![], entries: vec![document(2, "Gates.txt")], more: false })));
    assert!(announced(&h, "2 entries.") && focus(&h) == "Save Gates.txt" && !button(&h, "Show more"));

    apply(&mut h, told(None, Err("That is not in the library any more.".into())));
    assert!(announced(&h, "not in the library any more") && !button(&h, "Save Gates.txt"));
    activate(&mut h, "Try again");
    assert_eq!(asked(&mut h), [show(Where::Folder(TOP))]);
}
