//! T493 in the window: the Files area shows files page after page, of one kind, of one room, or those with the words a
//! person typed; a file can be saved or shown in its message; and a phone has the area too.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::file_pages::{Ask, Kind, PagedFile, Place};
use crewcraft_client_core::find::Place as Message;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const WIDE: [f32; 2] = [1100.0, 700.0];
const PHONE: [f32; 2] = [390.0, 700.0];

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let rooms = ["general", "old-talk"].map(str::to_owned).to_vec();
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms });
    h.state_mut().apply(Update::FilePagesOffered(true));
    h.run();
    h.state_mut().take_actions();
    h
}

fn file(room: &str, cursor: u64, name: &str) -> PagedFile {
    let message = Message { sent_ms: 1_800_000_000_000 + cursor, room: room.into(), cursor };
    PagedFile { place: Place { message, nth: 0 }, file: [cursor as u8; 16], sender: BO.into(), name: name.into(), size: 2048 }
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
}

fn told(h: &mut Harnessed, ask: &Ask, files: Vec<PagedFile>, more: bool) {
    h.state_mut().apply(Update::FilePage { ask: ask.clone(), answer: Ok((files, more)) });
    h.run();
}

/// What was asked since the last time.
#[track_caller]
fn asked(h: &mut Harnessed) -> Ask {
    let mut asked: Vec<Ask> = h
        .state_mut()
        .take_actions()
        .into_iter()
        .filter_map(|action| if let Action::Room(Command::FindFiles(ask)) = action { Some(ask) } else { None })
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    asked.remove(0)
}

fn search(h: &mut Harnessed, words: &str) -> Ask {
    h.get_by_label("Search files").focus();
    h.run();
    h.get_by_label("Search files").type_text(words);
    h.run();
    key(h, Key::Enter);
    asked(h)
}

#[track_caller]
fn assert_focused(h: &Harnessed, label: &str) {
    assert!(h.get_by_label(label).accesskit_node().is_focused(), "{label} has no focus");
}

#[test]
fn older_files_join_the_list_and_each_can_be_saved_or_shown() {
    let mut h = window(WIDE);
    press(&mut h, "Files");
    let first = asked(&mut h);
    assert_eq!(first, Ask::default());
    h.get_by_label("Loading files...");
    told(&mut h, &first, vec![file("general", 9, "plan.pdf"), file("old-talk", 7, "photo.png")], true);
    h.get_by_label("The newest 2 files.");
    h.get_by_label("plan.pdf (2.0 KB)");
    assert!(h.query_by_label_contains("bo@example.org in general, 20").is_some());

    h.get_by_label("Show older files").focus();
    h.run();
    key(&mut h, Key::Enter);
    let next = asked(&mut h);
    assert_eq!(next, Ask { after: Some(file("old-talk", 7, "").place), ..Ask::default() });
    // The first page again, late: it is not what was asked for now.
    told(&mut h, &first, vec![file("general", 9, "plan.pdf")], false);
    told(&mut h, &next, vec![file("general", 3, "old.txt")], false);
    h.run();
    h.get_by_label("3 files.");
    assert!(h.query_by_label("Show older files").is_none());
    assert_focused(&h, "Save old.txt");

    key(&mut h, Key::Enter);
    let save = Command::Save { file: [3; 16], size: 2048, name: "old.txt".into(), to: None };
    assert_eq!(h.state_mut().take_actions(), [Action::Room(save)]);
    press(&mut h, "Show message with photo.png");
    assert!(!h.state().files_open());
    assert_eq!(h.state().selected_room(), Some("old-talk"));
}

#[test]
fn which_files_is_a_choice() {
    let mut h = window(WIDE);
    press(&mut h, "Files");
    let first = asked(&mut h);
    told(&mut h, &first, vec![], false);
    h.get_by_label("No files in your rooms yet.");

    press(&mut h, "Images");
    let images = asked(&mut h);
    assert_eq!(images, Ask { kind: Kind::Images, ..Ask::default() });
    // The answer for all files comes late.
    told(&mut h, &first, vec![file("general", 9, "plan.pdf")], false);
    h.get_by_label("Loading files...");
    told(&mut h, &images, vec![], false);
    h.get_by_label("No files match.");

    press(&mut h, "Only in general");
    let here = asked(&mut h);
    assert_eq!(here, Ask { room: Some("general".into()), ..images.clone() });
    let words = search(&mut h, " north ");
    assert_eq!(words, Ask { text: "north".into(), ..here.clone() });
    h.state_mut().apply(Update::FilePage { ask: words.clone(), answer: Err("Not connected.".into()) });
    h.run();
    h.get_by_label("Not connected.");
    press(&mut h, "Try again");
    assert_eq!(asked(&mut h), words);
    told(&mut h, &words, vec![file("general", 9, "a.png")], true);
    h.state_mut().apply(Update::Archive { room: "general".to_owned(), times: Vec::new() });
    h.run();
    assert!(h.query_by_label_contains("in general (archive), ").is_some());

    // The same again, from the start, and then all rooms.
    press(&mut h, "Show older files");
    asked(&mut h);
    press(&mut h, "Refresh files");
    assert_eq!(asked(&mut h), words);
    press(&mut h, "Only in general");
    assert_eq!(asked(&mut h), Ask { room: None, ..words });

    key(&mut h, Key::Escape);
    h.run();
    assert!(!h.state().files_open());
    assert_focused(&h, "Files");
    // The area opens with all files again.
    press(&mut h, "Files");
    assert_eq!(asked(&mut h), Ask::default());
}

#[test]
fn a_phone_has_the_area_too() {
    let mut h = window(PHONE);
    h.state_mut().apply(Update::FindOffered(true));
    h.state_mut().apply(Update::CallHistoryOffered(true));
    h.run();
    for area in ["Saved", "Calendar", "Calls", "Files", "Search"] {
        let button = h.get_by_label(area).rect();
        assert!(button.width() > PHONE[0] / 4.0 && button.right() < PHONE[0], "{area} has too little room: {button:?}");
    }
    press(&mut h, "Files");
    let first = asked(&mut h);
    told(&mut h, &first, vec![file("general", 9, "plan.pdf")], false);
    h.get_by_label("1 file.");
    let save = h.get_by_label("Save plan.pdf").rect();
    assert!(save.height() >= 44.0 && save.right() < PHONE[0], "{save:?}");
    key(&mut h, Key::BrowserBack);
    h.run();
    assert_focused(&h, "Files");

    press(&mut h, "Files");
    let first = asked(&mut h);
    told(&mut h, &first, vec![file("general", 9, "plan.pdf")], false);
    press(&mut h, "Show message with plan.pdf");
    assert_eq!(h.state().selected_room(), Some("general"));
    h.get_by_label("< Chats");
    key(&mut h, Key::BrowserBack);
    press(&mut h, "Files");
    press(&mut h, "Chats");
    h.get_by_label("Your rooms");
}

#[test]
fn a_server_without_it_is_asked_the_old_way() {
    let mut h = window(WIDE);
    h.state_mut().apply(Update::FilePagesOffered(false));
    h.run();
    press(&mut h, "Files");
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::ListFiles)]);
    let mut h = window(PHONE);
    h.state_mut().apply(Update::FilePagesOffered(false));
    h.run();
    assert!(h.query_by_label("Files").is_none());
}
