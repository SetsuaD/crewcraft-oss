//! T593: in the phone layout, which a small window has too, Esc closes the innermost thing open, and the focus goes back to
//! what opened it (rule 1 of the Craft accessibility standard). It does not leave a conversation, as Back does.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{PhonePane, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use egui::Key;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";

fn phone() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([390.0, 844.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let state = h.state_mut();
    state.apply(Update::Enrolled { server: "chat.example.org".into() });
    state.apply(Update::CreateRoomsOffered(true));
    state.apply(Update::MembersOffered(true));
    state.apply(Update::CallHistoryOffered(true));
    state.apply(Update::Directs { offered: true, labels: std::collections::BTreeMap::new() });
    state.apply(Update::SignedIn { email: ME.into(), rooms: vec!["general".into()] });
    h.run();
    h
}

fn press(h: &mut Harness<'_, Window>, name: &str) {
    h.get_by_role_and_label(Role::Button, name).click();
    h.run();
}

fn esc(h: &mut Harness<'_, Window>) {
    h.key_press(Key::Escape);
    h.run();
    h.run();
}

fn has_focus(h: &Harness<'_, Window>, name: &str) -> bool {
    h.get_by_role_and_label(Role::Button, name).is_focused()
}

fn conversation() -> Harness<'static, Window> {
    let mut h = phone();
    press(&mut h, "general");
    let line = Line { cursor: 1, author: ME.into(), html: "<p>hello</p>".into(), edited: false };
    h.state_mut().apply(Update::Snapshot { room: "general".into(), shown: vec![Shown::Line(line)] });
    h.run();
    h
}

#[test]
fn an_area_closes_and_its_button_has_the_focus() {
    let mut h = phone();
    for area in ["Activity", "Saved", "Calls", "New room", "Direct message"] {
        press(&mut h, area);
        if area != "Activity" {
            assert!(h.query_by_label("Your rooms").is_none(), "{area} is open");
        }
        esc(&mut h);
        assert!(h.query_by_label("Your rooms").is_some(), "{area} is closed");
        assert!(has_focus(&h, area), "{area} has the focus again");
    }
    esc(&mut h);
    assert!(h.query_by_label("Your rooms").is_some());
    assert!(!h.state_mut().take_leaving(), "Esc does not leave the app");
}

#[test]
fn in_a_conversation_the_innermost_closes_and_the_conversation_stays() {
    let mut h = conversation();
    press(&mut h, "Options");
    press(&mut h, "Members");
    let members = Members { mine: MemberRole::Owner, changes: Changes::Any, more: false, people: vec![(ME.into(), MemberRole::Owner)] };
    h.state_mut().apply(Update::Members { room: "general".into(), members });
    h.run();
    assert!(h.query_by_label("Close members").is_some());
    esc(&mut h);
    assert!(h.query_by_label("Close members").is_none(), "Members first");
    assert!(h.query_by_label("Mark as unread").is_some(), "the options stay");
    esc(&mut h);
    assert!(h.query_by_label("Mark as unread").is_none());
    assert!(has_focus(&h, "Options"));
    esc(&mut h);
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation);
}

#[test]
fn a_question_about_a_message_is_answered_with_no() {
    let mut h = conversation();
    h.get_by_label_contains("hello").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    press(&mut h, "Delete");
    assert!(h.query_by_label("Delete this message?").is_some());
    esc(&mut h);
    assert!(h.query_by_label("Delete this message?").is_none());
    assert!(has_focus(&h, "Delete"));
}
