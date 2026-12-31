//! The person's own sections of the room list (T447): their headings, folding them, the dialog that changes them, and the
//! keys that go from room to room.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::RoomSettings;
use crewcraft_client_core::sections::{Edit, Section, edited};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::{Role, Toggled};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const NARROW: [f32; 2] = [360.0, 640.0];
const ROOMS: [&str; 6] = ["budget", "design", "plans", "site", "team", "old"];
/// What a line of the list can begin with, headings too.
const LINES: [&str; 10] = ["budget", "design", "plans", "site", "team", "old", "Clients", "Later", "Other rooms", "Archive"];
const NEW: &str = "Name of a new section";

fn section(name: &str, rooms: &[&str]) -> Section {
    Section { name: name.into(), rooms: rooms.iter().map(|room| (*room).into()).collect() }
}

/// Six rooms: `budget` pinned, `old` in the archive.
fn chat(size: [f32; 2], sections: Vec<Section>) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::Sections { offered: true, sections });
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: ROOMS.map(str::to_owned).to_vec() });
    apply(&mut h, Update::Archive { room: "old".into(), times: Vec::new() });
    apply(&mut h, Update::RoomSettings { room: "budget".into(), settings: RoomSettings { pinned: true, ..RoomSettings::default() } });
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

fn click(h: &mut Harness<'_, Window>, name: &str) {
    let starts = |node: &egui_kittest::Node<'_>| node.accesskit_node().label().is_some_and(|label| label.starts_with(name));
    let found = [Role::RadioButton, Role::Button].into_iter().find_map(|role| h.query_all_by_role(role).find(starts));
    found.unwrap_or_else(|| panic!("no {name}")).click();
    settle(h);
}

fn key(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

fn type_in(h: &mut Harness<'_, Window>, label: &str, text: &str) {
    let node = h.get_by_role_and_label(Role::TextInput, label);
    node.focus();
    node.type_text(text);
    settle(h);
}

/// The rooms and headings of the list, from the top.
fn listed(h: &Harness<'_, Window>) -> Vec<&'static str> {
    let below = h.get_by_label("Rooms only, no direct messages").rect().bottom();
    let right = h.get_by_label("Rooms only, no direct messages").rect().right();
    let buttons = h.query_all_by_role(Role::Button).chain(h.query_all_by_role(Role::Label));
    let mut rows: Vec<_> = buttons
        .filter(|node| node.rect().top() >= below && node.rect().left() < right)
        .filter_map(|node| {
            let node_label = node.accesskit_node().label().or_else(|| node.accesskit_node().value()).unwrap_or_default();
            let line = LINES.into_iter().find(|line| node_label.split(['·', ',']).next().unwrap_or_default().split("  ").next() == Some(line))?;
            Some((node.rect().top(), line))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.dedup();
    rows.into_iter().map(|(_, line)| line).collect()
}

/// Make the change the window asked for, as the server would, and return it.
#[track_caller]
fn answer(h: &mut Harness<'_, Window>, sections: &mut Vec<Section>) -> Edit {
    let actions = h.state_mut().take_actions();
    let mut edits = actions.into_iter().filter_map(|action| match action {
        Action::Room(Command::EditSections { edit }) => Some(edit),
        _ => None,
    });
    let (Some(edit), None) = (edits.next(), edits.next()) else { panic!("not one change") };
    *sections = edited(sections, &edit).unwrap();
    apply(h, Update::Sections { offered: true, sections: sections.clone() });
    edit
}

#[track_caller]
fn assert_focused(h: &Harness<'_, Window>, name: &str) {
    assert!(h.query_all_by_label(name).any(|node| node.is_focused()), "{name} has no focus");
}

fn command(h: &mut Harness<'_, Window>, typed: &str) {
    key(h, Modifiers::COMMAND, Key::K);
    h.get_by_label("Room, person or command").type_text(typed);
    settle(h);
    key(h, Modifiers::NONE, Key::Enter);
}

#[test]
fn rooms_are_listed_under_the_sections_in_the_persons_order() {
    for size in [WIDE, NARROW] {
        let mut h = chat(size, vec![section("Later", &[]), section("Clients", &["site", "budget", "design"])]);
        // The pinned room stays at the top, and a section can be empty.
        assert_eq!(listed(&h), ["budget", "Later", "Clients", "site", "design", "Other rooms", "plans", "team", "Archive", "old"]);
        // Narrowed, the list has no heading without a room.
        apply(&mut h, Update::ReadState { room: "design".into(), unread: 2 });
        click(&mut h, "Unread only");
        // The room being read is listed beside its conversation.
        let unread: &[_] = if size == WIDE { &["budget", "Clients", "design"] } else { &["Clients", "design"] };
        assert_eq!(listed(&h), unread);
        click(&mut h, "All rooms");
        apply(&mut h, Update::Sections { offered: true, sections: Vec::new() });
        assert_eq!(listed(&h), ["budget", "design", "plans", "site", "team", "Archive", "old"]);
    }
}

#[test]
fn a_folded_section_lists_no_rooms_says_what_is_unread_and_unfolds_for_a_room_that_is_opened() {
    let mut h = chat(WIDE, vec![section("Clients", &["site", "design"])]);
    let heading = |h: &Harness<'_, Window>, name: &str| h.get_by_role_and_label(Role::Button, name).accesskit_node().data().is_expanded();
    assert_eq!(heading(&h, "Clients"), Some(true));
    click(&mut h, "Clients");
    assert_eq!(listed(&h), ["budget", "Clients", "Other rooms", "plans", "team", "Archive", "old"]);
    apply(&mut h, Update::ReadState { room: "design".into(), unread: 2 });
    assert_eq!(heading(&h, "Clients, 1 unread"), Some(false));
    // The keys pass over it, but what is unread is found in it.
    click(&mut h, "budget");
    key(&mut h, Modifiers::ALT, Key::ArrowDown);
    assert_eq!(h.state().selected_room(), Some("plans"));
    assert!(!listed(&h).contains(&"design"));
    key(&mut h, Modifiers::ALT | Modifiers::SHIFT, Key::ArrowDown);
    assert_eq!(h.state().selected_room(), Some("design"));
    assert!(listed(&h).contains(&"design"));
    // What is looked for is listed, folded or not.
    click(&mut h, "Clients");
    click(&mut h, "Unread only");
    assert!(listed(&h).contains(&"design"));
}

#[test]
fn the_dialog_puts_the_room_in_sections_and_changes_them_with_the_keyboard() {
    let mut now = Vec::new();
    let mut h = chat(WIDE, Vec::new());
    click(&mut h, "plans");
    click(&mut h, "Options");
    click(&mut h, "Put in a section");
    assert_focused(&h, "No section");
    type_in(&mut h, NEW, "Clients");
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(answer(&mut h, &mut now), Edit::Make { name: "Clients".into(), room: Some("plans".into()) });
    assert!(h.query_by_label("Made Clients, with plans in it.").is_some());
    assert_eq!(h.get_by_role_and_label(Role::RadioButton, "Clients").accesskit_node().toggled(), Some(Toggled::True));
    // The room is in one now, so the next is made without it; focus stayed in the box, which is empty.
    assert_focused(&h, NEW);
    type_in(&mut h, NEW, "Later");
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(answer(&mut h, &mut now), Edit::Make { name: "Later".into(), room: None });

    // The section keeps the focus as it moves, and says that it is at the end.
    h.get_by_label("Up: Later").focus();
    settle(&mut h);
    key(&mut h, Modifiers::NONE, Key::Enter);
    answer(&mut h, &mut now);
    assert_eq!(now, [section("Later", &[]), section("Clients", &["plans"])]);
    assert!(h.query_by_label("Later moved up.").is_some());
    assert_focused(&h, "Up: Later");
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state_mut().take_actions().is_empty() && h.query_by_label("It is there already.").is_some());

    // Another name: refused when it is taken, and focus goes to the section with its new name.
    click(&mut h, "Rename: Later");
    assert_focused(&h, "New name for Later");
    key(&mut h, Modifiers::COMMAND, Key::A);
    type_in(&mut h, "New name for Later", "clients");
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state_mut().take_actions().is_empty() && h.query_by_label("There is a section with that name already.").is_some());
    assert_focused(&h, "New name for Later");
    key(&mut h, Modifiers::COMMAND, Key::A);
    type_in(&mut h, "New name for Later", "Soon");
    key(&mut h, Modifiers::NONE, Key::Enter);
    answer(&mut h, &mut now);
    assert_eq!(now[0].name, "Soon");
    assert_focused(&h, "Rename: Soon");

    click(&mut h, "Soon");
    assert_eq!(answer(&mut h, &mut now), Edit::Put { room: "plans".into(), section: Some("Soon".into()) });
    // One with rooms is removed on a second yes; Esc takes the question back and leaves the dialog open.
    click(&mut h, "Remove: Soon");
    assert_focused(&h, "Remove: Soon");
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert_focused(&h, "Rename: Soon");
    click(&mut h, "Remove: Soon");
    click(&mut h, "Remove: Soon");
    answer(&mut h, &mut now);
    assert_eq!(now, [section("Clients", &[])]);
    assert_focused(&h, NEW);
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label(NEW).is_none());
    assert_focused(&h, "Put in a section");
}

#[test]
fn a_room_moves_within_its_section_and_out_of_it() {
    let mut now = vec![section("Clients", &["site", "plans"])];
    let mut h = chat(WIDE, now.clone());
    click(&mut h, "plans");
    click(&mut h, "Options");
    click(&mut h, "Section: Clients");
    assert_focused(&h, "Clients");
    click(&mut h, "Move room up");
    answer(&mut h, &mut now);
    assert_eq!(now, [section("Clients", &["plans", "site"])]);
    click(&mut h, "No section");
    answer(&mut h, &mut now);
    assert_eq!(now, [section("Clients", &["site"])]);
    // What the server cannot do is said in the dialog, which covers the window.
    click(&mut h, "Clients");
    h.state_mut().take_actions();
    apply(&mut h, Update::Failed("Too many changes at once.".into()));
    let dialog = h.get_by_label("Sections of the room list").rect();
    assert!(
        h.query_all_by_label("Too many changes at once.")
            .any(|node| node.rect().left() >= dialog.left() && node.rect().top() < dialog.bottom() + 40.0)
    );
}

#[test]
fn the_command_box_opens_the_dialog_without_a_room_and_an_older_server_offers_none() {
    let mut h = chat(NARROW, vec![section("Clients", &[])]);
    command(&mut h, "sections");
    assert_focused(&h, NEW);
    assert!(h.query_by_label("No section").is_none());
    key(&mut h, Modifiers::NONE, Key::Escape);
    apply(&mut h, Update::Sections { offered: false, sections: Vec::new() });
    click(&mut h, "plans");
    click(&mut h, "Options");
    assert!(h.query_by_label("Mute").is_some() && h.query_by_label("Put in a section").is_none());
    key(&mut h, Modifiers::COMMAND, Key::K);
    h.get_by_label("Room, person or command").type_text("sections");
    settle(&mut h);
    assert!(h.query_by_label("Nothing matches.").is_some());
}

#[test]
fn the_dialog_fits_a_phone_with_as_many_sections_and_as_long_names_as_there_can_be() {
    let long = |at: usize| format!("{at:0>64}");
    let sections = (0..50).map(|at| section(&long(at), &[])).collect();
    let mut h = chat(NARROW, sections);
    click(&mut h, "budget");
    click(&mut h, "Options");
    click(&mut h, "Put in a section");
    let done = h.get_by_label("Done").rect();
    assert!(done.bottom() <= NARROW[1] && done.left() >= 0.0, "{done:?}");
    for text in ["Up", "Down", "Rename", "Remove"] {
        let rect = h.get_by_label(&format!("{text}: {}", long(0))).rect();
        assert!(rect.left() >= 0.0 && rect.right() <= NARROW[0], "{text}: {rect:?}");
        assert!(rect.height() >= 44.0, "{text} is as high as a finger needs: {rect:?}");
    }
}
