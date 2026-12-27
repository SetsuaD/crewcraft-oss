//! T411: Android's back button, which reaches the app as the key `BrowserBack`. It closes the innermost thing open, then
//! leads from a conversation or the account to the room list, and only from there out of the app.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Clock, NewerApp, PhonePane, Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const PHONE: [f32; 2] = [390.0, 844.0];

fn harness(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::Enrolled { server: "chat.example.org".to_owned() });
    h
}

fn signed_in(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = harness(size);
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] });
    h.run();
    h
}

fn key(h: &mut Harness<'_, Window>, pressed: bool, repeat: bool) {
    h.event(Event::Key { key: Key::BrowserBack, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE });
}

/// Press and release the back button; whether that left the app.
fn back(h: &mut Harness<'_, Window>) -> bool {
    key(h, true, false);
    key(h, false, false);
    h.run();
    h.state_mut().take_leaving()
}

fn open_general(h: &mut Harness<'_, Window>) {
    h.get_by_role_and_label(Role::Button, "general").click();
    h.run();
    let line = |cursor, text: &str| Shown::Line(Line { cursor, author: "ana@example.org".to_owned(), html: format!("<p>{text}</p>"), edited: false });
    h.state_mut().apply(Update::Snapshot { room: "general".to_owned(), shown: vec![line(1, "hello")] });
    h.run();
}

#[test]
fn back_leads_from_a_conversation_to_the_rooms_and_then_out() {
    let mut h = signed_in(PHONE);
    open_general(&mut h);
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation);
    assert!(!back(&mut h), "a conversation gives way to the room list");
    assert_eq!(h.state().phone_pane(), PhonePane::Chats);
    assert!(h.get_by_role_and_label(Role::Button, "general").is_focused(), "the room just left has the focus");
    assert!(back(&mut h), "from the room list the app is left");
    assert!(!h.state_mut().take_leaving(), "once");

    h.get_by_label("Account").click();
    h.run();
    assert!(!back(&mut h));
    assert_eq!(h.state().phone_pane(), PhonePane::Chats);
}

#[test]
fn back_closes_what_is_open_first() {
    let mut h = harness(PHONE);
    h.state_mut().apply(Update::CreateRoomsOffered(true));
    h.state_mut().apply(Update::Directs { offered: true, labels: std::collections::BTreeMap::new() });
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] });
    h.run();
    for (open, shown) in [
        ("Calendar", "Loading the calendar..."),
        ("Saved", "Close saved messages"),
        ("New room", "Room name"),
        ("Direct message", "Find people by email address"),
    ] {
        h.get_by_role_and_label(Role::Button, open).click();
        h.run();
        assert!(h.query_by_label(shown).is_some(), "{open} is open");
        assert!(!back(&mut h), "{open} closes, and the app stays");
        assert!(h.query_by_label(shown).is_none(), "{open} is closed");
        assert_eq!(h.state().phone_pane(), PhonePane::Chats);
    }
    assert!(back(&mut h));
}

#[test]
fn back_closes_a_dialog_and_what_is_behind_it_stays() {
    let mut h = harness(PHONE);
    h.state_mut().set_clock(Clock { now_ms: || 1_800_014_400_000, offset_seconds: |_| 0 });
    h.state_mut().set_quiet_times(QuietTimes::default());
    h.state_mut().apply(Update::OwnDevicesOffered(true));
    h.state_mut().apply(Update::Sections { offered: true, sections: Vec::new() });
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".to_owned()] });
    h.run();
    let closes = |h: &mut Harness<'_, Window>, open: &str, pane| {
        h.get_by_role_and_label(Role::Button, open).click();
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, "Done").is_some(), "{open} is open");
        assert!(!back(h), "{open} closes, and the app stays");
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, "Done").is_none(), "{open} is closed");
        assert_eq!(h.state().phone_pane(), pane, "{open} was over this");
        assert!(h.get_by_role_and_label(Role::Button, open).is_focused(), "{open} has the focus again");
    };
    h.get_by_label("Account").click();
    h.run();
    closes(&mut h, "Quiet hours", PhonePane::Account);
    closes(&mut h, "Your devices", PhonePane::Account);
    h.get_by_label("Chats").click();
    h.run();
    open_general(&mut h);
    h.get_by_role_and_label(Role::Button, "Options").click();
    h.run();
    closes(&mut h, "Put in a section", PhonePane::Conversation);
}

#[test]
fn back_leaves_the_forms_before_the_chat_and_a_wide_window() {
    let mut h = harness(PHONE);
    h.run();
    assert!(back(&mut h), "the sign-in screen has nothing before it");

    let mut wide = signed_in([1000.0, 700.0]);
    open_general(&mut wide);
    wide.get_by_label("Saved").click();
    wide.run();
    assert!(!back(&mut wide), "Saved closes");
    assert!(back(&mut wide), "the rooms are beside the conversation, so there is nothing to go back to");
}

#[test]
fn holding_the_button_goes_back_once() {
    let mut h = signed_in(PHONE);
    open_general(&mut h);
    key(&mut h, true, false);
    for _ in 0..5 {
        key(&mut h, true, true);
    }
    key(&mut h, false, false);
    h.run();
    assert_eq!(h.state().phone_pane(), PhonePane::Chats);
    assert!(!h.state_mut().take_leaving());
}

#[test]
fn back_closes_a_thread_and_the_file_path_before_the_conversation() {
    let mut h = signed_in(PHONE);
    open_general(&mut h);
    let line = |cursor, text: &str| Shown::Line(Line { cursor, author: "ana@example.org".to_owned(), html: format!("<p>{text}</p>"), edited: false });
    h.state_mut().apply(Update::Snapshot { room: "general".to_owned(), shown: vec![line(1, "hello"), line(2, "a reply")] });
    h.state_mut().apply(Update::Threads { room: "general".to_owned(), parents: vec![(2, 1)] });
    h.run();
    h.get_by_label("1 reply").click();
    h.run();
    assert_eq!(h.state().open_thread(), Some(("general", 1)));
    assert!(!back(&mut h));
    assert_eq!(h.state().open_thread(), None, "the thread closes");
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation, "and the conversation stays");

    h.get_by_label("Attach file").click();
    h.run();
    assert!(h.query_by_role(Role::TextInput).is_some());
    let entry = h.query_all_by_role(Role::TextInput).count();
    assert!(!back(&mut h));
    assert!(h.query_all_by_role(Role::TextInput).count() < entry, "the file path closes");
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation);
    assert!(!back(&mut h));
    assert_eq!(h.state().phone_pane(), PhonePane::Chats);

    // One left open in the conversation does not take the button on the room list. A screen reader presses
    // "< Chats" without moving the focus.
    open_general(&mut h);
    h.get_by_label("Attach file").click();
    h.run();
    h.get_by_label("< Chats").click_accesskit();
    h.run();
    assert!(back(&mut h), "nothing on the room list is open");
}

#[test]
fn back_leaves_the_app_when_it_must_be_updated() {
    let mut h = signed_in(PHONE);
    open_general(&mut h);
    let newer = NewerApp { current: "2026.12.1".into(), newest: "2027.1.1".into(), required: true, link: String::new() };
    h.state_mut().apply(Update::AppVersion(Some(newer)));
    h.run();
    assert!(h.state().must_update());
    assert!(back(&mut h), "the chat behind the notice has nothing to give way");
}
