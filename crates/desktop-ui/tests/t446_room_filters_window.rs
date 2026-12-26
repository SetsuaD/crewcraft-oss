//! The buttons that narrow the room list to what is unread, direct messages or rooms (T446).
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{RoomSettings, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::{Role, Toggled};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 700.0];
const NARROW: [f32; 2] = [420.0, 800.0];
const ALL: &str = "All rooms and direct messages";
const UNREAD: &str = "Unread only";
const DIRECT: &str = "Direct messages only";
const ROOMS: &str = "Rooms only, no direct messages";

/// What the rooms read as in the list. The archive room comes last.
const LISTED: [&str; 6] = ["bo@example.org", "design", "Notes to self", "plans", "site", "old plans"];

fn signed_in() -> Update {
    let rooms = ["design", "dm-1", "notes", "plans", "site", "old plans"];
    Update::SignedIn { email: "ana@example.org".into(), rooms: rooms.map(str::to_owned).to_vec() }
}

/// `plans` and the direct message with bo are unread; `design` is open where the layout shows a conversation.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let labels = [("dm-1", "bo@example.org"), ("notes", "Notes to self")];
    let labels = labels.map(|(room, label)| (room.to_owned(), label.to_owned())).into_iter().collect();
    apply(&mut h, Update::Directs { offered: true, labels });
    apply(&mut h, signed_in());
    apply(&mut h, Update::Archive { room: "old plans".into(), times: Vec::new() });
    let line = Line { cursor: 1, author: "bo@example.org".into(), html: "<p>Hello</p>".into(), edited: false };
    apply(&mut h, Update::Snapshot { room: "design".into(), shown: vec![Shown::Line(line)] });
    if size == WIDE {
        click(&mut h, "design");
    }
    unread(&mut h, "plans", 2);
    unread(&mut h, "dm-1", 1);
    h
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn unread(h: &mut Harness<'_, Window>, room: &str, unread: u32) {
    apply(h, Update::ReadState { room: room.into(), unread: unread.into() });
}

/// Click the button that starts with `name`.
fn click(h: &mut Harness<'_, Window>, name: &str) {
    let starts = |node: &egui_kittest::Node<'_>| node.accesskit_node().label().is_some_and(|label| label.starts_with(name));
    h.query_all_by_role(Role::Button).find(starts).unwrap_or_else(|| panic!("no {name}")).click();
    settle(h);
}

/// The rooms listed, from the top, without what a row says after the name.
fn listed(h: &Harness<'_, Window>) -> Vec<&'static str> {
    let below = h.get_by_label(ROOMS).rect().bottom();
    let mut rows: Vec<_> = h
        .query_all_by_role(Role::Button)
        .filter(|node| node.rect().top() >= below)
        .filter_map(|node| {
            let label = node.accesskit_node().label().unwrap_or_default();
            let room = LISTED.into_iter().find(|room| label.split("  ").next() == Some(room))?;
            Some((node.rect().top(), room))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, room)| room).collect()
}

fn key(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

fn command(h: &mut Harness<'_, Window>, typed: &str) {
    key(h, Modifiers::COMMAND, Key::K);
    h.get_by_label("Room, person or command").type_text(typed);
    settle(h);
    key(h, Modifiers::NONE, Key::Enter);
}

#[track_caller]
fn assert_focused(h: &Harness<'_, Window>, name: &str) {
    assert!(h.query_all_by_label(name).any(|node| node.is_focused()), "{name} has no focus");
}

#[test]
fn each_button_lists_its_rooms_and_says_that_it_is_chosen() {
    for size in [WIDE, NARROW] {
        let mut h = chat(size);
        assert_eq!(listed(&h), LISTED);
        // The room being read is listed beside its conversation, unread or not.
        let unread: &[_] = if size == WIDE { &["bo@example.org", "design", "plans"] } else { &["bo@example.org", "plans"] };
        for (button, rooms) in
            [(UNREAD, unread), (DIRECT, &["bo@example.org", "Notes to self"]), (ROOMS, &["design", "plans", "site", "old plans"]), (ALL, &LISTED)]
        {
            click(&mut h, button);
            assert_eq!(listed(&h), rooms, "{button}");
            for each in [ALL, UNREAD, DIRECT, ROOMS] {
                let chosen = h.get_by_label(each).accesskit_node().toggled() == Some(Toggled::True);
                assert_eq!(chosen, each == button, "{each} after {button}");
            }
            // One row of buttons, in a panel as wide as it is at first.
            assert!([ALL, UNREAD, DIRECT, ROOMS].windows(2).all(|two| h.get_by_label(two[0]).rect().right() < h.get_by_label(two[1]).rect().left()));
            assert_eq!(h.query_by_label(&format!("{} of 6 shown", rooms.len())).is_some(), button != ALL);
        }
    }
}

#[test]
fn a_room_stays_among_the_unread_while_it_is_read_and_goes_after() {
    let mut h = chat(WIDE);
    apply(&mut h, Update::RoomSettings { room: "plans".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    click(&mut h, UNREAD);
    click(&mut h, "plans");
    assert_eq!(listed(&h), ["bo@example.org", "plans"]);
    click(&mut h, "bo@");
    assert_eq!(listed(&h), ["bo@example.org"]);
    unread(&mut h, "site", 1);
    assert_eq!(listed(&h), ["bo@example.org", "site"]);
}

#[test]
fn an_empty_list_says_why() {
    let mut h = chat(NARROW);
    unread(&mut h, "plans", 0);
    unread(&mut h, "dm-1", 0);
    click(&mut h, UNREAD);
    assert_eq!(listed(&h), LISTED[..0]);
    h.get_by_label("Nothing is unread.");
    apply(&mut h, Update::Directs { offered: true, labels: Default::default() });
    click(&mut h, DIRECT);
    h.get_by_label("No direct messages yet.");
}

#[test]
fn what_is_typed_narrows_it_further_and_finds_hidden_rooms_of_that_kind() {
    let mut h = chat(WIDE);
    for room in ["site", "dm-1"] {
        apply(&mut h, Update::RoomSettings { room: room.into(), settings: RoomSettings { hidden: true, ..RoomSettings::default() } });
    }
    click(&mut h, ROOMS);
    assert_eq!(listed(&h), ["design", "plans", "old plans"]);
    let typed = |h: &mut Harness<'_, Window>, text: &str| {
        h.get_by_label("Search rooms").focus();
        settle(h);
        h.get_by_label("Search rooms").type_text(text);
        settle(h);
    };
    typed(&mut h, "e");
    assert_eq!(listed(&h), ["design", "site"]);
    click(&mut h, DIRECT);
    assert_eq!(listed(&h), ["Notes to self", "bo@example.org"]);
    typed(&mut h, "zz");
    h.get_by_label("No room matches.");
}

#[test]
fn keys_and_commands_follow_the_list() {
    let mut h = chat(WIDE);
    click(&mut h, ROOMS);
    key(&mut h, Modifiers::ALT, Key::ArrowDown);
    key(&mut h, Modifiers::ALT, Key::ArrowDown);
    assert_eq!(h.state().selected_room(), Some("site"), "past the notes, which are not listed");
    command(&mut h, "/only direct");
    assert_eq!(listed(&h), ["bo@example.org", "Notes to self"]);
    assert_focused(&h, DIRECT);
    // Focus that would go to a room that is not listed goes to the button that says why.
    h.get_by_label("Message").focus();
    settle(&mut h);
    key(&mut h, Modifiers::NONE, Key::F6);
    assert_focused(&h, DIRECT);
    // A room asked for by name is listed again.
    command(&mut h, "design");
    assert_eq!(listed(&h), LISTED);
    // On a phone the command shows the list.
    let mut h = chat(NARROW);
    click(&mut h, "design");
    command(&mut h, "/only unread");
    assert_eq!(listed(&h), ["bo@example.org", "plans"]);
}

#[test]
fn it_outlives_a_lost_connection_and_not_a_sign_out_and_a_notification_shows_its_room() {
    let mut h = chat(WIDE);
    click(&mut h, DIRECT);
    apply(&mut h, signed_in());
    assert_eq!(listed(&h), ["bo@example.org", "Notes to self"]);
    assert!(h.state_mut().open_notified("site"));
    settle(&mut h);
    assert_eq!(listed(&h), LISTED);
    assert_focused(&h, "site");
    click(&mut h, DIRECT);
    apply(&mut h, Update::SignedOut);
    apply(&mut h, signed_in());
    assert_eq!(h.get_by_label(ALL).accesskit_node().toggled(), Some(Toggled::True));
}
