//! T434: a room where something the person wrote or attached was not sent says so in the room list, and editing an old
//! message does not cost them what they were writing. Driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, FileChip, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Event, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    settle(h);
}

/// Open the room whose button reads `label`; an open room's name is also its heading.
fn open(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    settle(h);
}

/// Write in the message box, as a keyboard does.
fn write(h: &mut Harness<'_, Window>, text: &str) {
    h.get_by_role_and_label(Role::MultilineTextInput, "Message").focus();
    settle(h);
    h.event(Event::Text(text.into()));
    settle(h);
}

fn written(h: &Harness<'_, Window>) -> String {
    h.get_by_role_and_label(Role::MultilineTextInput, "Message").accesskit_node().value().unwrap_or_default()
}

/// The rooms "general" and "plans"; Ana's own message is in the first, which is open.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.into(), rooms: vec!["general".into(), "plans".into()] });
    let line = Line { cursor: 5, author: ME.into(), html: "<p>first try</p>".into(), edited: false };
    h.state_mut().apply(Update::Snapshot { room: "general".into(), shown: vec![Shown::Line(line)] });
    settle(&mut h);
    open(&mut h, "general");
    h.state_mut().take_actions();
    h
}

#[test]
fn a_room_with_unsent_text_says_so_in_the_list() {
    let mut h = chat(DESKTOP);
    write(&mut h, "half a thought");
    assert!(h.query_by_role_and_label(Role::Button, "general  draft").is_none(), "it is in front of the person");
    open(&mut h, "plans");
    assert_eq!(written(&h), "");
    open(&mut h, "general  draft");
    assert_eq!(written(&h), "half a thought");
    write(&mut h, ", sent");
    h.key_press(Key::Enter);
    settle(&mut h);
    write(&mut h, " ");
    assert_eq!(written(&h), " ");
    open(&mut h, "plans");
    assert!(h.query_by_role_and_label(Role::Button, "general").is_some(), "sent, and blank space is nothing to send");
}

#[test]
fn on_a_phone_the_list_marks_the_room_just_left() {
    let mut h = chat(PHONE);
    write(&mut h, "half a thought");
    click(&mut h, "< Chats");
    h.get_by_label("general  draft");
}

#[test]
fn a_waiting_file_counts_as_unsent() {
    let mut h = chat(DESKTOP);
    let file = FileChip { file: [7; 16], name: "plan.pdf".into(), size: 9 };
    h.state_mut().apply(Update::Uploaded { room: "plans".into(), file });
    settle(&mut h);
    h.get_by_label("plans  draft");
}

#[test]
fn editing_a_message_gives_the_unsent_text_back() {
    for save in [true, false] {
        let mut h = chat(DESKTOP);
        write(&mut h, "half a thought");
        click(&mut h, "first try");
        click(&mut h, "Edit");
        assert_eq!(written(&h), "first try");
        write(&mut h, " again");
        h.state_mut().take_actions();
        click(&mut h, if save { "Save" } else { "Cancel editing" });
        let edits: Vec<_> = h.state_mut().take_actions().into_iter().filter(|action| matches!(action, Action::Room(Command::Edit { .. }))).collect();
        assert_eq!(edits.len(), usize::from(save));
        assert_eq!(written(&h), "half a thought");
    }
}

/// Leaving the room ends an edit; the old message's text must not wait there as if it were a new one.
#[test]
fn an_edit_left_behind_does_not_become_a_new_message() {
    let mut h = chat(DESKTOP);
    write(&mut h, "half a thought");
    click(&mut h, "first try");
    click(&mut h, "Edit");
    open(&mut h, "plans");
    open(&mut h, "general  draft");
    assert_eq!(written(&h), "half a thought");
}
