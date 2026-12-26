//! T437: the new wording of a message that was not saved can be edited on: at once where the person still is, else when they
//! open the room again. It never waits as if it were a new message. Driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Event;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const DESKTOP: [f32; 2] = [1100.0, 760.0];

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

/// Ana changes "first try" to "first try again" and saves; gives back what was sent.
fn save_an_edit(h: &mut Harness<'_, Window>) -> Update {
    click(h, "first try");
    click(h, "Edit");
    write(h, " again");
    h.state_mut().take_actions();
    click(h, "Save");
    let sent = h.state_mut().take_actions().into_iter().find_map(|action| match action {
        Action::Room(Command::Edit { room, target, text }) => Some((room, target, text)),
        _ => None,
    });
    let (room, target, text) = sent.unwrap();
    Update::EditGivenBack { room, target, text, may_have_arrived: false }
}

#[test]
fn an_edit_that_was_not_saved_goes_on() {
    let mut h = chat(DESKTOP);
    write(&mut h, "half a thought");
    let back = save_an_edit(&mut h);
    h.state_mut().apply(back.clone());
    settle(&mut h);
    assert_eq!(written(&h), "first try again");
    click(&mut h, "Save");
    let again = Action::Room(Command::Edit { room: "general".into(), target: 5, text: "first try again".into() });
    assert!(h.state_mut().take_actions().contains(&again), "an edit, not a new message");
    assert_eq!(written(&h), "half a thought", "what was being written waited");

    h.state_mut().apply(back);
    settle(&mut h);
    click(&mut h, "Cancel editing");
    open(&mut h, "plans");
    open(&mut h, "general  draft");
    assert_eq!(written(&h), "half a thought", "given up");
}

#[test]
fn it_waits_for_a_person_who_went_elsewhere() {
    let mut h = chat(DESKTOP);
    let back = save_an_edit(&mut h);
    open(&mut h, "plans");
    write(&mut h, "bring the keys");
    h.state_mut().apply(back);
    settle(&mut h);
    assert_eq!(written(&h), "bring the keys");
    assert!(h.state().unsent_rooms().iter().all(|(room, _)| *room == "plans"), "it is no unsent message");
    open(&mut h, "general  draft");
    assert_eq!((written(&h).as_str(), h.state().editing()), ("first try again", Some(("general", 5))));
}
