//! T536: private channels in the window, on a wide window and a phone, from the keyboard: choosing who is in a new
//! channel, how the room list marks a private one, and its Members pane.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::teams::{ChannelKind, Team};
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role, Toggled};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 800.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const GENERAL: &str = "crew-general";
const PAY: &str = "crew-pay";
const ADD: &str = "Add channel to Crew";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// The team Crew, where Ana is an admin, with the private channel Pay.
fn teams(more: &[(&str, ChannelKind)]) -> Update {
    let first = [(GENERAL, ChannelKind::General), (PAY, ChannelKind::Private)];
    let channels = first.iter().chain(more).map(|(room, kind)| ((*room).to_owned(), *kind)).collect();
    Update::Teams { offered: true, teams: vec![Team { team: "crew".into(), name: "Crew".into(), role: MemberRole::Admin, channels }] }
}

fn details(more: &[(&str, &str)]) -> Update {
    let named = [(GENERAL, "General"), (PAY, "Pay")];
    let details: BTreeMap<_, _> = named.iter().chain(more).map(|(room, name)| ((*room).to_owned(), ((*name).to_owned(), String::new()))).collect();
    Update::RoomDetails { offered: true, details }
}

fn chat(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MembersOffered(true));
    apply(&mut h, Update::CreateRoomsOffered(true));
    apply(&mut h, teams(&[]));
    apply(&mut h, details(&[]));
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![GENERAL.into(), PAY.into()] });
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

fn made(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let actions = h.state_mut().take_actions().into_iter();
    actions.filter_map(|action| if let Action::Room(command @ Command::AddChannel { .. }) = action { Some(command) } else { None }).collect()
}

fn announced(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_all_by_label(text).any(|node| node.accesskit_node().live() == Live::Polite)
}

#[test]
fn a_new_channel_is_for_everyone_or_only_for_people_who_are_added() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size);
        activate(&mut h, ADD);
        type_text(&mut h, "Night shift");
        let chosen = |h: &Harness<'_, Window>, label: &str| {
            h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(Toggled::True)
        };
        assert!(chosen(&h, "Everyone in Crew") && !chosen(&h, "Only people you add"));
        // The arrows and Space are the radio buttons' own; `activate` presses Enter on one.
        activate(&mut h, "Only people you add");
        assert!(chosen(&h, "Only people you add") && !chosen(&h, "Everyone in Crew"));
        activate(&mut h, "Create channel");
        assert_eq!(made(&mut h), [Command::AddChannel { team: "crew".into(), name: "Night shift".into(), private: true }]);
        // A refusal keeps what was chosen.
        apply(&mut h, Update::RoomNotMade { reason: "This team has a channel with that name.".into() });
        assert!(chosen(&h, "Only people you add"));
        activate(&mut h, "Create channel");
        apply(&mut h, teams(&[("crew-night", ChannelKind::Private)]));
        apply(&mut h, details(&[("crew-night", "Night shift")]));
        apply(&mut h, Update::RoomMade { room: "crew-night".into() });
        assert!(announced(&h, "Made the private channel Crew / Night shift. Only you are in it."));
        if size == WIDE {
            // The next one is for everyone again, unless she says otherwise.
            activate(&mut h, ADD);
            assert!(chosen(&h, "Everyone in Crew"));
        }
    }
}

#[test]
fn a_private_channel_is_marked_and_its_people_are_changed_there() {
    let mut h = chat(WIDE);
    let row = "Pay (private), in Crew";
    assert!(h.query_by_role_and_label(Role::Button, row).is_some());
    assert!(h.query_by_role_and_label(Role::Button, "General, in Crew").is_some());
    activate(&mut h, row);
    key(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    let people = vec![(ANA.to_owned(), MemberRole::Owner), (BO.to_owned(), MemberRole::Owner)];
    let members = Members { mine: MemberRole::Owner, changes: Changes::Any, more: false, people };
    apply(&mut h, Update::Members { room: PAY.into(), members });
    assert!(h.query_by_label_contains("This channel is private").is_some());
    assert!(h.query_by_label("Show the members of Crew").is_none());
    for offered in ["Leave channel", "Find people by email address", "Change bo@example.org"] {
        assert!(h.query_by_label(offered).is_some(), "{offered}");
    }
}
