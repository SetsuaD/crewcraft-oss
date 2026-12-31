//! T585 in the window: where the computer has a file chooser, Attach file asks for it, and what is chosen goes up to the
//! message as dropped files do, no more than a message takes. Where it turns out there is none, a path is typed.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_desktop_ui::{Action, FileChip, FilesFor, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ROOM: &str = "general";
const ENTRY: &str = "Path of the file to attach";

fn conversation() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::ChoosesFiles);
    h.state_mut().apply(Update::Enrolled { server: "chat.example.org".to_owned() });
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec![ROOM.to_owned()] });
    h.run();
    let _ = h.state_mut().take_actions();
    h
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn message() -> FilesFor {
    FilesFor::Message { room: ROOM.to_owned() }
}

fn files(count: usize) -> Vec<PathBuf> {
    (0..count).map(|n| std::env::temp_dir().join(format!("{n}.txt"))).collect()
}

fn attached(h: &mut Harness<'_, Window>) -> usize {
    h.state_mut().take_actions().iter().filter(|action| matches!(action, Action::Room(Command::Attach { room, .. }) if room == ROOM)).count()
}

#[test]
fn the_button_and_the_command_ask_for_the_chooser() {
    let mut h = conversation();
    h.get_by_label("Attach file").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::ChooseFiles(message())]);
    assert!(h.query_by_label(ENTRY).is_none(), "no path to type");
    assert!(h.get_by_label("Attach file").is_focused(), "the keyboard is lost when the chooser closes");

    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::O);
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::ChooseFiles(message())]);
}

#[test]
fn what_is_chosen_is_uploaded_for_the_message() {
    let mut h = conversation();
    h.get_by_label("Attach file").click();
    h.run();
    let _ = h.state_mut().take_actions();
    let chosen = files(2);
    apply(&mut h, Update::FilesChosen { wanted: message(), files: chosen.clone() });
    let uploads: Vec<Action> = chosen.into_iter().map(|path| Action::Room(Command::Attach { room: ROOM.to_owned(), path })).collect();
    assert_eq!(h.state_mut().take_actions(), uploads);
    h.get_by_label("Adding 2 files…");
    assert_eq!(h.state().notice(), None);
    apply(&mut h, Update::Uploaded { room: ROOM.to_owned(), file: FileChip { file: [1; 16], name: "0.txt".to_owned(), size: 10 } });
    assert!(h.get_by_label("Attach file").is_focused(), "the keyboard is lost when a file is there");
}

#[test]
fn a_message_takes_no_more_files_than_it_can_carry() {
    let mut h = conversation();
    apply(&mut h, Update::Uploaded { room: ROOM.to_owned(), file: FileChip { file: [1; 16], name: "one.txt".to_owned(), size: 10 } });
    apply(&mut h, Update::FilesChosen { wanted: message(), files: files(12) });
    assert_eq!(attached(&mut h), 9, "ten with the one that is there");
    assert!(h.state().notice().is_some_and(|notice| notice.contains("at most 10 files")), "the person is not told");
    apply(&mut h, Update::FilesChosen { wanted: message(), files: files(1) });
    assert_eq!(attached(&mut h), 0);
}

#[test]
fn without_a_chooser_a_path_is_typed() {
    let mut h = conversation();
    h.get_by_label("Attach file").click();
    h.run();
    let _ = h.state_mut().take_actions();
    apply(&mut h, Update::NoFileChooser(message()));
    assert!(h.get_by_label(ENTRY).is_focused(), "the path is asked for at once");
    h.get_by_label("Cancel").click();
    h.run();
    h.get_by_label("Attach file").click();
    h.run();
    assert!(h.query_by_label(ENTRY).is_some(), "and from then on");
    assert_eq!(h.state_mut().take_actions(), vec![]);
}
