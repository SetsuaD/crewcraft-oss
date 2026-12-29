//! Dragging rooms and sections in the room list with the mouse (T515): where they land, what is said, and what takes none.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::RoomSettings;
use crewcraft_client_core::sections::{Edit, Section, edited};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, Modifiers, Pos2, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const ROOMS: [&str; 6] = ["budget", "design", "plans", "site", "team", "old"];
/// What a line of the list can begin with, headings too.
const LINES: [&str; 11] = ["budget", "design", "plans", "site", "team", "old", "Clients", "Later", "Other rooms", "Archive", "Empty"];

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

fn key(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

/// The rooms and headings of the list with their places, from the top.
fn lines(h: &Harness<'_, Window>) -> Vec<(Rect, String)> {
    let top = h.get_by_label("Rooms only, no direct messages").rect();
    let nodes = h.query_all_by_role(Role::Button).chain(h.query_all_by_role(Role::Label));
    let mut lines: Vec<_> = nodes
        .filter(|node| node.rect().top() >= top.bottom() && node.rect().left() < top.right())
        .map(|node| {
            let text = node.accesskit_node().label().or_else(|| node.accesskit_node().value()).unwrap_or_default();
            (node.rect(), text.split(['\u{b7}', ',']).next().unwrap_or_default().split("  ").next().unwrap_or_default().to_owned())
        })
        .filter(|(_, text)| LINES.contains(&text.as_str()) || text.starts_with("room "))
        .collect();
    lines.sort_by(|a, b| a.0.top().total_cmp(&b.0.top()));
    lines
}

fn listed(h: &Harness<'_, Window>) -> Vec<String> {
    lines(h).into_iter().map(|(_, text)| text).collect()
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

fn two() -> Vec<Section> {
    vec![section("Clients", &["plans", "site"]), section("Later", &["design"])]
}

#[track_caller]
fn line(h: &Harness<'_, Window>, name: &str) -> Rect {
    lines(h).into_iter().find(|(_, text)| text == name).unwrap_or_else(|| panic!("no {name}")).0
}

/// Press on the line `from`, move to `to`, and stay there with the button down.
fn hold(h: &mut Harness<'_, Window>, from: &str, to: Pos2) {
    let at = line(h, from).center();
    h.hover_at(at);
    h.run();
    h.drag_at(at);
    h.step();
    h.hover_at(at + egui::vec2(0.0, 12.0));
    h.step();
    h.hover_at(to);
    h.step();
    h.step();
}

fn drop(h: &mut Harness<'_, Window>, from: &str, to: Pos2) {
    hold(h, from, to);
    h.drop_at(to);
    settle(h);
}

fn click(h: &mut Harness<'_, Window>, name: &str) {
    let at = line(h, name).center();
    h.hover_at(at);
    h.step();
    h.drag_at(at);
    h.step();
    h.drop_at(at);
    settle(h);
}

fn upper(rect: Rect) -> Pos2 {
    rect.center_top() + egui::vec2(0.0, 3.0)
}

fn lower(rect: Rect) -> Pos2 {
    rect.center_bottom() - egui::vec2(0.0, 3.0)
}

#[test]
fn a_room_lands_where_it_is_let_go() {
    let mut now = two();
    let mut h = chat(WIDE, now.clone());
    assert_eq!(listed(&h), ["budget", "Clients", "plans", "site", "Later", "design", "Other rooms", "team", "Archive", "old"]);
    h.state_mut().take_actions();

    // Beside another room, before or after it.
    let to = upper(line(&h, "plans"));
    hold(&mut h, "team", to);
    let note = h.get_by_label("Put team in Clients").rect();
    assert!(note.width() > 2.0 * note.height(), "it reads as a line: {note:?}");
    h.drop_at(to);
    settle(&mut h);
    answer(&mut h, &mut now);
    assert_eq!(now[0].rooms, ["team", "plans", "site"]);
    assert_eq!(h.state().announcement(), Some("team is in Clients now."));
    let to = lower(line(&h, "site"));
    drop(&mut h, "team", to);
    answer(&mut h, &mut now);
    assert_eq!(now[0].rooms, ["plans", "site", "team"]);

    // On a heading it goes last in that section.
    let to = line(&h, "Later").center();
    drop(&mut h, "plans", to);
    answer(&mut h, &mut now);
    assert_eq!((now[0].rooms.len(), now[1].rooms.as_slice()), (2, ["design".to_owned(), "plans".to_owned()].as_slice()));
    // Nobody else is there now, so its heading shows only while there is something to put there.
    assert!(!listed(&h).contains(&"Other rooms".to_owned()));
    let to = line(&h, "plans").center();
    hold(&mut h, "design", to);
    let to = line(&h, "Other rooms").center();
    h.hover_at(to);
    h.step();
    h.step();
    h.get_by_label("Take design out of its section");
    h.drop_at(to);
    settle(&mut h);
    answer(&mut h, &mut now);
    assert_eq!(listed(&h), ["budget", "Clients", "site", "team", "Later", "plans", "Other rooms", "design", "Archive", "old"]);

    // An archived room can be in a section, and goes back.
    let to = line(&h, "Clients").center();
    drop(&mut h, "old", to);
    answer(&mut h, &mut now);
    assert_eq!(now[0].rooms, ["site", "team", "old"]);
}

#[test]
fn a_section_goes_before_or_after_another_with_its_rooms() {
    let mut now = two();
    now.push(section("Empty", &[]));
    let mut h = chat(WIDE, now.clone());
    h.state_mut().take_actions();
    let names = |now: &[Section]| now.iter().map(|section| section.name.clone()).collect::<Vec<_>>();

    // Which half of the whole section, not of the line.
    let to = lower(line(&h, "site"));
    hold(&mut h, "Later", to);
    assert!(h.query_by_label("Move Later after Clients").is_none(), "it is there already");
    h.drop_at(to);
    settle(&mut h);
    assert_eq!(h.state_mut().take_actions(), []);
    let to = lower(line(&h, "Clients"));
    hold(&mut h, "Later", to);
    h.get_by_label("Move Later before Clients");
    h.drop_at(to);
    settle(&mut h);
    answer(&mut h, &mut now);
    assert_eq!(names(&now), ["Later", "Clients", "Empty"]);
    assert_eq!(h.state().announcement(), Some("Later is before Clients now."));

    // Above and below all sections: first and last.
    let to = line(&h, "budget").center();
    drop(&mut h, "Empty", to);
    answer(&mut h, &mut now);
    assert_eq!(names(&now), ["Empty", "Later", "Clients"]);
    let to = line(&h, "team").center();
    drop(&mut h, "Empty", to);
    answer(&mut h, &mut now);
    assert_eq!(names(&now), ["Later", "Clients", "Empty"]);
    assert_eq!(now[1].rooms, ["plans", "site"]);
}

#[test]
fn what_changes_nothing_asks_for_nothing_and_a_click_stays_a_click() {
    let mut h = chat(WIDE, two());
    h.state_mut().take_actions();
    let nothing = |h: &mut Harness<'static, Window>, from: &str, to: Pos2| {
        drop(h, from, to);
        assert_eq!(h.state_mut().take_actions(), [], "{from}");
    };
    // Where it is already; among the pinned rooms; an open room in the archive; outside the list.
    let to = lower(line(&h, "plans"));
    nothing(&mut h, "plans", to);
    let to = upper(line(&h, "site"));
    nothing(&mut h, "plans", to);
    let to = line(&h, "budget").center();
    nothing(&mut h, "plans", to);
    let to = line(&h, "old").center();
    nothing(&mut h, "plans", to);
    let beside = Pos2::new(700.0, line(&h, "Later").center().y);
    nothing(&mut h, "plans", beside);
    // A pinned room is listed at the top whatever its section.
    let to = line(&h, "Later").center();
    nothing(&mut h, "budget", to);

    // Esc gives up.
    let to = line(&h, "Later").center();
    hold(&mut h, "plans", to);
    h.get_by_label("Put plans in Later");
    key(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("Put plans in Later").is_none());
    h.drop_at(to);
    settle(&mut h);
    assert_eq!(h.state_mut().take_actions(), []);

    // Let go on another page, it lands nowhere, also once the list is back under the pointer.
    hold(&mut h, "plans", to);
    let page = |h: &mut Harness<'static, Window>, name: &str| {
        h.get_by_role_and_label(Role::Button, name).focus();
        h.step();
        h.key_press(Key::Enter);
        h.step();
        h.step();
    };
    page(&mut h, "Calendar");
    assert!(h.query_by_label("Rooms only, no direct messages").is_none());
    h.drop_at(to);
    h.step();
    h.hover_at(to);
    page(&mut h, "Chat");
    assert!(h.query_by_label("Rooms only, no direct messages").is_some());
    let asked = h.state_mut().take_actions();
    assert!(!asked.iter().any(|action| matches!(action, Action::Room(Command::EditSections { .. }))), "{asked:?}");

    // Pressed without moving, a room opens and a heading folds.
    click(&mut h, "site");
    let opened = h.state_mut().take_actions();
    let read = Action::Room(Command::Read { room: "site".into() });
    assert!(opened.contains(&read), "{opened:?}");
    click(&mut h, "Later");
    assert!(!listed(&h).contains(&"design".to_owned()));

    // Not in the phone layout, where the list is for a finger.
    let mut h = chat([360.0, 900.0], two());
    h.state_mut().take_actions();
    let to = line(&h, "Later").center();
    hold(&mut h, "plans", to);
    assert!(h.query_by_label("Put plans in Later").is_none());
}

#[test]
fn a_finger_scrolls_the_list_and_drags_nothing() {
    let mut h = chat(WIDE, two());
    h.state_mut().take_actions();
    let (from, to) = (line(&h, "plans").center(), line(&h, "Later").center());
    let touch = |h: &mut Harness<'static, Window>, phase, pos: Pos2| {
        h.event(egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos, force: None });
    };
    h.hover_at(from);
    touch(&mut h, egui::TouchPhase::Start, from);
    h.drag_at(from);
    h.step();
    for pos in [from + egui::vec2(0.0, 12.0), to] {
        touch(&mut h, egui::TouchPhase::Move, pos);
        h.hover_at(pos);
        h.step();
    }
    h.step();
    assert!(h.query_by_label("Put plans in Later").is_none());
    touch(&mut h, egui::TouchPhase::End, to);
    h.drop_at(to);
    settle(&mut h);
    assert_eq!(h.state_mut().take_actions(), []);
}

#[test]
fn a_long_list_scrolls_while_something_is_held_at_its_edge() {
    let names: Vec<String> = (10..60).map(|n| format!("room {n}")).collect();
    let mut h = chat([1100.0, 500.0], vec![section("Clients", &["room 10"])]);
    apply(&mut h, Update::SignedIn { email: "ana@example.org".into(), rooms: names });
    let before = line(&h, "room 12").top();
    hold(&mut h, "room 11", Pos2::new(150.0, 490.0));
    for _ in 0..20 {
        h.step();
    }
    assert!(line(&h, "room 12").top() < before - 60.0, "it moves up under the pointer");
}
