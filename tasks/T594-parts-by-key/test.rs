//! T594: F6 goes on to the next part of the window: the open room in the list, the message box, and the thread or the
//! Members pane when one is open beside the conversation.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const ROOM: &str = "design";

fn chat() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, text: &str| Shown::Line(Line { cursor, author: ME.into(), html: format!("<p>{text}</p>"), edited: false });
    let state = h.state_mut();
    state.apply(Update::MembersOffered(true));
    state.apply(Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into(), "general".into()] });
    state.apply(Update::Snapshot { room: ROOM.into(), shown: vec![line(5, "first"), line(6, "an answer")] });
    state.apply(Update::Threads { room: ROOM.into(), parents: vec![(6, 5)] });
    h.run();
    h.get_by_label("Message").focus();
    h.run();
    h
}

fn click(h: &mut Harness<'_, Window>, name: &str) {
    h.get_by_label(name).click();
    h.run();
}

/// Press F6 and name what has the keyboard, of `parts`.
fn f6<'a>(h: &mut Harness<'_, Window>, parts: &[&'a str]) -> Option<&'a str> {
    h.key_press(Key::F6);
    h.run();
    h.run();
    parts.iter().copied().find(|name| h.query_all_by_label(name).any(|node| node.is_focused()))
}

#[test]
fn it_goes_through_the_thread_and_back_to_the_room() {
    let mut h = chat();
    let parts = [ROOM, "Message", "Reply in thread"];
    assert_eq!(f6(&mut h, &parts), Some(ROOM), "with nothing open beside the conversation");
    click(&mut h, "1 reply");
    h.get_by_label("Message").focus();
    h.run();
    for part in ["Reply in thread", ROOM, "Message", "Reply in thread"] {
        assert_eq!(f6(&mut h, &parts), Some(part));
    }
    // From any control of the pane.
    h.get_by_label("Close thread").focus();
    h.run();
    assert_eq!(f6(&mut h, &parts), Some(ROOM));
    click(&mut h, "Close thread");
    for part in ["Message", ROOM] {
        assert_eq!(f6(&mut h, &parts), Some(part), "the thread is closed");
    }
}

#[test]
fn it_reaches_members_and_leaves_out_a_message_box_that_is_not_there() {
    let mut h = chat();
    click(&mut h, "Members");
    let members = Members { mine: MemberRole::Owner, changes: Changes::Any, more: false, people: vec![(ME.into(), MemberRole::Owner)] };
    h.state_mut().apply(Update::Members { room: ROOM.into(), members });
    h.get_by_label("Message").focus();
    h.run();
    let parts = [ROOM, "Message", "Close members", "Close thread"];
    for part in ["Close members", ROOM, "Message", "Close members"] {
        assert_eq!(f6(&mut h, &parts), Some(part));
    }
    h.state_mut().apply(Update::ArchivedRooms { offered: true, rooms: [ROOM.into()].into() });
    h.run();
    for part in [ROOM, "Close members", ROOM] {
        assert_eq!(f6(&mut h, &parts), Some(part));
    }
    click(&mut h, "Close members");
    click(&mut h, "1 reply");
    h.get_by_label("Close thread").focus();
    h.run();
    for part in [ROOM, "Close thread", ROOM] {
        assert_eq!(f6(&mut h, &parts), Some(part));
    }
}
