//! T597: in a wide window too the room's settings are behind the Options button, so that messages get the space. What opens
//! a part of the room stays in sight.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const PARTS: [&str; 3] = ["Members", "Card of bo@example.org", "Library"];
const REST: [&str; 5] = ["Mark as unread", "Mark as read", "Copy link to room", "Pin to top", "Hide from list"];

/// A direct message and another room.
fn window() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    for update in [
        Update::Enrolled { server: "chat.example.org".into() },
        Update::MembersOffered(true),
        Update::DirectoryOffered(true),
        Update::Library(crewcraft_ui_model::library::News::Offered(true)),
        Update::Directs { offered: true, labels: BTreeMap::from([("bo".to_owned(), "bo@example.org".to_owned())]) },
        Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["bo".into(), "design".into()] },
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    open(&mut h, "bo@example.org");
    h
}

fn open(h: &mut Harness<'_, Window>, room: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::Button, room).click();
    h.run();
    h.state_mut().take_actions();
}

fn shown<'a>(h: &Harness<'_, Window>, of: &[&'a str]) -> Vec<&'a str> {
    of.iter().copied().filter(|label| h.query_by_label(label).is_some()).collect()
}

fn expanded(h: &Harness<'_, Window>) -> Option<bool> {
    h.get_by_label("Options").accesskit_node().data().is_expanded()
}

#[test]
fn the_parts_of_a_room_are_in_sight_and_its_settings_behind_options() {
    let mut h = window();
    assert_eq!((shown(&h, &PARTS).len(), shown(&h, &REST).len(), expanded(&h)), (3, 0, Some(false)));
    let line = h.get_by_label("Options").rect();
    assert!(PARTS.iter().all(|part| h.get_by_label(part).rect().y_range() == line.y_range()), "one row");

    h.get_by_label("Options").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!((shown(&h, &PARTS).len(), shown(&h, &REST).len(), expanded(&h)), (3, REST.len(), Some(true)));
    assert_eq!(h.get_by_label("Options").rect(), line, "nothing the person just used moves");
    assert!(h.get_by_label("Options").is_focused());
    h.get_by_label("Mark as read").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::Read { room: "bo".into() })]);
    assert_eq!(expanded(&h), Some(true));

    open(&mut h, "design");
    assert_eq!((shown(&h, &PARTS), expanded(&h)), (vec!["Members", "Library"], Some(false)), "another room");
}
