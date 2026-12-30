//! T550: the button that opens a library in the computer's file manager, and what the window says while it is there.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::library::{Document, Entry, Page, TOP, Where};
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
const SITE: Where = Where::Folder(1);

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

fn announced(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).any(|node| node.accesskit_node().live() == Live::Polite)
}

fn button(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some()
}

const OPEN: &str = "Open in file manager";
const TAKE_OUT: &str = "Take them out";

fn open(folder: u32) -> Ask {
    Ask::OpenFolder { room: ROOM.into(), folder }
}

#[test]
fn a_library_goes_to_the_file_manager_and_comes_back_from_the_keyboard() {
    let mut h = library(WIDE);
    assert!(!button(&h, TAKE_OUT));
    activate(&mut h, OPEN);
    assert_eq!((asked(&mut h), focus(&h)), (vec![open(TOP)], OPEN.to_owned()));
    assert!(announced(&h, "Opening it"));
    apply(&mut h, Update::Library(News::Opened(Ok(()))));
    assert!(announced(&h, "has your libraries") && button(&h, TAKE_OUT) && focus(&h) == OPEN);

    // It is said in every folder and library until it ends, but not in the bin.
    activate(&mut h, "Open Site");
    page(&mut h, SITE, &[(1, "Site")], &[]);
    asked(&mut h);
    activate(&mut h, OPEN);
    assert_eq!(asked(&mut h), [open(1)]);
    activate(&mut h, "Bin");
    page(&mut h, Where::Bin, &[], &[]);
    assert!(!button(&h, OPEN) && !button(&h, TAKE_OUT));
    activate(&mut h, "Close library");
    activate(&mut h, "Library");
    top(&mut h);
    asked(&mut h);

    // One more that fails takes nothing away.
    apply(&mut h, Update::Library(News::Opened(Err("It is gone.".into()))));
    assert!(announced(&h, "It is gone.") && button(&h, TAKE_OUT));

    activate(&mut h, TAKE_OUT);
    assert_eq!((asked(&mut h), focus(&h)), (vec![Ask::ShutFolders], OPEN.to_owned()));
    apply(&mut h, Update::Library(News::Shut));
    assert!(announced(&h, "no longer in the file manager") && !button(&h, TAKE_OUT) && focus(&h) == OPEN);
}

#[test]
fn it_is_said_when_it_does_not_open() {
    let mut h = library(WIDE);
    activate(&mut h, OPEN);
    apply(&mut h, Update::Library(News::Opened(Err("No window.".into()))));
    assert!(announced(&h, "No window.") && !button(&h, TAKE_OUT));
    // Also when the page was closed meanwhile.
    activate(&mut h, "Close library");
    apply(&mut h, Update::Library(News::Opened(Err("No room.".into()))));
    assert!(h.query_by_label_contains("No room.").is_some());
}

#[test]
fn it_is_not_offered_on_a_phone_or_for_an_archive() {
    let mut h = library(PHONE);
    apply(&mut h, Update::PicksFiles);
    assert!(button(&h, "Bin") && !button(&h, OPEN));
    let mut h = library(WIDE);
    assert!(button(&h, OPEN));
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: [ROOM.to_owned()].into() });
    assert!(button(&h, "Bin") && !button(&h, OPEN));
}
