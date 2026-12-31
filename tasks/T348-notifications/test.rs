//! T348: the window asks the system to show a new message the person is not looking at, and takes the notification
//! down once they have seen it. What the system shows is the app's part (`crewcraft-notify`), and that the app's
//! worker reports a room's newest message is `apps/crewcraft-server/tests/t348_notifications.rs`; here only what the
//! window asks for.

use std::collections::BTreeMap;

use crewcraft_client_core::room_view::RoomSettings;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Notification, PhonePane, Update, Window, fonts};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn told(room: &str, cursor: u64, author: &str, html: &str) -> Update {
    Update::Newest { room: room.into(), line: Line { cursor, author: author.into(), html: html.into(), edited: false } }
}

/// The room's newest message, as the worker reports it when a newer one has arrived.
fn newest(h: &mut Harness<'static, Window>, room: &str, cursor: u64, author: &str, html: &str) {
    h.state_mut().apply(told(room, cursor, author, html));
    h.run();
}

fn asked(h: &mut Harness<'static, Window>) -> Vec<Notification> {
    h.state_mut().take_notifications()
}

fn show(room: &str, title: &str, body: &str) -> Notification {
    Notification::Show { room: room.into(), title: title.into(), body: body.into() }
}

fn clear(room: &str) -> Notification {
    Notification::Clear { room: room.into() }
}

fn focus(h: &mut Harness<'static, Window>, focused: bool) {
    h.input_mut().focused = focused;
    h.run();
}

fn settings(h: &mut Harness<'static, Window>, room: &str, settings: RoomSettings) {
    h.state_mut().apply(Update::RoomSettings { room: room.into(), settings });
    h.run();
}

/// Ana, signed in with `general` open and `plans` in her list, in a window `width` points wide.
fn chat_at(width: f32) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([width, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "plans".into()] });
    h.run();
    assert_eq!(h.state().selected_room(), Some("general"));
    h
}

fn chat() -> Harness<'static, Window> {
    chat_at(1100.0)
}

#[test]
fn a_new_message_in_a_room_that_is_not_open_is_asked_for_once_and_her_own_is_not() {
    let mut h = chat();
    assert_eq!(asked(&mut h), [], "signing in asks for nothing");

    newest(&mut h, "plans", 2, BO, "<p>are <b>you</b>\n there &amp; ready?</p>");
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: are you there & ready?")], "as plain text on one line");
    // The same message told again (the app reconnected), or an older one, is not news twice.
    newest(&mut h, "plans", 2, BO, "<p>are you there &amp; ready?</p>");
    newest(&mut h, "plans", 1, BO, "<p>before</p>");
    assert_eq!(asked(&mut h), []);

    // Her own message is not news to her, in whatever case the server spells her address. She wrote it after
    // reading, here or on another device, so the notification that was up goes.
    newest(&mut h, "plans", 3, "Ana@Example.org", "<p>yes</p>");
    assert_eq!(asked(&mut h), [clear("plans")]);
    newest(&mut h, "plans", 4, ANA, "<p>and another</p>");
    assert_eq!(asked(&mut h), [], "nothing is up to take down");

    // A long message is cut, and a message with no words still says who wrote.
    newest(&mut h, "plans", 7, BO, &format!("<p>{}</p>", "word ".repeat(60)));
    let cut = asked(&mut h);
    let [Notification::Show { body, .. }] = cut.as_slice() else { panic!("one notification, not {cut:?}") };
    assert!(body.ends_with("...") && body.chars().count() < 150, "{body}");
    newest(&mut h, "plans", 8, BO, "");
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org sent a message.")]);

    // A room that is not in her list (a meeting's room she is only visiting) has nothing to open.
    newest(&mut h, "somewhere-else", 2, BO, "<p>not hers</p>");
    assert_eq!(asked(&mut h), []);
}

#[test]
fn the_open_room_is_asked_for_only_while_the_window_does_not_have_the_keyboard_and_looking_takes_it_down() {
    let mut h = chat();
    newest(&mut h, "general", 2, BO, "<p>seen as it comes</p>");
    assert_eq!(asked(&mut h), [], "she is looking at it");

    focus(&mut h, false);
    newest(&mut h, "general", 3, BO, "<p>while away</p>");
    assert_eq!(asked(&mut h), [show("general", "general", "bo@example.org: while away")]);
    newest(&mut h, "plans", 2, BO, "<p>there too</p>");
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: there too")]);
    // The open room always counts nothing unread: that is not her having read it.
    h.state_mut().apply(Update::Unread { room: "general".into(), unread: 0 });
    h.run();
    assert_eq!(asked(&mut h), []);

    // Back at the window, the open room's notification goes; the other room's stays until she opens that room.
    focus(&mut h, true);
    assert_eq!(asked(&mut h), [clear("general")]);
    h.run();
    assert_eq!(asked(&mut h), [], "taken down once");
    assert!(h.state_mut().open_notified("plans"));
    h.run();
    assert_eq!(asked(&mut h), [clear("plans")]);
}

#[test]
fn a_room_that_is_selected_but_not_what_the_window_draws_is_not_in_front_of_her() {
    // A narrow window shows the room list or one conversation. `general` is selected, and the list is what shows.
    let mut h = chat_at(420.0);
    assert_eq!(h.state().phone_pane(), PhonePane::Chats);
    newest(&mut h, "general", 2, BO, "<p>behind the list</p>");
    assert_eq!(asked(&mut h), [show("general", "general", "bo@example.org: behind the list")]);
    h.run();
    assert_eq!(asked(&mut h), [], "and it stays up while the conversation is not drawn");

    assert!(h.state_mut().open_notified("general"));
    h.run();
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation);
    assert_eq!(asked(&mut h), [clear("general")], "now she is looking at it");
    newest(&mut h, "general", 3, BO, "<p>read as it comes</p>");
    assert_eq!(asked(&mut h), []);
}

#[test]
fn a_muted_or_hidden_room_asks_for_nothing_and_muting_or_hiding_takes_its_notification_down() {
    let mut h = chat();
    settings(&mut h, "plans", RoomSettings { muted: true, ..RoomSettings::default() });
    newest(&mut h, "plans", 2, BO, "<p>muted</p>");
    settings(&mut h, "plans", RoomSettings { hidden: true, ..RoomSettings::default() });
    newest(&mut h, "plans", 3, BO, "<p>hidden</p>");
    assert_eq!(asked(&mut h), []);

    // Unmuted, the next message is news; the ones that came while it was muted are not brought back.
    settings(&mut h, "plans", RoomSettings::default());
    newest(&mut h, "plans", 4, BO, "<p>again</p>");
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: again")]);

    // Muting or hiding a room takes down what is up for it; pinning it does not.
    settings(&mut h, "plans", RoomSettings { pinned: true, ..RoomSettings::default() });
    assert_eq!(asked(&mut h), []);
    settings(&mut h, "plans", RoomSettings { muted: true, ..RoomSettings::default() });
    assert_eq!(asked(&mut h), [clear("plans")]);
    settings(&mut h, "plans", RoomSettings::default());
    newest(&mut h, "plans", 5, BO, "<p>once more</p>");
    settings(&mut h, "plans", RoomSettings { hidden: true, ..RoomSettings::default() });
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: once more"), clear("plans")]);
    assert!(!h.state_mut().open_notified("plans"), "a room she hid is not in her list, so nothing opens it from outside");
}

#[test]
fn a_room_read_on_another_device_has_its_notification_taken_down() {
    let mut h = chat();
    newest(&mut h, "plans", 2, BO, "<p>one</p>");
    h.state_mut().apply(Update::ReadState { room: "plans".into(), unread: 1 });
    h.run();
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: one")], "still unread: it stays");
    h.state_mut().apply(Update::ReadState { room: "plans".into(), unread: 0 });
    h.run();
    assert_eq!(asked(&mut h), [clear("plans")]);

    // A server that keeps no read positions reports the count the app keeps itself.
    newest(&mut h, "plans", 3, BO, "<p>two</p>");
    h.state_mut().apply(Update::Unread { room: "plans".into(), unread: 0 });
    h.run();
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: two"), clear("plans")]);
}

#[test]
fn a_direct_message_is_titled_with_its_person() {
    let mut h = chat();
    h.state_mut().apply(Update::Directs { offered: true, labels: BTreeMap::from([("ana.bo".to_owned(), BO.to_owned())]) });
    h.state_mut().apply(Update::RoomsAdded { rooms: vec!["ana.bo".into()] });
    h.run();
    newest(&mut h, "ana.bo", 1, BO, "<p>hello</p>");
    assert_eq!(asked(&mut h), [show("ana.bo", BO, "hello")], "the title says who, so the words stand alone");
    newest(&mut h, "ana.bo", 2, BO, "");
    assert_eq!(asked(&mut h), [show("ana.bo", BO, "New message.")]);
}

#[test]
fn choosing_a_notification_opens_its_room_and_nothing_she_no_longer_has() {
    let mut h = chat();
    h.state_mut().take_actions();
    assert!(!h.state_mut().open_notified("somewhere-else"), "a room that is not in her list");
    assert_eq!(h.state().selected_room(), Some("general"));
    assert_eq!(h.state_mut().take_actions(), [], "and nothing is asked of the server for it");

    assert!(h.state_mut().open_notified("plans"));
    h.run();
    assert_eq!(h.state().selected_room(), Some("plans"));
    assert_eq!(h.state().phone_pane(), PhonePane::Conversation, "on a narrow window the conversation is what shows");
    assert_eq!(h.state().announcement(), Some("Opened plans."));
    assert!(h.query_all_by_label_contains("plans").any(|node| node.is_focused()), "the keyboard is on the room's entry in the list");

    // Signing out takes down what is up, and a notification chosen afterwards opens nothing.
    focus(&mut h, false);
    newest(&mut h, "general", 2, BO, "<p>later</p>");
    assert_eq!(asked(&mut h).len(), 1);
    h.state_mut().apply(Update::SignedOut);
    h.run();
    assert_eq!(asked(&mut h), [clear("general")]);
    assert!(!h.state_mut().open_notified("general"));

    // Signed in again, the worker starts from what the rooms hold then; what it reports is news even at a cursor she
    // was told of before signing out.
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] });
    h.run();
    newest(&mut h, "general", 2, BO, "<p>after signing in again</p>");
    assert_eq!(asked(&mut h).len(), 1);
}

#[test]
fn a_connection_that_comes_back_does_not_repeat_what_she_was_told() {
    let mut h = chat();
    newest(&mut h, "plans", 2, BO, "<p>one</p>");
    assert_eq!(asked(&mut h).len(), 1);
    // The app signs in again by itself after a lost connection; she never signed out.
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "plans".into()] });
    h.run();
    newest(&mut h, "plans", 2, BO, "<p>one</p>");
    assert_eq!(asked(&mut h), []);
    newest(&mut h, "plans", 3, BO, "<p>while the connection was down</p>");
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: while the connection was down")]);
}

#[test]
fn no_notifications_is_said_in_the_status_line_and_a_log_has_no_label_and_no_words() {
    let mut h = chat();
    h.state_mut().no_notifications("this desktop has no notification service");
    h.run();
    let said = h.state().announcement().unwrap_or_default().to_owned();
    assert!(said.contains("this desktop has no notification service"), "{said}");

    let logged = format!("{:?}", show("plans", "Bo Example", "bo@example.org: the secret plan"));
    assert!(logged.contains("plans") && !logged.contains("secret") && !logged.contains("Bo Example"), "{logged}");
    let logged = format!("{:?}", told("plans", 9, BO, "<p>the secret plan</p>"));
    assert!(logged.contains("plans") && !logged.contains("secret") && !logged.contains(BO), "{logged}");
}

#[test]
fn a_service_is_named_in_a_notification_as_in_the_room() {
    let mut h = chat();
    newest(&mut h, "plans", 2, "service:monitor", "<p>the disk is full</p>");
    assert_eq!(asked(&mut h), [show("plans", "plans", "monitor (service): the disk is full")]);
    // Words that only start like a service's address are not one.
    newest(&mut h, "plans", 3, "service: monitor", "<p>hello</p>");
    assert_eq!(asked(&mut h), [show("plans", "plans", "service: monitor: hello")]);
}
