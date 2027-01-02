//! T540 in the window: an admin lets a member post in a room where only admins may, in the Members pane, on a wide window
//! and a phone, from the keyboard; who else sees it, and what happens to open choices and to focus when it changes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberChange, MemberRole, Members};
use crewcraft_proto::posting::{Posting, Rule};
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
const ROOM: &str = "news";
const CHANGE: &str = "Change bo@example.org";
const ALLOW: &str = "Allow to post: bo@example.org";
const STOP: &str = "Stop allowing to post: bo@example.org";
const LET: &str = "bo@example.org, member, allowed to post";
const HINT: &str = "To let a member post too, press Change next to their name.";

type Harnessed = Harness<'static, Window>;

fn settle(h: &mut Harnessed) {
    h.run();
    h.run();
}

fn apply(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn rule(h: &mut Harnessed, posting: Posting) {
    let rules = BTreeMap::from([(ROOM.to_owned(), Rule { posting, free: true })]);
    apply(h, Update::Posting { offered: true, rules: if posting == Posting::Everyone { BTreeMap::new() } else { rules } });
}

/// As the app says it: who is let post, and then the members.
fn listed(h: &mut Harnessed, mine: MemberRole, changes: Changes, posters: Option<&[&str]>) {
    if let Some(people) = posters {
        h.state_mut().apply(Update::Posters { room: ROOM.into(), people: people.iter().map(|person| (*person).to_owned()).collect() });
    }
    let people = vec![(ANA.to_owned(), mine), (BO.to_owned(), MemberRole::Member)];
    apply(h, Update::Members { room: ROOM.into(), members: Members { mine, changes, more: false, people } });
}

/// The Members pane of News, where only admins write and Bo is a member. With `Fixed` it is a channel of the team Crew.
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
    rule(&mut h, Posting::Admins);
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
        Action::Room(Command::ChangeMember { room, person, change, .. }) if room == ROOM && person == BO => Some(change),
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
fn an_admin_lets_a_member_post_and_takes_it_back_from_the_keyboard() {
    // A channel with the people of its team lets nobody change who is in it, but it does let this be said.
    for (size, changes) in [(DESKTOP, Changes::Any), (PHONE, Changes::Any), (DESKTOP, Changes::Fixed)] {
        let mut h = pane(size, MemberRole::Admin, changes, Some(&[]));
        assert!(shown(&h, HINT) && !shown(&h, LET));
        assert!(!button(&h, "Change ana@example.org"), "an admin posts anyway");
        activate(&mut h, CHANGE);
        assert_eq!(focus(&h), ALLOW, "it is the first choice");
        assert_eq!(button(&h, "Remove from room: bo@example.org"), changes == Changes::Any);
        key(&mut h, Key::Enter);
        assert_eq!(sent(&mut h), [MemberChange::AllowPosts]);
        live(&h, "Allowing bo@example.org to post...");
        h.state_mut().apply(Update::MemberChanged { room: ROOM.into(), person: BO.into(), change: MemberChange::AllowPosts });
        listed(&mut h, MemberRole::Admin, changes, Some(&[BO]));
        live(&h, "bo@example.org is allowed to post now.");
        assert!(shown(&h, LET) && !button(&h, STOP));
        assert_eq!(focus(&h), CHANGE);
        key(&mut h, Key::Enter);
        assert_eq!(focus(&h), STOP);
        key(&mut h, Key::Enter);
        assert_eq!(sent(&mut h), [MemberChange::StopPosts]);
        live(&h, "Stopping bo@example.org from posting...");
        h.state_mut().apply(Update::MemberChanged { room: ROOM.into(), person: BO.into(), change: MemberChange::StopPosts });
        listed(&mut h, MemberRole::Admin, changes, Some(&[]));
        live(&h, "bo@example.org is no longer allowed to post.");
        assert!(!shown(&h, LET));
    }
}

#[test]
fn it_is_offered_only_where_it_means_something() {
    // A server from before does not say who is let post.
    let mut h = pane(DESKTOP, MemberRole::Admin, Changes::Any, None);
    assert!(!shown(&h, HINT));
    activate(&mut h, CHANGE);
    assert!(!button(&h, ALLOW) && !button(&h, STOP));
    // A member sees who may, and changes nothing.
    let h = pane(DESKTOP, MemberRole::Member, Changes::Any, Some(&[BO]));
    assert!(shown(&h, LET) && !button(&h, CHANGE) && !shown(&h, HINT));
    // Where everyone can write nobody needs it.
    let mut h = pane(DESKTOP, MemberRole::Admin, Changes::Any, Some(&[]));
    rule(&mut h, Posting::Everyone);
    assert!(!shown(&h, HINT));
    activate(&mut h, CHANGE);
    assert!(!button(&h, ALLOW));
}

#[test]
fn what_somebody_else_changes_meanwhile_closes_the_choices_and_keeps_a_place_for_focus() {
    // Another admin let Bo post: the button under the person's finger would now do the opposite.
    let mut h = pane(DESKTOP, MemberRole::Admin, Changes::Any, Some(&[]));
    activate(&mut h, CHANGE);
    assert_eq!(focus(&h), ALLOW);
    listed(&mut h, MemberRole::Admin, Changes::Any, Some(&[BO]));
    assert!(!button(&h, ALLOW) && !button(&h, STOP));
    assert_eq!(focus(&h), CHANGE);
    // The rule itself goes: in a team's channel there is nothing left to change.
    let mut h = pane(DESKTOP, MemberRole::Admin, Changes::Fixed, Some(&[]));
    activate(&mut h, CHANGE);
    rule(&mut h, Posting::Everyone);
    assert!(!button(&h, CHANGE) && !button(&h, ALLOW));
    assert_eq!(focus(&h), "Close members");
}
