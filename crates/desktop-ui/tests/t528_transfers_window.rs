//! T528: the window shows how far each file has come and cancels it when asked, and a message waits for its own files only.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::{Command, Transfer};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ROOM: &str = "general";

fn chat(width: f32) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into(), "plans".into()] });
    window.open_notified(ROOM);
    let builder = Harness::builder().with_size([width, 700.0]).with_context_setup(|ctx| ctx.set_fonts(fonts()));
    let mut h = builder.build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run();
    h.state_mut().take_actions();
    h
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn transfer(id: u64, saving: bool, percent: Option<u8>) -> Transfer {
    Transfer { id, name: format!("plan {id}.pdf"), saving, percent }
}

fn can_send(h: &Harness<'_, Window>) -> bool {
    !h.get_by_role_and_label(Role::Button, "Send").accesskit_node().is_disabled()
}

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

#[test]
fn each_file_says_how_far_it_has_come_and_can_be_cancelled() {
    let mut h = chat(1100.0);
    apply(
        &mut h,
        Update::Transfers(vec![transfer(4, false, Some(45)), transfer(5, false, None), transfer(6, true, Some(7)), transfer(7, true, None)]),
    );
    for words in ["45% sent: plan 4.pdf", "Waiting: plan 5.pdf", "7% saved: plan 6.pdf", "1 more file"] {
        h.get_by_label(words);
    }
    h.get_by_label("Cancel, plan 6.pdf").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::StopTransfer { transfer: 6 })]);
    assert!(h.query_by_label("7% saved: plan 6.pdf").is_none());
    h.get_by_label("Cancelled plan 6.pdf");
    assert!(h.get_by_label("Message").is_focused(), "the keyboard goes on in the message");

    // The focus stays on a button while the numbers change and the rows above it go.
    h.get_by_label("Cancel, plan 5.pdf").focus();
    h.run();
    apply(&mut h, Update::Transfers(vec![transfer(5, false, Some(1))]));
    assert!(h.get_by_label("Cancel, plan 5.pdf").is_focused());
    apply(&mut h, Update::Transfers(Vec::new()));
    assert!(h.query_by_label_contains("Cancel, plan").is_none());
}

#[test]
fn a_phone_shows_the_file_that_moves_with_a_button_for_a_finger() {
    let mut h = chat(390.0);
    let long = Transfer { name: format!("{}.pdf", "drawing ".repeat(20)), ..transfer(4, false, Some(45)) };
    apply(&mut h, Update::Transfers(vec![long, transfer(5, false, None), transfer(6, false, None)]));
    h.get_by_label("2 more files");
    let button = h.get_by_label_contains("Cancel, drawing").rect();
    assert!(button.height() >= 44.0 && button.width() >= 44.0 && button.right() <= 390.0, "{button:?}");
}

#[test]
fn a_message_waits_for_its_own_files_and_for_nothing_else() {
    let mut h = chat(1100.0);
    let path = std::env::temp_dir().join("plan.pdf");
    h.input_mut().dropped_files.push(Arc::new(Dropped(path.clone())));
    h.run();
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::Attach { room: ROOM.into(), path })]);
    h.get_by_label("Message").focus();
    h.run();
    h.get_by_label("Message").type_text("look");
    h.run();
    assert!(!can_send(&h), "the file is on its way");
    // What fails meanwhile, and files of another room, change nothing.
    apply(&mut h, Update::Failed("Slow down.".into()));
    apply(&mut h, Update::Adding { room: "plans".into(), files: 1 });
    apply(&mut h, Update::Uploaded { room: "plans".into(), file: FileChip { file: [1; 16], name: "a.pdf".into(), size: 9 } });
    assert!(!can_send(&h), "the file is still on its way");
    apply(&mut h, Update::NotAdded { room: ROOM.into() });
    assert!(can_send(&h), "nothing is on its way");
}
