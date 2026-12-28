//! T520: the window offers the groups of people that fit a mention being written, after the people and before everyone, puts
//! in a group's name, and marks the words that name a group the reader is in.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::people_groups::Group;
use crewcraft_ui_model::Command;
use egui::{Event, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const ROOM: &str = "general";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const PEOPLE: [&str; 6] = [ME, "bo.berg@example.org", "bo@example.com", "bo@example.org", "cy@example.org", "dee.bond@example.org"];

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    settle(h);
}

/// Type into whatever has keyboard focus, as a keyboard does.
fn typed(h: &mut Harness<'_, Window>, text: &str) {
    h.event(Event::Text(text.into()));
    settle(h);
}

/// What the window asked for, apart from reading and syncing rooms.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::Room(Command::Read { .. } | Command::Sync { .. }) => None,
        Action::Room(command) => Some(command),
        _ => None,
    });
    commands.collect()
}

fn members(people: &[&str], more: bool) -> Update {
    let people = people.iter().map(|person| ((*person).to_owned(), MemberRole::Member)).collect();
    Update::Mentionable { room: ROOM.into(), members: Members { mine: MemberRole::Member, changes: Changes::Any, more, people } }
}

/// Ana in `general`, where Cy wrote something, with the message box focused.
fn chat(size: [f32; 2], offered: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MentionsOffered(offered));
    apply(&mut h, Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into()] });
    let line = Line { cursor: 5, author: "cy@example.org".into(), html: "<p>the plan</p>".into(), edited: false };
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    if size == PHONE {
        h.state_mut().open_notified(ROOM);
        settle(&mut h);
    }
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Message").focus();
    settle(&mut h);
    h.state_mut().take_actions();
    h
}

fn ask() -> Command {
    Command::ListMentionable { room: ROOM.into() }
}

fn post(text: &str) -> Command {
    Command::Post { room: ROOM.into(), text: text.into() }
}

fn box_focused(h: &Harness<'_, Window>, label: &str) -> bool {
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, label).is_focused()
}

fn written(h: &Harness<'_, Window>, label: &str) -> String {
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, label).value().unwrap_or_default()
}

/// The people offered, in order.
fn offered(h: &Harness<'_, Window>) -> Vec<String> {
    let buttons = h.query_all_by_role(egui::accesskit::Role::Button).filter_map(|node| node.accesskit_node().label());
    buttons.filter(|label| label.contains("@example.") || label.starts_with("everyone") || label.contains(" here)")).collect()
}

fn group(name: &str, here: u32, mine: bool) -> Group {
    Group { name: name.to_owned(), here, mine }
}

fn groups(groups: &[Group]) -> Update {
    Update::Groups { room: ROOM.into(), groups: groups.to_vec() }
}

#[test]
fn a_group_is_offered_after_the_people_and_before_everyone() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        typed(&mut h, "@");
        assert_eq!(asked(&mut h), [ask()]);
        apply(&mut h, groups(&[group("crew", 3, false), group("night-crew", 1, true), group("office", 2, false)]));
        apply(&mut h, members(&PEOPLE, false));
        let shown = offered(&h);
        // However many people there are, two groups have a place.
        assert_eq!(shown[shown.len() - 3..], ["crew (3 people here)", "night-crew (1 person here)", "everyone (6 people)"], "{size:?}");
        assert_eq!(shown.len(), if size == PHONE { 4 } else { 6 });
        assert!(h.query_all_by_label_contains("9 matches").next().is_some(), "five people, three groups and everyone");
        typed(&mut h, "c");
        assert_eq!(offered(&h), ["cy@example.org", "crew (3 people here)", "night-crew (1 person here)"], "{size:?}");
        typed(&mut h, "rew");
        // The whole name of a group is a mention as it is, so Enter sends it.
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [post("@crew")], "{size:?}");
        typed(&mut h, "@nig");
        press(&mut h, Key::Enter);
        assert_eq!((written(&h, "Message").as_str(), box_focused(&h, "Message")), ("@night-crew ", true), "{size:?}");
    }
}

#[test]
fn a_person_with_a_groups_name_is_mentioned_by_their_address() {
    let mut h = chat(DESKTOP, true);
    typed(&mut h, "@c");
    apply(&mut h, groups(&[group("cy", 2, false)]));
    apply(&mut h, members(&PEOPLE, false));
    press(&mut h, Key::Enter);
    assert_eq!(written(&h, "Message"), "@cy@example.org ");
}

#[test]
fn a_message_to_a_group_of_the_readers_stands_out() {
    let marked = |mine: bool, text: &str| {
        let mut h = chat(DESKTOP, true);
        let line = Line { cursor: 6, author: "cy@example.org".into(), html: format!("<p>{text}</p>"), edited: false };
        apply(&mut h, groups(&[group("crew", 3, mine), group("office", 2, false)]));
        apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
        let layouts: Vec<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.contains("@crew") => Some(text.galley.job.sections.len()),
                _ => None,
            })
            .collect();
        assert_eq!(layouts.len(), 1, "{layouts:?}");
        layouts[0] > 1
    };
    assert!(marked(true, "ask @crew now"));
    assert!(!marked(false, "ask @crew now"), "a group of others");
}
