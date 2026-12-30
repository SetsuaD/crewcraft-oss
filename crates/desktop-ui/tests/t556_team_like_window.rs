//! T556: the New team form offers to start with the channels of a team the person is in, on a wide window and a phone, from
//! the keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::MemberRole;
use crewcraft_proto::teams::{ChannelKind, Team};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const GENERAL: &str = "crew-general";
const SITE: &str = "crew-site";
const ADD: &str = "Add channel to Crew";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// Ana's teams: Crew, where she has `role`, and Office, where she is a member. Both have a General.
fn teams(role: MemberRole, crew: &str, channels: &[&str]) -> Update {
    let listed = |general: &str, others: &[&str]| {
        let others = others.iter().map(|room| ((*room).to_owned(), ChannelKind::Whole));
        std::iter::once((general.to_owned(), ChannelKind::General)).chain(others).collect()
    };
    let team = |team: &str, name: &str, role, channels| Team { team: team.into(), name: name.into(), role, channels };
    Update::Teams {
        offered: true,
        teams: vec![team("crew", crew, role, listed(GENERAL, channels)), team("office", "Office", MemberRole::Member, listed("office-general", &[]))],
    }
}

fn details(rooms: &[(&str, &str)]) -> Update {
    let details: BTreeMap<_, _> = rooms.iter().map(|(room, name)| ((*room).to_owned(), ((*name).to_owned(), String::new()))).collect();
    Update::RoomDetails { offered: true, details }
}

const NAMES: [(&str, &str); 4] = [(GENERAL, "General"), (SITE, "Building site"), ("office-general", "General"), ("plans", "Plans")];

/// Ana in Crew with two channels, in Office, and in the room Plans, which is open.
fn chat(size: [f32; 2], role: MemberRole) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MembersOffered(true));
    apply(&mut h, Update::CreateRoomsOffered(true));
    apply(&mut h, teams(role, "Crew", &[SITE]));
    apply(&mut h, details(&NAMES));
    // The names sort the other way round than the channels are to be listed.
    let rooms = ["plans", SITE, GENERAL, "office-general"].map(str::to_owned).to_vec();
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms });
    h.state_mut().take_actions();
    h
}

fn key(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

/// Tab to the control whose name begins with `label`, and press Enter.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..80 {
        if focus(h).starts_with(label) {
            return key(h, Modifiers::NONE, Key::Enter);
        }
        key(h, Modifiers::NONE, Key::Tab);
    }
    panic!("Tab did not reach {label:?}");
}

/// The name of the control with keyboard focus; empty for none.
fn focus(h: &Harness<'_, Window>) -> String {
    let labelled = |label: &str| h.query_all_by_label(label).any(|node| node.is_focused()).then(|| label.to_owned());
    let named = [Role::Button, Role::CheckBox, Role::RadioButton].into_iter().flat_map(|role| h.query_all_by_role(role));
    let button = named.into_iter().find(|node| node.is_focused()).and_then(|node| node.accesskit_node().label());
    button.or_else(|| ["Room name", "Team name", "Channel name", "Find people by email address"].into_iter().find_map(labelled)).unwrap_or_default()
}

fn type_text(h: &mut Harness<'_, Window>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    settle(h);
}

fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::Room(command) => Some(command),
        _ => None,
    });
    let asks = |command: &Command| {
        matches!(
            command,
            Command::CreateRoom { .. }
                | Command::CreateTeam { .. }
                | Command::CreateTeamLike { .. }
                | Command::AddChannel { .. }
                | Command::DescribeRoom { .. }
                | Command::EditSections { .. }
        )
    };
    commands.filter(asks).collect()
}

fn starts_with(h: &Harness<'_, Window>) -> Option<String> {
    h.query_by_role_and_label(Role::ComboBox, "Start with the channels of").map(|node| node.accesskit_node().value().unwrap_or_default())
}

const MORE: &str = "The new team gets channels with the same names, topics and rules for who can write.";

#[test]
fn a_team_is_made_with_the_channels_of_the_one_that_is_picked() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, MemberRole::Member);
        apply(&mut h, Update::TeamsLike(true));
        activate(&mut h, "New team");
        type_text(&mut h, "Night shift");
        assert_eq!(starts_with(&h).as_deref(), Some("No other team"));
        assert!(h.query_by_label_contains(MORE).is_none());
        h.get_by_role_and_label(Role::ComboBox, "Start with the channels of").focus();
        settle(&mut h);
        key(&mut h, Modifiers::NONE, Key::Enter);
        // The list of them opens after the picker in the order of Tab.
        // The room list has buttons of the same names, to the left.
        let left = h.get_by_role_and_label(Role::ComboBox, "Start with the channels of").rect().left();
        for name in ["No other team", "Crew", "Office"] {
            let found = h.query_all_by_role(Role::Button).filter(|node| node.accesskit_node().label().as_deref() == Some(name));
            let row = found.map(|node| node.rect()).find(|rect| rect.left() >= left).unwrap();
            assert!(row.right() <= size[0] && (size == WIDE || row.height() >= 44.0), "{name}: {row:?}");
        }
        activate(&mut h, "Office");
        assert!(h.get_by_role_and_label(Role::ComboBox, "Start with the channels of").is_focused());
        assert_eq!(starts_with(&h).as_deref(), Some("Office"));
        assert!(h.query_by_label_contains(MORE).is_some());
        activate(&mut h, "Create team");
        assert_eq!(asked(&mut h), [Command::CreateTeamLike { name: "Night shift".into(), people: Vec::new(), like: "office".into() }]);
        // It was refused, and she is not in Office any more: the form does not offer it.
        apply(&mut h, Update::RoomNotMade { reason: "No team was made.".into() });
        let mut left = teams(MemberRole::Member, "Crew", &[SITE]);
        if let Update::Teams { teams, .. } = &mut left {
            teams.pop();
        }
        apply(&mut h, left);
        assert_eq!(starts_with(&h).as_deref(), Some("No other team"));
        activate(&mut h, "Create team");
        assert_eq!(asked(&mut h), [Command::CreateTeam { name: "Night shift".into(), people: Vec::new() }]);
    }
}

#[test]
fn only_a_team_is_offered_it_and_only_by_a_server_that_can() {
    let mut h = chat(WIDE, MemberRole::Owner);
    activate(&mut h, "New team");
    assert_eq!(starts_with(&h), None);
    apply(&mut h, Update::TeamsLike(true));
    assert!(starts_with(&h).is_some());
    activate(&mut h, "Cancel");
    for other in ["New room", ADD] {
        activate(&mut h, other);
        assert_eq!(starts_with(&h), None, "{other}");
        activate(&mut h, "Cancel");
    }
    activate(&mut h, "New team");
    assert!(starts_with(&h).is_some(), "also after another form was cancelled");
    activate(&mut h, "Cancel");
    // In no team there is none to pick.
    apply(&mut h, Update::Teams { offered: true, teams: Vec::new() });
    activate(&mut h, "New team");
    assert_eq!(starts_with(&h), None);
}
