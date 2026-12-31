//! T534: teams in the window, on a wide window and a phone, from the keyboard: each team with its channels in the room
//! list, making a team and a channel, and what a channel's Members pane offers.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::sections::{Edit, Section};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::teams::{ChannelKind, Team};
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role};
use egui::{Key, Modifiers, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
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

/// The room list from the top: the names of its headings and rows.
fn listed(h: &Harness<'_, Window>) -> Vec<String> {
    let top = h.get_by_label("Rooms only, no direct messages").rect();
    let left = h.get_by_label("All rooms and direct messages").rect().left();
    let nodes = h.query_all_by_role(Role::Button).chain(h.query_all_by_role(Role::Label));
    let mut rows: Vec<_> = nodes
        .filter(|node| node.rect().top() >= top.bottom() && (left..top.right()).contains(&node.rect().left()))
        .map(|node| (node.rect().top(), node.accesskit_node().label().or_else(|| node.accesskit_node().value()).unwrap_or_default()))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Under the list, on a phone.
    let bar = ["Activity", "Chats", "Account"];
    rows.into_iter().map(|(_, name)| name).filter(|name| !bar.iter().any(|area| name.starts_with(area))).collect()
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
                | Command::AddChannel { .. }
                | Command::DescribeRoom { .. }
                | Command::EditSections { .. }
        )
    };
    commands.filter(asks).collect()
}

fn announced(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label(text).any(|node| node.accesskit_node().live() == Live::Polite)
}

fn members(h: &mut Harness<'_, Window>, room: &str, mine: MemberRole, changes: Changes) {
    let people = vec![(ANA.to_owned(), mine), (BO.to_owned(), MemberRole::Owner)];
    apply(h, Update::Members { room: room.into(), members: Members { mine, changes, more: false, people } });
}

#[test]
fn each_team_lists_its_channels_general_first_and_folds() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, MemberRole::Owner);
        let all = ["Crew", "General, in Crew", "Building site, in Crew", ADD, "Office", "General, in Office", "Other rooms", "Plans"];
        assert_eq!(listed(&h), all, "only a team's owners and admins add channels");
        apply(&mut h, Update::ReadState { room: SITE.into(), unread: 2 });
        activate(&mut h, "Crew");
        assert_eq!(focus(&h), "Crew, 1 unread");
        assert_eq!(listed(&h), ["Crew, 1 unread", "Office", "General, in Office", "Other rooms", "Plans"]);
        // Two teams folded apart, and opened again.
        activate(&mut h, "Crew");
        assert_eq!(listed(&h).len(), all.len());
    }
}

#[test]
fn a_channel_is_called_by_its_team_where_no_team_is_above_it() {
    let mut h = chat(WIDE, MemberRole::Member);
    // The key that goes to what is unread finds it in a folded team, and lists it.
    apply(&mut h, Update::ReadState { room: SITE.into(), unread: 1 });
    activate(&mut h, "Crew");
    key(&mut h, Modifiers::ALT | Modifiers::SHIFT, Key::ArrowDown);
    assert!(announced(&h, "Opened Crew / Building site."));
    assert!(listed(&h).iter().any(|row| row.starts_with("Building site") && row.ends_with(", in Crew")));
    let sections = vec![Section { name: "Mine".into(), rooms: vec![SITE.into()] }];
    apply(&mut h, Update::Sections { offered: true, sections });
    assert!(listed(&h).iter().any(|row| row.starts_with("Crew / Building site")), "in a section of her own");
    // Dragged out of it, the channel goes back to its team, and to no other.
    let at = |h: &Harness<'_, Window>, name: &str| {
        h.query_all_by_role(Role::Button)
            .find(|node| node.accesskit_node().label().is_some_and(|label| label.starts_with(name)))
            .unwrap()
            .rect()
            .center()
    };
    let drag = |h: &mut Harness<'_, Window>, to: &str| {
        let (from, to): (Pos2, Pos2) = (at(h, "Crew / Building site"), at(h, to));
        h.hover_at(from);
        h.run();
        h.drag_at(from);
        h.step();
        h.hover_at(from + egui::vec2(0.0, 12.0));
        h.step();
        h.hover_at(to);
        h.step();
        h.step();
        h.drop_at(to);
        settle(h);
        asked(h)
    };
    asked(&mut h);
    assert_eq!(drag(&mut h, "General, in Office"), []);
    let out = Command::EditSections { edit: Edit::Put { room: SITE.into(), section: None } };
    assert_eq!(drag(&mut h, "General, in Crew"), [out]);
}

#[test]
fn a_team_is_made_with_people_and_opens() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, MemberRole::Member);
        activate(&mut h, "New team");
        assert_eq!(focus(&h), "Team name");
        type_text(&mut h, "Night shift");
        let found = FoundPeople { people: vec![BO.into()], more: false };
        apply(&mut h, Update::People { query: String::new(), found: Some(found) });
        activate(&mut h, BO);
        assert!(h.query_by_label("You and 1 other person will be in the team:").is_some());
        activate(&mut h, "Create team");
        assert_eq!(asked(&mut h), [Command::CreateTeam { name: "Night shift".into(), people: vec![BO.into()] }]);
        // The worker names the team before it says that it is made.
        let mut now = teams(MemberRole::Member, "Crew", &[SITE]);
        if let Update::Teams { teams, .. } = &mut now {
            let channels = vec![("night-general".to_owned(), ChannelKind::General)];
            teams.push(Team { team: "night".into(), name: "Night shift".into(), role: MemberRole::Owner, channels });
        }
        apply(&mut h, now);
        apply(&mut h, details(&[&NAMES[..], &[("night-general", "General")]].concat()));
        apply(&mut h, Update::RoomMade { room: "night-general".into() });
        assert!(announced(&h, "Made the team Night shift."));
        assert_eq!(h.state().selected_room(), Some("night-general"));
        assert!(h.query_by_label("Create team").is_none());
    }
}

#[test]
fn a_channel_is_added_from_its_team_and_a_refusal_keeps_what_was_typed() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, MemberRole::Admin);
        activate(&mut h, ADD);
        assert_eq!(focus(&h), "Channel name");
        assert!(h.query_by_label("New channel in Crew").is_some());
        // Nobody is picked: the channel is for the whole team.
        assert!(h.query_by_label("Find people by email address").is_none());
        type_text(&mut h, "Night shift");
        activate(&mut h, "Create channel");
        assert_eq!(asked(&mut h), [Command::AddChannel { team: "crew".into(), name: "Night shift".into(), private: false }]);
        apply(&mut h, Update::RoomNotMade { reason: "This team has a channel with that name.".into() });
        assert!(announced(&h, "This team has a channel with that name."));
        assert_eq!(focus(&h), "Create channel");
        assert_eq!(h.get_by_role_and_label(Role::TextInput, "Channel name").accesskit_node().value().as_deref(), Some("Night shift"));
        activate(&mut h, "Cancel");
        assert_eq!(focus(&h), ADD);
        // What was typed for a channel is not what a team is called.
        activate(&mut h, ADD);
        type_text(&mut h, "Tools");
        apply(&mut h, teams(MemberRole::Admin, "Crew", &[SITE]));
        if size == WIDE {
            activate(&mut h, "New team");
            assert_eq!(h.get_by_role_and_label(Role::TextInput, "Team name").accesskit_node().value().unwrap_or_default(), "");
        }
    }
}

#[test]
fn the_button_for_a_channel_gets_no_focus_back_when_it_is_not_listed() {
    let mut h = chat(WIDE, MemberRole::Admin);
    activate(&mut h, ADD);
    apply(&mut h, teams(MemberRole::Member, "Crew", &[SITE]));
    activate(&mut h, "Cancel");
    assert_eq!(focus(&h), "All rooms and direct messages", "focus is on something that is there");
}

#[test]
fn a_channel_leads_to_its_teams_people_and_general_names_the_team() {
    let mut h = chat(WIDE, MemberRole::Owner);
    activate(&mut h, "Building site");
    key(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    members(&mut h, SITE, MemberRole::Owner, Changes::Fixed);
    assert!(h.query_by_label("Members of Crew / Building site").is_some());
    for gone in ["Leave room", "Change bo@example.org", "Find people by email address"] {
        assert!(h.query_by_label(gone).is_none(), "{gone}");
    }
    assert!(h.query_by_role_and_label(Role::TextInput, "Channel name").is_some(), "a channel can be renamed");
    activate(&mut h, "Show the members of Crew");
    members(&mut h, GENERAL, MemberRole::Owner, Changes::Any);
    assert_eq!(h.state().selected_room(), Some(GENERAL));
    assert_eq!(focus(&h), "Close members");
    assert!(h.query_by_label("Members of Crew").is_some());
    assert!(h.query_by_label("Leave team").is_some() && h.query_by_label("Find people by email address").is_some());

    // The name there is the team's.
    asked(&mut h);
    let field = h.get_by_role_and_label(Role::TextInput, "Team name");
    assert_eq!(field.accesskit_node().value().as_deref(), Some("Crew"));
    field.focus();
    settle(&mut h);
    type_text(&mut h, " two");
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(asked(&mut h), [Command::DescribeRoom { room: GENERAL.into(), what: Detail::Name, text: "Crew two".into() }]);
    apply(&mut h, teams(MemberRole::Owner, "Crew two", &[SITE]));
    apply(&mut h, Update::RoomDescribed { room: GENERAL.into(), what: Detail::Name });
    assert!(announced(&h, "The team is now called Crew two."));
    assert!(listed(&h).contains(&"General, in Crew two".to_owned()), "the channel keeps its own name");
}

#[test]
fn a_channel_is_archived_but_not_general() {
    let mut h = chat(WIDE, MemberRole::Owner);
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: Default::default() });
    for (row, room, archives) in [("Building site", SITE, true), ("General, in Crew", GENERAL, false)] {
        activate(&mut h, row);
        key(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
        members(&mut h, room, MemberRole::Owner, if archives { Changes::Fixed } else { Changes::Any });
        assert_eq!(h.query_by_label("Archive channel").is_some(), archives, "{row}");
    }
    apply(&mut h, Update::ArchivedRooms { offered: true, rooms: [SITE.to_owned()].into() });
    let rows = listed(&h);
    let archive = rows.iter().position(|row| row == "Archive").unwrap();
    assert!(rows[archive + 1].starts_with("Crew / Building site"), "with its team's name, under Archive");
}

#[test]
fn the_go_to_box_makes_both_and_offers_neither_without_teams() {
    let command = |h: &mut Harness<'_, Window>, typed: &str| {
        key(h, Modifiers::COMMAND, Key::K);
        h.get_by_label("Room, person or command").type_text(typed);
        settle(h);
        key(h, Modifiers::NONE, Key::Enter);
    };
    let mut h = chat(WIDE, MemberRole::Admin);
    command(&mut h, "new team");
    assert_eq!(focus(&h), "Team name");
    activate(&mut h, "Building site");
    command(&mut h, "Add a channel");
    assert!(h.query_by_label("New channel in Crew").is_some());
    apply(&mut h, Update::Teams { offered: false, teams: Vec::new() });
    assert!(h.query_by_label("Channel name").is_none() && h.query_by_label("New team").is_none());
    assert_eq!(listed(&h).len(), 4, "rooms and no headings");
}
