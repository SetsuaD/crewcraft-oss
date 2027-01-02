//! T547: the links to a document of a library, and the dialog such a link opens, on a wide window and a phone, from the
//! keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use crewcraft_client_core::library::{Document, Entry, Page, TOP, Where};
use crewcraft_client_core::library_shares::{Ask as Links, Link, Shared};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::text::formatted;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, LinkAnswer, News, Put};
use egui::accesskit::{Live, Role};
use egui::{Event, Key, Modifiers, OutputCommand};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "site";
const FIRST: [u8; 16] = [1; 16];
const SECOND: [u8; 16] = [2; 16];

fn address(share: [u8; 16]) -> String {
    format!("crewcraft://share?server=chat.example.org:7443&share={:032x}", u128::from_be_bytes(share))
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

fn back(h: &mut Harness<'_, Window>, size: [f32; 2]) {
    key(h, if size == PHONE { Key::BrowserBack } else { Key::Escape });
}

fn start(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::Enrolled { server: "Chat.example.org:7443".into() });
    h
}

fn sign_in(h: &mut Harness<'_, Window>) {
    apply(h, Update::Library(News::Offered(true)));
    apply(h, Update::Directs { offered: true, labels: BTreeMap::from([("own".to_owned(), "Notes (only you)".to_owned())]) });
    apply(h, Update::ArchivedRooms { offered: true, rooms: Default::default() });
    apply(h, Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), "own".into()] });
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

fn asked(h: &mut Harness<'_, Window>) -> Vec<Ask> {
    let actions = h.state_mut().take_actions().into_iter();
    actions.filter_map(|action| if let Action::Room(Command::Library(ask)) = action { Some(ask) } else { None }).collect()
}

fn told(h: &mut Harness<'_, Window>, ask: Links, answer: Result<LinkAnswer, &str>) {
    apply(h, Update::Library(News::Share { ask, answer: answer.map_err(str::to_owned) }));
}

fn announced(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).any(|node| node.accesskit_node().live() == Live::Polite)
}

fn button(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some()
}

fn typing(h: &Harness<'_, Window>) -> bool {
    h.query_all_by_role(Role::TextInput).any(|node| node.is_focused())
}

fn type_text(h: &mut Harness<'_, Window>, text: &str) {
    h.query_all_by_role(Role::TextInput).find(|node| node.is_focused()).unwrap().type_text(text);
    settle(h);
    key(h, Key::Enter);
}

/// Press Enter on the control that has the focus, and see what is copied.
fn copied(h: &mut Harness<'_, Window>) -> Vec<String> {
    let enter = |pressed| Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.event(enter(true));
    h.step();
    let text = |command: &OutputCommand| if let OutputCommand::CopyText(text) = command { Some(text.clone()) } else { None };
    let copied = h.output().platform_output.commands.iter().filter_map(text).collect();
    h.event(enter(false));
    settle(h);
    copied
}

fn list() -> Links {
    Links::List { room: ROOM.into(), entry: 2 }
}

fn link(share: [u8; 16], by: &str) -> Link {
    Link { share, by: by.into(), made_ms: 0, until_ms: 1000, may_save: share == SECOND, opened: Vec::new() }
}

/// The library is open, with the options of a document.
fn options(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = start(size);
    sign_in(&mut h);
    activate(&mut h, ROOM);
    if size == PHONE {
        activate(&mut h, "Options");
    }
    activate(&mut h, "Library");
    let document = Some(Document { version: 2, file: [9; 16], size: 10 });
    let entry = Entry { entry: 2, name: "Gates.txt".into(), by: BO.into(), at_ms: 0, document, deleted: None };
    let answer = Ok(Page { path: Vec::new(), entries: vec![entry], more: false });
    apply(&mut h, Update::Library(News::Page { room: ROOM.into(), at: Where::Folder(TOP), after: None, answer }));
    activate(&mut h, "Options for Gates.txt");
    h.state_mut().take_actions();
    h
}

#[test]
fn a_link_is_made_copied_and_ended() {
    for size in [WIDE, PHONE] {
        let mut h = options(size);
        activate(&mut h, "Links");
        assert_eq!(asked(&mut h), [Ask::Share(list())]);
        assert!(announced(&h, "Reading them...") && focus(&h) == "Hide links" && !button(&h, "Make link"));
        // Another document's are not these.
        told(&mut h, Links::List { room: ROOM.into(), entry: 3 }, Ok(LinkAnswer::Links(vec![link(FIRST, BO)])));
        assert!(announced(&h, "Reading them..."));
        told(&mut h, list(), Ok(LinkAnswer::Links(Vec::new())));
        assert!(announced(&h, "No links."));

        // It works for a week when nothing is said.
        activate(&mut h, "Make link");
        let make = |may_save, days| Links::Make { room: ROOM.into(), entry: 2, may_save, days };
        assert_eq!(asked(&mut h), [Ask::Share(make(false, 7))]);
        assert!(!h.get_by_role_and_label(Role::Button, "Make link").accesskit_node().is_disabled() || announced(&h, "Changing it..."));
        told(&mut h, make(false, 7), Ok(LinkAnswer::Made(FIRST)));
        assert!(announced(&h, "The link is made."));
        assert_eq!(asked(&mut h), [Ask::Share(list())]);
        told(&mut h, list(), Ok(LinkAnswer::Links(vec![link(FIRST, ANA)])));
        assert!(announced(&h, "1 link.") && h.query_by_label_contains("Nobody has opened it yet.").is_some());
        assert_eq!(focus(&h), "Copy link 1");
        assert_eq!(copied(&mut h), [address(FIRST)]);
        assert!(announced(&h, "The link is copied."));

        // Another one, that saves too, and what is wrong with the days.
        h.get_by_role_and_label(Role::CheckBox, "Who opens it can save new versions").click();
        settle(&mut h);
        h.get_by_role_and_label(Role::TextInput, "Days it works, 1 to 90").focus();
        settle(&mut h);
        key(&mut h, Key::Backspace);
        type_text(&mut h, "0");
        assert!(announced(&h, "A link works for 1 to 90 days.") && asked(&mut h).is_empty() && typing(&h));
        key(&mut h, Key::Backspace);
        type_text(&mut h, "30");
        assert_eq!(asked(&mut h), [Ask::Share(make(true, 30))]);
        told(&mut h, make(true, 30), Err("The document has as many links as it can have."));
        assert!(announced(&h, "as many links") && typing(&h));

        let opened = Link { opened: vec![(BO.into(), 500)], ..link(SECOND, ANA) };
        told(&mut h, list(), Ok(LinkAnswer::Links(vec![opened, link(FIRST, ANA)])));
        assert!(announced(&h, "2 links, the newest first.") && h.query_by_label_contains("Opened by bo@example.org").is_some());
        assert!(h.query_by_label_contains("Link 1. Opens the document and saves new versions, until").is_some());
        assert!(h.query_by_label_contains("Link 2. Opens the document, until").is_some());
        asked(&mut h);
        activate(&mut h, "End link 2");
        let end = Links::End { room: ROOM.into(), share: FIRST };
        assert_eq!(asked(&mut h), [Ask::Share(end.clone())]);
        told(&mut h, end, Ok(LinkAnswer::Ended));
        assert!(announced(&h, "The link does not work any more.") && focus(&h) == "Hide links");
        assert_eq!(asked(&mut h), [Ask::Share(list())]);
        back(&mut h, size);
        assert_eq!(focus(&h), "Options for Gates.txt");
        assert!(!button(&h, "Hide links") && button(&h, "Close library"));
    }
}

#[test]
fn who_may_not_change_the_library_sees_the_links_and_ends_their_own() {
    let mut h = options(WIDE);
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: [ROOM.to_owned()].into() });
    activate(&mut h, "Links");
    told(&mut h, list(), Ok(LinkAnswer::Links(vec![link(FIRST, BO), link(SECOND, ANA)])));
    assert!(button(&h, "Copy link 1") && button(&h, "Copy link 2") && !button(&h, "Make link"));
    assert!(!button(&h, "End link 1") && button(&h, "End link 2"));
}

fn shared(may_save: bool, version: u16) -> LinkAnswer {
    let document = Document { version, file: [9; 16], size: 10 };
    let (name, by) = ("Plan.pdf".to_owned(), BO.to_owned());
    LinkAnswer::Shared(Box::new(Shared { name, document, by, at_ms: 0, shared_by: "cy@example.org".into(), until_ms: 1000, may_save }))
}

/// A link in a message of `size`'s window was pressed, and is answered.
fn opened(size: [f32; 2], answer: LinkAnswer) -> Harness<'static, Window> {
    let mut h = start(size);
    sign_in(&mut h);
    let line = Line { cursor: 5, author: BO.into(), html: address(FIRST).replace('&', "&amp;"), edited: false };
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    activate(&mut h, ROOM);
    h.state_mut().take_actions();
    h.get_by_role(Role::Link).focus();
    h.run();
    key(&mut h, Key::Enter);
    let actions = h.state_mut().take_actions();
    assert_eq!(actions, [Action::Room(Command::Library(Ask::Share(open())))], "and no browser");
    assert!(announced(&h, "Opening the link...") && focus(&h) == "Close");
    told(&mut h, open(), Ok(answer));
    h
}

fn open() -> Links {
    Links::Open { share: FIRST }
}

#[test]
fn a_link_in_a_message_opens_the_document() {
    for size in [WIDE, PHONE] {
        let mut h = opened(size, shared(false, 3));
        assert!(announced(&h, "Version 3 (10 B), bo@example.org") && announced(&h, "\nShared by cy@example.org. You can open it until"));
        assert!(focus(&h) == "Save a copy" && !button(&h, "Save a new version"));
        // Esc, or a phone's Back, puts away the dialog and nothing behind it.
        back(&mut h, size);
        assert!(!button(&h, "Save a copy"));
        assert!(h.get_by_role(Role::Link).is_focused(), "the link has the focus again");

        key(&mut h, Key::Enter);
        told(&mut h, open(), Ok(shared(false, 3)));
        h.state_mut().take_actions();
        key(&mut h, Key::Enter);
        let save = Command::Save { file: [9; 16], size: 10, name: "Plan.pdf".into(), to: None };
        assert_eq!(h.state_mut().take_actions(), [Action::Room(save)]);
        assert!(!button(&h, "Save a copy"), "what becomes of the file is said behind the dialog");
    }
}

#[test]
fn a_new_version_is_sent_by_the_link() {
    let mut h = opened(WIDE, shared(true, 3));
    assert!(announced(&h, "You can open it and save new versions until"));
    activate(&mut h, "Save a new version");
    assert!(typing(&h));
    type_text(&mut h, "Plan.pdf");
    assert!(typing(&h) && asked(&mut h).is_empty(), "a path is a whole one");
    // Esc puts the form away first.
    key(&mut h, Key::Escape);
    assert_eq!(focus(&h), "Save a new version");
    key(&mut h, Key::Enter);
    let path = if cfg!(windows) { r"C:\Plans\Plan.pdf" } else { "/plans/Plan.pdf" };
    type_text(&mut h, path);
    // Through the person's own notes, where nobody sees it.
    let put = Put::Share { share: FIRST, seen: 3 };
    assert_eq!(asked(&mut h), [Ask::Put { room: "own".into(), put, path: PathBuf::from(path) }]);
    assert!(announced(&h, "Sending your version..."));
    let save = || Links::Save { share: FIRST, seen: 3, file: [0; 16] };
    told(&mut h, save(), Err("Somebody saved another version."));
    assert!(announced(&h, "Yours is not saved. Somebody saved another version.") && typing(&h));
    // What is there now is looked at again, and takes the focus from nobody.
    assert_eq!(asked(&mut h), [Ask::Share(open())]);
    told(&mut h, open(), Ok(shared(true, 4)));
    assert!(announced(&h, "Version 4") && typing(&h));
    key(&mut h, Key::Enter);
    assert!(matches!(&asked(&mut h)[..], [Ask::Put { put: Put::Share { seen: 4, .. }, .. }]));
    told(&mut h, save(), Ok(LinkAnswer::Saved(5)));
    assert!(announced(&h, "Yours is version 5 now.") && focus(&h) == "Save a new version");
    // The right to save went meanwhile, then the link.
    told(&mut h, open(), Ok(shared(false, 5)));
    assert!(!button(&h, "Save a new version"));
    told(&mut h, open(), Err("This link does not work, or not any more."));
    assert!(announced(&h, "This link does not work") && focus(&h) == "Close" && !button(&h, "Save a copy"));
    asked(&mut h);
    activate(&mut h, "Try again");
    assert_eq!(asked(&mut h), [Ask::Share(open())]);

    // What comes of it is said also when the dialog was closed.
    activate(&mut h, "Close");
    told(&mut h, open(), Ok(shared(true, 5)));
    assert!(!button(&h, "Save a copy"));
    told(&mut h, save(), Ok(LinkAnswer::Saved(6)));
    assert_eq!(h.state().announcement(), Some("The linked document has your version 6."));
    told(&mut h, save(), Err("It was stopped."));
    assert!(h.query_all_by_label_contains("is not saved. It was stopped.").next().is_some());
}

#[test]
fn a_phone_picks_the_new_version() {
    let mut h = opened(PHONE, shared(true, 3));
    apply(&mut h, Update::PicksFiles);
    activate(&mut h, "Save a new version");
    let put = Put::Share { share: FIRST, seen: 3 };
    assert_eq!(h.state_mut().take_actions(), [Action::PickForLibrary { room: "own".into(), put, photos: false }]);
    told(&mut h, Links::Save { share: FIRST, seen: 3, file: [0; 16] }, Ok(LinkAnswer::Sending));
    assert!(announced(&h, "Sending your version...") && asked(&mut h).is_empty());
}

#[test]
fn a_link_from_elsewhere_waits_for_the_sign_in_and_must_lead_here() {
    let mut h = start(WIDE);
    assert!(h.state_mut().open_place(&address(FIRST)));
    settle(&mut h);
    assert!(asked(&mut h).is_empty());
    sign_in(&mut h);
    assert!(asked(&mut h).contains(&Ask::Share(open())) && announced(&h, "Opening the link..."));
    // The one opened last is the one that is shown.
    assert!(h.state_mut().open_place(&address(SECOND)));
    settle(&mut h);
    told(&mut h, open(), Ok(shared(false, 3)));
    assert!(announced(&h, "Opening the link..."));
    apply(&mut h, Update::SignedOut);
    sign_in(&mut h);
    assert!(!announced(&h, "Opening the link..."));

    // Over another dialog, Esc puts only this one away.
    apply(&mut h, Update::FeedbackOffered(true));
    activate(&mut h, "Feedback");
    assert!(typing(&h));
    assert!(h.state_mut().open_place(&address(SECOND)));
    settle(&mut h);
    assert_eq!(focus(&h), "Close");
    let feedback = |h: &Harness<'_, Window>| h.query_by_label("Send feedback").is_some();
    key(&mut h, Key::Escape);
    assert!(!announced(&h, "Opening the link...") && feedback(&h));
    key(&mut h, Key::Escape);
    assert!(!feedback(&h));

    assert!(h.state_mut().open_place(&address(FIRST).replace("chat.", "other.")));
    settle(&mut h);
    assert!(h.query_all_by_label_contains("another server, other.example.org:7443.").next().is_some() && !button(&h, "Close"));
    assert!(!h.state_mut().open_place("crewcraft://share?share=1"));
    assert_eq!(formatted(&address(FIRST).replace('&', "&amp;")).links[0].address, address(FIRST));
}
