//! T539: sharing a channel with another team in its Members pane, on a wide window and a phone, from the keyboard, and who is
//! offered it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::teams::{ChannelKind, SharedChannel, Team};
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

/// Ana, who owns the team Crew with its channels General and Site, has this role in Office, and is a member of Shop.
fn chat(size: [f32; 2], office: MemberRole) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MembersOffered(true));
    apply(&mut h, Update::CreateRoomsOffered(true));
    shared(&mut h, &[]);
    let team = |team: &str, name: &str, role, channels: &[(&str, ChannelKind)]| {
        let channels = channels.iter().map(|(room, kind)| ((*room).to_owned(), *kind)).collect();
        Team { team: team.into(), name: name.into(), role, channels }
    };
    let crew = team("crew", "Crew", MemberRole::Owner, &[(GENERAL, ChannelKind::General), (SITE, ChannelKind::Whole)]);
    let office = team("office", "Office", office, &[("office-general", ChannelKind::General)]);
    let shop = team("shop", "Shop", MemberRole::Member, &[("shop-general", ChannelKind::General)]);
    apply(&mut h, Update::Teams { offered: true, teams: vec![crew, office, shop] });
    let named = [(GENERAL, "General"), (SITE, "Site"), ("office-general", "General"), ("shop-general", "General")];
    let details: BTreeMap<_, _> = named.iter().map(|(room, name)| ((*room).to_owned(), ((*name).to_owned(), String::new()))).collect();
    apply(&mut h, Update::RoomDetails { offered: true, details });
    archived(&mut h, &[]);
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![GENERAL.into(), SITE.into(), "office-general".into(), "shop-general".into()] });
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

/// Open the room whose row begins with `row`, and its Members pane, where Ana has the role `mine`.
#[track_caller]
fn members(h: &mut Harness<'_, Window>, row: &str, room: &str, mine: MemberRole) {
    activate(h, row);
    key(h, Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    let changes = if room == GENERAL { Changes::Any } else { Changes::Fixed };
    let members = Members { mine, changes, more: false, people: vec![(ANA.to_owned(), mine)] };
    apply(h, Update::Members { room: room.into(), members });
}

fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let actions = h.state_mut().take_actions().into_iter();
    actions.filter_map(|action| if let Action::Room(command @ Command::ShareChannel { .. }) = action { Some(command) } else { None }).collect()
}

fn with_office(on: bool) -> Command {
    Command::ShareChannel { room: SITE.into(), team: "office".into(), on }
}

/// Site is a channel of Crew and of these.
fn shared(h: &mut Harness<'_, Window>, with: &[(&str, &str)]) {
    let teams = [&[("crew", "Crew")], with].concat().iter().map(|(team, name)| ((*team).to_owned(), (*name).to_owned())).collect();
    let channels = if with.is_empty() { Vec::new() } else { vec![SharedChannel { room: SITE.into(), teams }] };
    apply(h, Update::SharedChannels { offered: true, channels });
}

fn announced(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label_contains(text).any(|node| node.accesskit_node().live() == Live::Polite)
}

fn button(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some()
}

#[test]
fn a_channel_is_shared_after_a_question_and_stopped_from_the_keyboard() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, MemberRole::Admin);
        members(&mut h, "Site", SITE, MemberRole::Owner);
        assert!(!button(&h, "Share with Crew") && !button(&h, "Share with Shop"), "only with another team she leads");
        activate(&mut h, "Share with Office");
        assert!(announced(&h, "Everyone in Office can then read all of it") && asked(&mut h).is_empty());
        // Esc and Cancel both go back to the button.
        for back in [Key::Escape, Key::Enter] {
            assert_eq!(focus(&h), "Cancel");
            key(&mut h, Modifiers::NONE, if size == PHONE && back == Key::Escape { Key::BrowserBack } else { back });
            assert_eq!((focus(&h).as_str(), asked(&mut h)), ("Share with Office", vec![]), "{back:?} {size:?}");
            key(&mut h, Modifiers::NONE, Key::Enter);
        }
        key(&mut h, Modifiers::NONE, Key::Tab);
        assert_eq!(focus(&h), "Share");
        key(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(asked(&mut h), [with_office(true)]);
        assert!(announced(&h, "Sharing with Office..."));
        shared(&mut h, &[("office", "Office")]);
        apply(&mut h, Update::ChannelShared { room: SITE.into(), team: "office".into(), on: true });
        assert!(announced(&h, "Everyone in Office is in this channel now."));
        assert!(h.query_by_label_contains("everyone in Crew and Office is in it").is_some());
        assert_eq!(focus(&h), "Stop sharing with Office");

        key(&mut h, Modifiers::NONE, Key::Enter);
        assert!(announced(&h, "can no longer open it"));
        key(&mut h, Modifiers::NONE, Key::Tab);
        key(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(asked(&mut h), [with_office(false)]);
        // A refusal leaves everything as it is.
        apply(&mut h, Update::ChannelNotShared { room: SITE.into(), team: "office".into(), on: false, reason: "Try again.".into() });
        assert!(announced(&h, "Try again.") && focus(&h) == "Stop sharing with Office");
    }
}

#[test]
fn who_sees_which_button_and_that_a_channel_is_shared() {
    let mut h = chat(WIDE, MemberRole::Member);
    members(&mut h, "Site", SITE, MemberRole::Owner);
    assert!(h.query_by_label_contains("Share with").is_none(), "she leads no other team");
    shared(&mut h, &[("office", "Office"), ("depot", "Depot")]);
    assert!(button(&h, "Site (shared), in Crew") && h.query_by_label_contains("everyone in Crew, Office and Depot").is_some());
    assert!(button(&h, "Stop sharing with Office") && button(&h, "Stop sharing with Depot"), "whoever leads the channel stops any");

    // In somebody else's channel she stops it for the team she leads, and shares it with no other.
    let mut h = chat(WIDE, MemberRole::Admin);
    shared(&mut h, &[("office", "Office"), ("shop", "Shop")]);
    members(&mut h, "Site", SITE, MemberRole::Member);
    assert!(button(&h, "Stop sharing with Office") && !button(&h, "Stop sharing with Shop"));
    shared(&mut h, &[("shop", "Shop")]);
    assert!(!button(&h, "Share with Office") && !button(&h, "Stop sharing with Shop"));

    // Nothing of it in General, for an archived channel, or where the server does not have it.
    let mut h = chat(WIDE, MemberRole::Admin);
    members(&mut h, "Site", SITE, MemberRole::Owner);
    assert!(button(&h, "Share with Office"));
    archived(&mut h, &[SITE]);
    assert!(!button(&h, "Share with Office"));
    archived(&mut h, &[]);
    apply(&mut h, Update::SharedChannels { offered: false, channels: vec![] });
    assert!(!button(&h, "Share with Office"));
    let mut h = chat(WIDE, MemberRole::Admin);
    members(&mut h, "General", GENERAL, MemberRole::Owner);
    assert!(button(&h, "Archive team") && !button(&h, "Share with Office"));
}

#[test]
fn what_somebody_else_does_meanwhile_ends_the_question() {
    let mut h = chat(WIDE, MemberRole::Admin);
    members(&mut h, "Site", SITE, MemberRole::Owner);
    activate(&mut h, "Share with Office");
    shared(&mut h, &[("office", "Office")]);
    assert!(h.query_by_label_contains("can then read all of it").is_none());
    assert_eq!((focus(&h).as_str(), asked(&mut h)), ("Stop sharing with Office", vec![]));
    // An answer that comes when another pane is open is told all the same.
    key(&mut h, Modifiers::NONE, Key::Enter);
    key(&mut h, Modifiers::NONE, Key::Tab);
    key(&mut h, Modifiers::NONE, Key::Enter);
    key(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    shared(&mut h, &[]);
    apply(&mut h, Update::ChannelShared { room: SITE.into(), team: "office".into(), on: false });
    assert!(announced(&h, "The channel is no longer shared with Office."));
}
