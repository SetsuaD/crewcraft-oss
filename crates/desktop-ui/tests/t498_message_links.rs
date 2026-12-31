//! T498: a link to a room or a message is copied from the window, stands in a message as a link, and opens its place:
//! at once, or after signing in; and the window says so when it leads to another server or to a room the person is not in.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::text::formatted;
use crewcraft_desktop_ui::{Action, Screen, Update, Window, fonts};
use crewcraft_server_core::render::render;
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, OutputCommand};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const SERVER: &str = "Chat.example.org:7443";
const ROOM: &str = "crewcraft://open?server=chat.example.org:7443&room=site-north";
const MESSAGE: &str = "crewcraft://open?server=chat.example.org:7443&room=site-north&message=71";

fn line(cursor: u64, text: &str) -> Shown {
    Shown::Line(Line { cursor, author: ME.to_owned(), html: render(text), edited: false })
}

fn start(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::Enrolled { server: SERVER.to_owned() });
    h.run();
    h
}

fn sign_in(h: &mut Harness<'static, Window>, first: &str) {
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".to_owned(), "site-north".to_owned()] });
    h.state_mut().apply(Update::Snapshot { room: "general".to_owned(), shown: vec![line(5, first)] });
    h.state_mut().apply(Update::Snapshot { room: "site-north".to_owned(), shown: vec![line(71, "the gate is open"), line(72, "closed again")] });
    h.run();
    h.state_mut().take_actions();
}

fn press(h: &mut Harness<'static, Window>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.step();
}

fn copied(h: &Harness<'static, Window>) -> Vec<String> {
    let text = |command: &OutputCommand| if let OutputCommand::CopyText(text) = command { Some(text.clone()) } else { None };
    h.output().platform_output.commands.iter().filter_map(text).collect()
}

fn says(h: &Harness<'static, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

#[test]
fn a_link_in_a_message_is_a_link_wherever_it_stands() {
    for text in [MESSAGE.to_owned(), format!("see {MESSAGE}."), format!("({MESSAGE}), thanks"), format!("**{MESSAGE}**")] {
        let read = formatted(&render(&text));
        assert_eq!(read.links.iter().map(|link| link.address.as_str()).collect::<Vec<_>>(), [MESSAGE], "{text}");
    }
    for other in ["crewcraft://enroll?server=chat.example.org:1&code=a", "crewcraft://open?room=a", "crewcraft:open", "a crew c"] {
        assert!(formatted(&render(other)).links.is_empty(), "{other}");
    }
}

#[test]
fn a_link_to_a_message_or_a_room_is_copied() {
    let mut h = start([1100.0, 800.0]);
    sign_in(&mut h, "hello");
    press(&mut h, "site-north");
    h.run();
    h.get_by_label_contains("the gate is open").click();
    h.run();
    press(&mut h, "Copy link");
    assert_eq!(copied(&h), [MESSAGE]);
    h.run();
    assert_eq!(h.state().announcement(), Some("Link copied."));
    press(&mut h, "Options");
    h.run();
    press(&mut h, "Copy link to room");
    assert_eq!(copied(&h), [ROOM]);
    assert_eq!(h.state_mut().take_actions().iter().filter(|action| matches!(action, Action::OpenLink { .. })).count(), 0);
}

#[test]
fn a_pressed_link_opens_its_message_here_and_not_in_a_browser() {
    for (link, words, says_so) in [(MESSAGE, "the gate is open", true), (ROOM, "closed again", true)] {
        let mut h = start([1100.0, 800.0]);
        sign_in(&mut h, link);
        assert_eq!(h.state().selected_room(), Some("general"));
        let place = h.get_by_role_and_label(Role::Link, link);
        place.focus();
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert_eq!(h.state().selected_room(), Some("site-north"));
        assert_eq!(says(&h, words), says_so);
        assert_eq!(h.state().announcement(), Some("Opened site-north."));
        assert!(!h.state_mut().take_actions().iter().any(|action| matches!(action, Action::OpenLink { .. })));
    }
}

#[test]
fn an_old_message_is_loaded_and_a_room_of_the_phone_opens() {
    let mut h = start([390.0, 700.0]);
    sign_in(&mut h, "hello");
    assert!(h.state_mut().open_place(&MESSAGE.replace("71", "12")));
    h.run();
    let asked = Action::Room(Command::LoadAround { room: "site-north".to_owned(), target: 12 });
    assert!(h.state_mut().take_actions().contains(&asked));
    assert!(says(&h, "closed again"), "the phone shows the conversation");
    let mut h = start([390.0, 700.0]);
    sign_in(&mut h, "hello");
    assert!(!says(&h, "closed again") && h.state_mut().open_place(ROOM));
    h.run();
    assert!(says(&h, "closed again"), "for a room too");
}

#[test]
fn a_link_waits_until_somebody_signed_in() {
    let mut h = start([1100.0, 800.0]);
    assert!(h.state_mut().open_place(ROOM));
    h.run();
    assert_eq!(h.state().screen(), Screen::SignIn);
    sign_in(&mut h, "hello");
    assert_eq!(h.state().selected_room(), Some("site-north"));
    // Once: signing in again after a lost connection stays where the person is.
    press(&mut h, "general");
    sign_in(&mut h, "hello");
    assert_eq!(h.state().selected_room(), Some("general"));
}

#[test]
fn a_link_that_leads_nowhere_here_says_so_and_changes_nothing() {
    let mut h = start([1100.0, 800.0]);
    sign_in(&mut h, "hello");
    for (link, why) in [
        (MESSAGE.replace("chat.", "other."), "This link leads to another server, other.example.org:7443."),
        (MESSAGE.replace("north", "south"), "You are not in the room this link leads to, or it is no longer there."),
    ] {
        assert!(h.state_mut().open_place(&link));
        h.run();
        assert!(says(&h, why), "{why}");
        assert_eq!(h.state().selected_room(), Some("general"));
    }
    assert!(!h.state_mut().open_place("https://example.org") && !h.state_mut().open_place("crewcraft://open?room=general"));
    // A room the person hid is still theirs.
    h.state_mut().apply(Update::RoomSettings {
        room: "site-north".to_owned(),
        settings: crewcraft_proto::room_settings::RoomSettings { hidden: true, ..Default::default() },
    });
    assert!(h.state_mut().open_place(ROOM));
    assert_eq!(h.state().selected_room(), Some("site-north"));
}
