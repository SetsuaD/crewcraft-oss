//! T436: the text of a message that was not sent goes back into the box it was written in, in front of what was typed
//! since, and the status line says where it is. Driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const ROOM: &str = "general";

fn line(cursor: u64, author: &str, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.to_owned(), html: html.to_owned(), edited: false })
}

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    h.state_mut().apply(Update::Snapshot {
        room: ROOM.to_owned(),
        shown: vec![
            line(5, "bo@example.org", "<p>the plan</p>"),
            line(6, ME, "<p>first reply</p>"),
            line(7, "cy@example.org", "<p>second reply</p>"),
        ],
    });
    h.run();
    h.state_mut().take_actions();
    h
}

fn given(parent: Option<u64>, text: &str, may_have_arrived: bool) -> Update {
    Update::GivenBack { room: ROOM.into(), parent, text: text.into(), may_have_arrived }
}

fn draft<'a>(h: &'a Harness<'_, Window>) -> Vec<(&'a str, &'a str)> {
    h.state().unsent_rooms()
}

#[test]
fn a_message_goes_back_in_front_of_what_was_typed_since() {
    let mut h = chat([1100.0, 700.0]);
    h.state_mut().apply(Update::Failed("A message to it was not sent: no answer".into()));
    h.state_mut().apply(given(None, "half a thought", false));
    h.run();
    assert_eq!(draft(&h), [(ROOM, "half a thought")]);
    assert!(h.query_by_label_contains("no answer").is_some(), "the reason stays");
    let said = h.state().announcement().unwrap_or_default().to_owned();
    assert!(said.contains(ROOM) && !said.contains("may have arrived"), "{said}");
    // It is in the box, so sending it again is one press.
    h.get_by_role_and_label(Role::Button, "Send").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::Post { room: ROOM.into(), text: "half a thought".into() })]);

    h.state_mut().apply(given(None, "second", false));
    h.state_mut().apply(given(None, "first", true));
    assert_eq!(draft(&h), [(ROOM, "first\nsecond")]);
    assert!(h.state().announcement().is_some_and(|said| said.contains("may have arrived")));
}

#[test]
fn a_reply_goes_back_to_its_thread_while_that_is_open() {
    let mut h = chat([1100.0, 700.0]);
    h.get_by_label("the plan").click();
    h.run();
    h.get_by_label("Reply").click();
    h.run();
    h.state_mut().apply(given(Some(5), "on it", false));
    h.run();
    assert!(draft(&h).is_empty(), "not in the conversation's box");
    h.get_by_label("Send reply").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::Reply { room: ROOM.into(), parent: 5, text: "on it".into() })]);
    // Another thread than the open one: the room's box, so it is not lost and not sent to the wrong thread.
    h.state_mut().apply(given(Some(99), "elsewhere", false));
    assert_eq!(draft(&h), [(ROOM, "elsewhere")]);
}
