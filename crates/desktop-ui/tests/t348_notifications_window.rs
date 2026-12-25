//! T348: the window asks the system to show a new message the person is not looking at, and takes the notification
//! down once they are. What the system shows is the app's part (`crewcraft-notify`); here only what is asked for.

use std::collections::BTreeMap;

use crewcraft_client_core::room_view::{RoomSettings, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Notification, PhonePane, Update, Window, fonts};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn line(cursor: u64, author: &str, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.into(), html: html.into(), edited: false })
}

/// The room's messages, as the worker gives them: all it has, each time.
fn messages(h: &mut Harness<'static, Window>, room: &str, shown: &[Shown]) {
    h.state_mut().apply(Update::Snapshot { room: room.into(), shown: shown.to_vec() });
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

/// Ana, signed in and looking at `general`, with `plans` in her list; each room has shown the one message it had.
fn chat() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into(), "plans".into()] });
    h.run();
    assert_eq!(h.state().selected_room(), Some("general"));
    messages(&mut h, "general", &[line(1, BO, "<p>before</p>")]);
    messages(&mut h, "plans", &[line(1, BO, "<p>before</p>")]);
    h
}

#[test]
fn a_new_message_in_a_room_that_is_not_open_is_asked_for_once_and_what_was_there_at_sign_in_is_not() {
    let mut h = chat();
    assert_eq!(asked(&mut h), [], "the messages a room had are where it starts");

    let both = [line(1, BO, "<p>before</p>"), line(2, BO, "<p>are <b>you</b>\n there &amp; ready?</p>")];
    messages(&mut h, "plans", &both);
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: are you there & ready?")], "as plain text on one line");
    messages(&mut h, "plans", &both);
    assert_eq!(asked(&mut h), [], "the same messages again are not news");

    // Her own message is not news to her, in whatever case the server spells her address; an edit of an old one is
    // not either, and older messages loaded on request are not.
    messages(&mut h, "plans", &[both[0].clone(), both[1].clone(), line(3, "Ana@Example.org", "<p>yes</p>")]);
    messages(&mut h, "plans", &[line(1, BO, "<p>before, edited</p>"), both[1].clone(), line(3, ANA, "<p>yes</p>")]);
    messages(&mut h, "plans", &[line(1, BO, "<p>before</p>")]);
    // What she was given once is not news when the window is given it again.
    messages(&mut h, "plans", &both);
    assert_eq!(asked(&mut h), []);

    // Several at once are one notification, of the newest.
    let more = [line(4, BO, "<p>one</p>"), line(5, ANA, "<p>mine</p>"), line(6, BO, "<p>three</p>")];
    messages(&mut h, "plans", &more);
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: three")]);

    // A long message is cut, and a message with no words still says who wrote.
    messages(&mut h, "plans", &[line(7, BO, &format!("<p>{}</p>", "word ".repeat(60)))]);
    let cut = asked(&mut h);
    let [Notification::Show { body, .. }] = cut.as_slice() else { panic!("one notification, not {cut:?}") };
    assert!(body.ends_with("...") && body.chars().count() < 150, "{body}");
    messages(&mut h, "plans", &[line(8, BO, "")]);
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org sent a message.")]);
}

#[test]
fn the_open_room_is_asked_for_only_while_the_window_does_not_have_the_keyboard_and_looking_takes_it_down() {
    let mut h = chat();
    messages(&mut h, "general", &[line(2, BO, "<p>seen as it comes</p>")]);
    assert_eq!(asked(&mut h), [], "she is looking at it");

    focus(&mut h, false);
    messages(&mut h, "general", &[line(3, BO, "<p>while away</p>")]);
    assert_eq!(asked(&mut h), [show("general", "general", "bo@example.org: while away")]);
    messages(&mut h, "plans", &[line(2, BO, "<p>there too</p>")]);
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: there too")]);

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
fn a_muted_or_hidden_room_asks_for_nothing() {
    let mut h = chat();
    h.state_mut().apply(Update::RoomSettings { room: "plans".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    messages(&mut h, "plans", &[line(2, BO, "<p>muted</p>")]);
    h.state_mut().apply(Update::RoomSettings { room: "plans".into(), settings: RoomSettings { hidden: true, ..RoomSettings::default() } });
    messages(&mut h, "plans", &[line(3, BO, "<p>hidden</p>")]);
    assert_eq!(asked(&mut h), []);

    // Unmuted, the next message is news; the ones that came while it was muted are not brought back.
    h.state_mut().apply(Update::RoomSettings { room: "plans".into(), settings: RoomSettings::default() });
    messages(&mut h, "plans", &[line(4, BO, "<p>again</p>")]);
    assert_eq!(asked(&mut h), [show("plans", "plans", "bo@example.org: again")]);
}

#[test]
fn a_room_she_is_put_in_later_is_news_and_a_direct_message_is_titled_with_its_person() {
    let mut h = chat();
    h.state_mut().apply(Update::Directs { offered: true, labels: BTreeMap::from([("ana.bo".to_owned(), BO.to_owned())]) });
    h.state_mut().apply(Update::RoomsAdded { rooms: vec!["ana.bo".into(), "late".into()] });
    h.run();
    messages(&mut h, "ana.bo", &[line(1, BO, "<p>hello</p>")]);
    assert_eq!(asked(&mut h), [show("ana.bo", BO, "hello")], "the title says who, so the words stand alone");
    messages(&mut h, "late", &[line(1, ANA, "<p>mine</p>"), line(2, BO, "<p>welcome</p>")]);
    assert_eq!(asked(&mut h), [show("late", "late", "bo@example.org: welcome")]);
    messages(&mut h, "ana.bo", &[line(2, BO, "")]);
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
    messages(&mut h, "general", &[line(2, BO, "<p>later</p>")]);
    assert_eq!(asked(&mut h).len(), 1);
    h.state_mut().apply(Update::SignedOut);
    h.run();
    assert_eq!(asked(&mut h), [clear("general")]);
    assert!(!h.state_mut().open_notified("general"));

    // Signed in again, what the rooms hold is where they start once more.
    h.state_mut().apply(Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] });
    messages(&mut h, "general", &[line(2, BO, "<p>later</p>"), line(3, BO, "<p>while signed out</p>")]);
    assert_eq!(asked(&mut h), []);
}

#[test]
fn a_log_of_what_was_asked_has_no_label_and_no_words() {
    let logged = format!("{:?}", show("plans", "Bo Example", "bo@example.org: the secret plan"));
    assert!(logged.contains("plans") && !logged.contains("secret") && !logged.contains("Bo Example"), "{logged}");
}
