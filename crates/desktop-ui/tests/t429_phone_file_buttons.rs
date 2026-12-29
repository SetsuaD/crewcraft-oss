//! T429 in the window: on an app with the phone's own pickers the message box offers them in place of a path to type,
//! asks for no more files than a message takes, and holds Send until the picked files are there.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ROOM: &str = "general";

fn conversation(phone: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([390.0, 844.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    if phone {
        h.state_mut().apply(Update::PicksFiles);
    }
    h.state_mut().apply(Update::Enrolled { server: "chat.example.org".to_owned() });
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec![ROOM.to_owned(), "design".to_owned()] });
    h.run();
    tap(&mut h, ROOM);
    let _ = h.state_mut().take_actions();
    h
}

fn tap(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn uploaded(n: u8) -> Update {
    Update::Uploaded { room: ROOM.to_owned(), file: FileChip { file: [n; 16], name: format!("photo {n}.jpeg"), size: 10 } }
}

fn can_send(h: &Harness<'_, Window>) -> bool {
    !h.get_by_label("Send").accesskit_node().is_disabled()
}

#[test]
fn the_buttons_open_the_phones_pickers() {
    let mut h = conversation(true);
    for (button, photos) in [("Attach photo", true), ("Attach file", false)] {
        tap(&mut h, button);
        assert_eq!(h.state_mut().take_actions(), [Action::PickFiles { room: ROOM.to_owned(), photos, most: 10 }]);
        assert!(h.query_by_label("Path of the file to attach").is_none());
        let rect = h.get_by_label(button).rect();
        assert!(rect.left() >= 0.0 && rect.right() <= 390.0);
    }
    // Without a picker the path entry stays, as on a computer.
    let mut h = conversation(false);
    assert!(h.query_by_label("Attach photo").is_none());
    tap(&mut h, "Attach file");
    assert!(h.query_by_label("Path of the file to attach").is_some());
}

#[test]
fn the_message_waits_for_the_picked_files() {
    let mut h = conversation(true);
    apply(&mut h, Update::Adding { room: ROOM.to_owned(), files: 2 });
    assert!(h.query_by_label("Adding 2 files…").is_some() && !can_send(&h));
    apply(&mut h, uploaded(1));
    assert!(h.query_by_label("Adding 1 file…").is_some() && !can_send(&h));
    // The second one fails: the message goes with the first.
    apply(&mut h, Update::Failed("The file could not be added.".to_owned()));
    apply(&mut h, Update::NotAdded { room: ROOM.to_owned() });
    assert!(h.query_by_label_contains("Adding").is_none() && can_send(&h));
    let _ = h.state_mut().take_actions();
    tap(&mut h, "Send");
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::PostFiles { room: ROOM.to_owned(), text: String::new(), files: vec![[1; 16]] })]);
}

#[test]
fn no_more_files_are_asked_for_than_a_message_takes() {
    let mut h = conversation(true);
    for n in 0..7 {
        apply(&mut h, uploaded(n));
    }
    apply(&mut h, Update::Adding { room: ROOM.to_owned(), files: 2 });
    tap(&mut h, "Attach photo");
    assert_eq!(h.state_mut().take_actions(), [Action::PickFiles { room: ROOM.to_owned(), photos: true, most: 1 }]);
    for n in 7..10 {
        apply(&mut h, uploaded(n));
    }
    assert!(h.query_by_label("Attach photo").is_none() && h.query_by_label_contains("at most 10 files").is_some());
}
