//! T538: archiving a whole team and restoring it in General's Members pane, on a wide window and a phone, from the
//! keyboard, and what its channels offer meanwhile.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::teams::{ChannelKind, Team};
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role};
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

fn archived(h: &mut Harness<'_, Window>, rooms: &[&str]) {
    apply(h, Update::ArchivedRooms { offered: true, rooms: rooms.iter().map(|room| (*room).to_owned()).collect() });
}

/// Ana, who owns the team Crew with its channels General and Site, and is in the room Plans.
fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MembersOffered(true));
    apply(&mut h, Update::CreateRoomsOffered(true));
    let channels = vec![(GENERAL.to_owned(), ChannelKind::General), (SITE.to_owned(), ChannelKind::Whole)];
    let crew = Team { team: "crew".into(), name: "Crew".into(), role: MemberRole::Owner, channels };
    apply(&mut h, Update::Teams { offered: true, teams: vec![crew] });
    let named = [(GENERAL, "General"), (SITE, "Site"), ("plans", "Plans")];
    let details: BTreeMap<_, _> = named.iter().map(|(room, name)| ((*room).to_owned(), ((*name).to_owned(), String::new()))).collect();
    apply(&mut h, Update::RoomDetails { offered: true, details });
    archived(&mut h, &[]);
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![GENERAL.into(), SITE.into(), "plans".into()] });
    h.state_mut().take_actions();
    h
}

fn key(h: &mut Harness<'_, Window>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

/// The name of the button with keyboard focus; empty for none.
fn focus(h: &Harness<'_, Window>) -> String {
    let button = h.query_all_by_role(Role::Button).find(|node| node.is_focused());
    button.and_then(|node| node.accesskit_node().label()).unwrap_or_default()
}

/// Tab to the button whose name begins with `label`, and press Enter.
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

/// Open the room whose row begins with `row`, and its Members pane.
#[track_caller]
fn members(h: &mut Harness<'_, Window>, row: &str, room: &str) {
    activate(h, row);
    key(h, Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    let changes = if room == GENERAL { Changes::Any } else { Changes::Fixed };
    let members = Members { mine: MemberRole::Owner, changes, more: false, people: vec![(ANA.to_owned(), MemberRole::Owner)] };
    apply(h, Update::Members { room: room.into(), members });
}

fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let actions = h.state_mut().take_actions().into_iter();
    actions.filter_map(|action| if let Action::Room(command @ Command::DescribeRoom { .. }) = action { Some(command) } else { None }).collect()
}

fn general(text: &str) -> Command {
    Command::DescribeRoom { room: GENERAL.into(), what: Detail::Archived, text: text.into() }
}

fn announced(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).any(|node| node.accesskit_node().live() == Live::Polite)
}

fn button(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some()
}

#[test]
fn a_team_is_archived_after_a_question_and_restored_in_general() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size);
        members(&mut h, "General", GENERAL);
        assert!(!button(&h, "Archive room"), "it is the team that is archived there");
        activate(&mut h, "Archive team");
        assert!(announced(&h, "Archive the team Crew?") && asked(&mut h).is_empty());
        assert_eq!(focus(&h), "Cancel");
        key(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!((focus(&h).as_str(), asked(&mut h)), ("Archive team", vec![]));
        key(&mut h, Modifiers::NONE, Key::Enter);
        key(&mut h, Modifiers::NONE, Key::Tab);
        key(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(asked(&mut h), [general(ARCHIVED)]);
        assert!(announced(&h, "Archiving the team..."));
        archived(&mut h, &[GENERAL, SITE]);
        apply(&mut h, Update::RoomDescribed { room: GENERAL.into(), what: Detail::Archived });
        assert!(announced(&h, "The team is archived."));
        assert_eq!(focus(&h), "Restore team");
        key(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(asked(&mut h), [general("")]);
        archived(&mut h, &[]);
        apply(&mut h, Update::RoomDescribed { room: GENERAL.into(), what: Detail::Archived });
        assert!(announced(&h, "The team is restored."));
        assert_eq!(focus(&h), "Archive team");
    }
}

#[test]
fn a_channel_of_an_archived_team_says_so_and_takes_nothing() {
    let mut h = chat(WIDE);
    members(&mut h, "Site", SITE);
    let with_team = |h: &Harness<'_, Window>| h.query_by_label_contains("archived with its team").is_some();
    assert!(button(&h, ADD) && button(&h, "Archive channel") && !with_team(&h));
    // One channel alone is restored where it is.
    archived(&mut h, &[SITE]);
    assert!(button(&h, ADD) && button(&h, "Restore channel") && !with_team(&h));
    // The whole team, by somebody else: the channel that is open says so.
    archived(&mut h, &[]);
    archived(&mut h, &[GENERAL, SITE]);
    assert!(announced(&h, "This room was archived. Nobody can write in it."));
    assert!(with_team(&h) && !button(&h, "Restore channel") && !button(&h, "Archive channel"));
    // Its channels are under Archive with its name, and it takes no other.
    assert!(button(&h, "Crew / Site") && button(&h, "Crew / General"));
    assert!(!button(&h, ADD) && !button(&h, "Crew"));
    key(&mut h, Modifiers::COMMAND, Key::K);
    h.get_by_label("Room, person or command").type_text("Add a channel");
    settle(&mut h);
    assert!(h.query_by_label_contains("Add a channel to this team").is_none());
}
