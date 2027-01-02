//! T555 in the window: a room's admin lets a service only suggest messages there, or post again, in the Members pane, on a
//! wide window and a phone, from the keyboard; and where that is not offered.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberChange, MemberRole, Members};
use crewcraft_proto::teams::{ChannelKind, Team};
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1200.0, 900.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const HELPER: &str = "service:helper";
const ROOM: &str = "news";
const CHANGE: &str = "Change service:helper";
const ALLOW: &str = "Let it post: service:helper";
const STOP: &str = "Let it only suggest messages: service:helper";
const ONLY: &str = "service:helper, member, only suggests messages";

type Harnessed = Harness<'static, Window>;

fn settle(h: &mut Harnessed) {
    h.run();
    h.run();
}

fn apply(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// As the app says it: who is let post, and then the members.
fn listed(h: &mut Harnessed, mine: MemberRole, changes: Changes, posters: Option<&[&str]>) {
    if let Some(people) = posters {
        h.state_mut().apply(Update::Posters { room: ROOM.into(), people: people.iter().map(|person| (*person).to_owned()).collect() });
    }
    let people = vec![(ANA.to_owned(), mine), (BO.to_owned(), MemberRole::Member), (HELPER.to_owned(), MemberRole::Member)];
    apply(h, Update::Members { room: ROOM.into(), members: Members { mine, changes, more: false, people } });
}

/// The Members pane of News, where everyone writes, with Bo and the service helper in it. With `Fixed` it is a channel of the team Crew.
fn pane(size: [f32; 2], mine: MemberRole, changes: Changes, posters: Option<&[&str]>) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::MembersOffered(true));
    apply(&mut h, Update::RoomDetails { offered: true, details: BTreeMap::from([(ROOM.to_owned(), ("News".to_owned(), String::new()))]) });
    let mut rooms = vec![ROOM.to_owned()];
    if changes == Changes::Fixed {
        let channels = vec![("crew-general".to_owned(), ChannelKind::General), (ROOM.to_owned(), ChannelKind::Whole)];
        apply(&mut h, Update::Teams { offered: true, teams: vec![Team { team: "crew".into(), name: "Crew".into(), role: mine, channels }] });
        rooms.push("crew-general".into());
    }
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms });
    assert!(h.state_mut().open_notified(ROOM));
    settle(&mut h);
    if size == PHONE {
        h.get_by_label("Options").click();
        settle(&mut h);
    }
    h.get_by_label("Members").click();
    settle(&mut h);
    listed(&mut h, mine, changes, posters);
    h.state_mut().take_actions();
    h
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    settle(h);
}

/// The name of the button with keyboard focus; empty for none.
fn focus(h: &Harnessed) -> String {
    let button = h.query_all_by_role(Role::Button).find(|node| node.is_focused());
    button.and_then(|node| node.accesskit_node().label()).unwrap_or_default()
}

/// Tab to the button called `label` and press Enter.
#[track_caller]
fn activate(h: &mut Harnessed, label: &str) {
    for _ in 0..60 {
        if focus(h) == label {
            return key(h, Key::Enter);
        }
        key(h, Key::Tab);
    }
    panic!("Tab did not reach {label:?}");
}

fn sent(h: &mut Harnessed) -> Vec<MemberChange> {
    let change = |action| match action {
        Action::Room(Command::ChangeMember { room, person, change, .. }) if room == ROOM && person == HELPER => Some(change),
        _ => None,
    };
    h.state_mut().take_actions().into_iter().filter_map(change).collect()
}

fn button(h: &Harnessed, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some()
}

fn shown(h: &Harnessed, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

#[track_caller]
fn live(h: &Harnessed, text: &str) {
    assert_eq!(h.get_by_label(text).accesskit_node().live(), Live::Polite, "{text:?} is said");
}

#[test]
fn an_admin_lets_a_service_only_suggest_and_post_again() {
    for (size, changes) in [(DESKTOP, Changes::Any), (PHONE, Changes::Any), (DESKTOP, Changes::Fixed)] {
        let mut h = pane(size, MemberRole::Admin, changes, Some(&[HELPER]));
        assert!(!shown(&h, ONLY));
        activate(&mut h, CHANGE);
        assert_eq!(focus(&h), STOP, "it is the first choice");
        key(&mut h, Key::Enter);
        assert_eq!(sent(&mut h), [MemberChange::StopPosts]);
        h.state_mut().apply(Update::MemberChanged { room: ROOM.into(), person: HELPER.into(), change: MemberChange::StopPosts });
        listed(&mut h, MemberRole::Admin, changes, Some(&[]));
        live(&h, "service:helper only suggests messages here now.");
        assert!(shown(&h, ONLY));
        assert_eq!(focus(&h), CHANGE);
        key(&mut h, Key::Enter);
        assert_eq!(focus(&h), ALLOW);
        key(&mut h, Key::Enter);
        assert_eq!(sent(&mut h), [MemberChange::AllowPosts]);
    }
}

#[test]
fn it_is_offered_of_a_service_only_and_not_everywhere() {
    let offered = |mine: MemberRole, changes: Changes, posters: Option<&[&str]>| {
        let mut h = pane(DESKTOP, mine, Changes::Any, posters);
        listed(&mut h, mine, changes, posters);
        if button(&h, CHANGE) {
            activate(&mut h, CHANGE);
        }
        let offered = button(&h, STOP) || button(&h, ALLOW);
        assert!(!button(&h, "Make owner: service:helper") && !button(&h, "Make admin: service:helper"));
        // Everyone may write here, so nobody needs to be let.
        if button(&h, "Change bo@example.org") {
            activate(&mut h, "Change bo@example.org");
            assert!(!button(&h, "Allow to post: bo@example.org") && !button(&h, "Stop allowing to post: bo@example.org"));
        }
        offered
    };
    assert!(offered(MemberRole::Owner, Changes::Any, Some(&[])));
    assert!(!offered(MemberRole::Member, Changes::Any, Some(&[])));
    assert!(!offered(MemberRole::Owner, Changes::Any, None), "a server that does not say it");
    // News is in no team here: a direct message with the service.
    assert!(!offered(MemberRole::Owner, Changes::Fixed, Some(&[HELPER])));
}
