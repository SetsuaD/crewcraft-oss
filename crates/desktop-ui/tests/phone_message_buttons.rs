//! The buttons under a message on a phone: every one is as high as a finger needs, and those side by side stand in line.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{TOUCH_TARGET, Update, Window, fonts};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const ROOM: &str = "general";

fn line(cursor: u64, author: &str, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.to_owned(), html: html.to_owned(), edited: false })
}

/// The room in a window this wide, with a message that has a reply and reactions.
fn chat(width: f32) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([width, 800.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    h.state_mut().apply(Update::Snapshot {
        room: ROOM.to_owned(),
        shown: vec![line(5, ME, "<p>my first try</p>"), line(6, "bo@example.org", "<p>from Bo</p>")],
    });
    h.state_mut().apply(Update::Moderates { room: ROOM.to_owned(), may: true });
    h.state_mut().apply(Update::Reactions { room: ROOM.to_owned(), reactions: vec![(6, vec![(1.into(), vec![ME.to_owned()])])] });
    h.state_mut().apply(Update::Threads { room: ROOM.to_owned(), parents: vec![(7, 6)] });
    h.run();
    h
}

#[test]
fn a_finger_can_hit_every_button_under_a_message() {
    let mut h = chat(380.0);
    if let Some(room) = h.query_by_label(ROOM) {
        room.click();
        h.run();
    }
    h.get_by_label("from Bo").click();
    h.run();
    for label in ["Like 1", "Like", "Angry", "Save message", "Mark unread from here", "Pin message", "1 reply", "Reply", "Delete"] {
        assert!(h.get_by_label(label).rect().height() >= TOUCH_TARGET, "{label}");
    }
    assert_eq!(h.get_by_label("Reply").rect().y_range(), h.get_by_label("Delete").rect().y_range());
}

#[test]
fn a_computer_keeps_small_buttons() {
    let mut h = chat(900.0);
    h.get_by_label("from Bo").click();
    h.run();
    assert!(h.get_by_label("Pin message").rect().height() < TOUCH_TARGET);
}
