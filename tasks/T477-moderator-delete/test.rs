//! T477: an admin or an owner deletes what someone else wrote, in the window: Delete is offered on others' messages only
//! where the server said they may, asks first, and is put away when they may not any more.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const ROOM: &str = "general";

fn line(cursor: u64, author: &str, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.to_owned(), html: html.to_owned(), edited: false })
}

/// The room as the window has it, with whether the person may delete what others wrote there.
fn chat(may: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([900.0, 600.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    h.state_mut().apply(Update::Snapshot {
        room: ROOM.to_owned(),
        shown: vec![line(5, ME, "<p>my first try</p>"), line(6, "bo@example.org", "<p>from Bo</p>")],
    });
    h.state_mut().apply(Update::Moderates { room: ROOM.to_owned(), may });
    h.run();
    h.state_mut().take_actions();
    h
}

fn select_bos(h: &mut Harness<'static, Window>) {
    h.get_by_label("from Bo").click();
    h.run();
}

#[test]
fn others_messages_offer_delete_only_where_the_person_may() {
    let mut h = chat(false);
    select_bos(&mut h);
    h.get_by_label("Reply");
    assert!(h.query_by_label("Delete").is_none());

    let mut h = chat(true);
    select_bos(&mut h);
    h.get_by_label("Delete");
    assert!(h.query_by_label("Edit").is_none(), "only its author changes a message");
    // In another room nobody said that they may.
    h.state_mut().apply(Update::Moderates { room: "other".to_owned(), may: false });
    h.run();
    h.get_by_label("Delete");
}

#[test]
fn deleting_someone_elses_message_asks_first() {
    let mut h = chat(true);
    select_bos(&mut h);
    h.get_by_label("Delete").click();
    h.run();
    h.get_by_label("Delete this message for everyone?");
    assert!(h.get_by_label("Keep").accesskit_node().is_focused(), "the safe answer has the focus");
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(h.query_by_label("Keep").is_none());
    assert!(h.get_by_label("Delete").accesskit_node().is_focused());
    assert!(h.state_mut().take_actions().is_empty());

    h.get_by_label("Delete").click();
    h.run();
    h.get_by_label("Delete").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::Delete { room: ROOM.into(), target: 6 })]);
}

#[test]
fn the_question_goes_when_the_person_may_not_any_more() {
    let mut h = chat(true);
    select_bos(&mut h);
    h.get_by_label("Delete").click();
    h.run();
    h.state_mut().apply(Update::Moderates { room: ROOM.to_owned(), may: false });
    h.run();
    assert!(h.query_by_label("Keep").is_none() && h.query_by_label("Delete").is_none());
    h.get_by_label("Reply");
    // It does not come back by itself, and one about their own message stays.
    h.state_mut().apply(Update::Moderates { room: ROOM.to_owned(), may: true });
    h.run();
    h.get_by_label("Delete");
    assert!(h.query_by_label("Keep").is_none());
    h.get_by_label("my first try").click();
    h.run();
    h.get_by_label("Delete").click();
    h.run();
    h.state_mut().apply(Update::Moderates { room: ROOM.to_owned(), may: false });
    h.run();
    h.get_by_label("Delete this message?");
}
