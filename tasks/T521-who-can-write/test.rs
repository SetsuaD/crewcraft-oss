//! T521 in the window: an admin says in the Members pane who can write in the room, on a wide window and a phone, from the
//! keyboard (rules 1, 2 and 4 of the Craft accessibility standard); and whoever may not write is told why, has no message
//! box, and is offered nothing that would post.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::room_view::{PinnedMessage, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::posting::{Posting, Rule};
use crewcraft_proto::room_details::Detail;
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role, Toggled};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const DESKTOP: [f32; 2] = [1200.0, 900.0];
const PHONE: [f32; 2] = [390.0, 844.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";
const EVERYONE: &str = "Everyone can write";
const REPLIES: &str = "Admins start posts, everyone can reply";
const ADMINS: &str = "Only admins can write";
const NO_POSTS: &str = "Only admins start posts here. You can reply to a message in its thread.";
const NOTHING: &str = "Only admins can write in this room.";

type Harnessed = Harness<'static, Window>;

fn settle(h: &mut Harnessed) {
    h.run();
    h.run();
}

fn apply(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

/// The server's list says this of `general`.
fn rule(h: &mut Harnessed, posting: Posting, free: bool) {
    let rules = BTreeMap::from([(ROOM.to_owned(), Rule { posting, free })]);
    apply(h, Update::Posting { offered: true, rules: if posting == Posting::Everyone { BTreeMap::new() } else { rules } });
}

/// Ana, signed in, with `general` (called News) open: Bo's news is message 1, and 2 is what Ana wrote. 3 is her reply to 1.
fn chat(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, author: &str, text: &str| Shown::Line(Line { cursor, author: author.into(), html: format!("<p>{text}</p>"), edited: false });
    let named = |room: &str, name: &str| (room.to_owned(), (name.to_owned(), String::new()));
    let pinned = PinnedMessage { target: 1, author: BO.into(), html: "<p>the news</p>".into(), edited: false };
    for update in [
        Update::MembersOffered(true),
        Update::QuotesOffered(true),
        Update::PollsOffered(true),
        Update::ForwardOffered(true),
        Update::RoomDetails { offered: true, details: BTreeMap::from([named(ROOM, "News"), named("plans", "Plans")]) },
        Update::SignedIn { email: ANA.into(), rooms: vec![ROOM.into(), "plans".into()] },
        Update::Snapshot { room: ROOM.into(), shown: vec![line(1, BO, "the news"), line(2, ANA, "my words"), line(3, ANA, "my reply")] },
        Update::Threads { room: ROOM.into(), parents: vec![(3, 1)] },
        Update::Pin { room: ROOM.into(), pinned: Some(pinned) },
    ] {
        h.state_mut().apply(update);
    }
    settle(&mut h);
    if size == PHONE {
        assert!(h.state_mut().open_notified(ROOM));
        settle(&mut h);
    }
    h.state_mut().take_actions();
    h
}

#[track_caller]
fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    settle(h);
}

/// Move to the control called `label` and press Enter.
#[track_caller]
fn enter(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    settle(h);
    h.key_press(Key::Enter);
    settle(h);
}

/// The Members pane, where Ana has this role.
fn pane(size: [f32; 2], mine: MemberRole, changes: Changes) -> Harnessed {
    let mut h = chat(size);
    rule(&mut h, Posting::Everyone, false);
    if size == PHONE {
        press(&mut h, "Options");
    }
    press(&mut h, "Members");
    let people = vec![(ANA.to_owned(), mine), (BO.to_owned(), MemberRole::Owner)];
    apply(&mut h, Update::Members { room: ROOM.into(), members: Members { mine, changes, more: false, people } });
    h.state_mut().take_actions();
    h
}

fn commands(h: &mut Harnessed) -> Vec<Command> {
    let command = |action| if let Action::Room(command) = action { Some(command) } else { None };
    h.state_mut().take_actions().into_iter().filter_map(command).collect()
}

fn asks(rule: Posting) -> Command {
    Command::DescribeRoom { room: ROOM.into(), what: Detail::Posting, text: rule.text().into() }
}

fn shown(h: &Harnessed, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

/// Whether the conversation itself says it, and not only the status line, which announced it.
fn noted(h: &Harnessed, words: &str) -> bool {
    h.query_all_by_label(words).any(|node| node.accesskit_node().live() != Live::Polite)
}

fn box_shown(h: &Harnessed) -> bool {
    h.query_by_role_and_label(Role::MultilineTextInput, "Message").is_some()
}

#[track_caller]
fn live(h: &Harnessed, text: &str) {
    assert_eq!(h.get_by_label(text).accesskit_node().live(), Live::Polite, "{text:?} is said");
}

fn chosen(h: &Harnessed) -> Vec<&'static str> {
    let on = |label: &&str| h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(Toggled::True);
    [EVERYONE, REPLIES, ADMINS].into_iter().filter(on).collect()
}

fn focused(h: &Harnessed, label: &str) -> bool {
    h.query_all_by_label(label).any(|node| node.is_focused())
}

#[test]
fn an_admin_says_who_can_write_and_hears_what_came_of_it() {
    for size in [DESKTOP, PHONE] {
        let mut h = pane(size, MemberRole::Admin, Changes::Any);
        assert_eq!(chosen(&h), [EVERYONE]);
        enter(&mut h, EVERYONE);
        assert_eq!(commands(&mut h), [], "it is so already");
        for (label, posting, said) in [
            (REPLIES, Posting::Replies, "Only admins can start posts in this room now. Everyone can reply."),
            (ADMINS, Posting::Admins, "Only admins can write in this room now."),
            (EVERYONE, Posting::Everyone, "Everyone can write in this room now."),
        ] {
            let before = chosen(&h);
            enter(&mut h, label);
            assert_eq!(commands(&mut h), [asks(posting)]);
            live(&h, "Changing who can write...");
            assert!(focused(&h, label) && chosen(&h) == before, "it is so once the server says so");
            h.key_press(Key::Enter);
            settle(&mut h);
            assert_eq!(commands(&mut h), [], "one change at a time");
            rule(&mut h, posting, true);
            apply(&mut h, Update::RoomDescribed { room: ROOM.into(), what: Detail::Posting });
            live(&h, said);
            assert!(focused(&h, label) && chosen(&h) == [label]);
        }
        enter(&mut h, ADMINS);
        let reason = "Only an admin or an owner of this room can say who writes in it.";
        apply(&mut h, Update::RoomNotDescribed { room: ROOM.into(), what: Detail::Posting, reason: reason.into() });
        live(&h, reason);
        assert_eq!(chosen(&h), [EVERYONE]);
    }
}

#[test]
fn it_is_offered_only_where_it_can_be_done() {
    for (offered, mine, changes) in [
        (false, MemberRole::Owner, Changes::Any),
        (true, MemberRole::Member, Changes::Any),
        (true, MemberRole::Owner, Changes::RemovalOnly),
        (true, MemberRole::Owner, Changes::Fixed),
    ] {
        let mut h = pane(DESKTOP, mine, changes);
        apply(&mut h, Update::Posting { offered, rules: BTreeMap::new() });
        assert!(!shown(&h, EVERYONE), "{offered} {mine:?} {changes:?}");
    }
}

/// What of the ways to post is offered: the box, attaching, a poll, Quote, Pin and Unpin.
fn ways(h: &mut Harnessed) -> [bool; 5] {
    enter(h, "the news");
    let ways = [box_shown(h), shown(h, "Attach file"), shown(h, "Quote"), shown(h, "Unpin message"), shown(h, "Unpin")];
    enter(h, "the news");
    ways
}

#[test]
fn whoever_may_not_start_posts_reads_why_and_replies_where_they_may() {
    let mut h = chat(DESKTOP);
    assert_eq!(ways(&mut h), [true; 5]);
    for (posting, words, reply) in [(Posting::Replies, NO_POSTS, true), (Posting::Admins, NOTHING, false)] {
        rule(&mut h, posting, false);
        assert!(noted(&h, words));
        assert_eq!(ways(&mut h), [false; 5], "{posting:?}");
        enter(&mut h, "the news");
        assert_eq!(shown(&h, "Reply"), reply);
        assert!(shown(&h, "Like"), "a reaction is no post");
        press(&mut h, "1 reply");
        assert_eq!(h.query_by_role_and_label(Role::MultilineTextInput, "Reply in thread").is_some(), reply);
        press(&mut h, "Close thread");
    }
    rule(&mut h, Posting::Admins, true);
    assert_eq!(ways(&mut h), [true; 5], "an admin is free of it");
}

#[test]
fn whoever_has_the_room_open_is_told_and_keeps_their_draft() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size);
        h.get_by_role_and_label(Role::MultilineTextInput, "Message").focus();
        settle(&mut h);
        h.get_by_role_and_label(Role::MultilineTextInput, "Message").type_text("half a thought");
        settle(&mut h);
        rule(&mut h, Posting::Replies, false);
        assert_eq!(h.state().announcement(), Some(NO_POSTS));
        assert!(!box_shown(&h));
        if size == DESKTOP {
            assert!(focused(&h, "News"), "the focus is on the room in the list");
        }
        rule(&mut h, Posting::Admins, false);
        assert_eq!(h.state().announcement(), Some(NOTHING));
        rule(&mut h, Posting::Everyone, false);
        assert_eq!(h.state().announcement(), Some("You can write in this room now."));
        assert_eq!(h.get_by_role_and_label(Role::MultilineTextInput, "Message").value().as_deref(), Some("half a thought"));
    }
}

#[test]
fn what_a_person_wrote_before_can_still_get_other_words() {
    let mut h = chat(DESKTOP);
    rule(&mut h, Posting::Admins, false);
    enter(&mut h, "my words");
    enter(&mut h, "Edit");
    assert!(box_shown(&h) && !noted(&h, NOTHING));
    enter(&mut h, "Cancel editing");
    assert!(!box_shown(&h) && noted(&h, NOTHING));

    // A rule that comes meanwhile leaves them at it.
    rule(&mut h, Posting::Everyone, false);
    enter(&mut h, "my words");
    enter(&mut h, "Edit");
    h.get_by_role_and_label(Role::MultilineTextInput, "Message").focus();
    settle(&mut h);
    rule(&mut h, Posting::Admins, false);
    assert!(h.get_by_role_and_label(Role::MultilineTextInput, "Message").is_focused());
    enter(&mut h, "Cancel editing");

    press(&mut h, "1 reply");
    let reply = h.query_all_by_label("my reply").last().unwrap();
    reply.click();
    settle(&mut h);
    enter(&mut h, "Edit");
    assert!(shown(&h, "Cancel editing"));
    enter(&mut h, "Cancel editing");
    assert!(!shown(&h, "Cancel editing") && focused(&h, "Close thread"), "the box is gone, and the focus is beside it");
}

#[test]
fn the_go_to_box_offers_nothing_that_would_post() {
    let commands_for = |posting| {
        let mut h = chat(DESKTOP);
        rule(&mut h, posting, false);
        h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
        settle(&mut h);
        let field = h.get_by_label("Room, person or command");
        field.focus();
        field.type_text("/poll");
        settle(&mut h);
        h.query_all_by_label_contains("poll").count()
    };
    assert!(commands_for(Posting::Replies) < commands_for(Posting::Everyone));
}

#[test]
fn a_message_is_not_forwarded_to_a_room_that_takes_no_posts() {
    for (posting, there) in [(Posting::Everyone, true), (Posting::Replies, false)] {
        let mut h = chat(DESKTOP);
        apply(&mut h, Update::Snapshot { room: "plans".into(), shown: Vec::new() });
        let rules = BTreeMap::from([("plans".to_owned(), Rule { posting, free: false })]);
        apply(&mut h, Update::Posting { offered: true, rules: if there { BTreeMap::new() } else { rules } });
        enter(&mut h, "the news");
        let before = h.query_all_by_label("Plans").count();
        press(&mut h, "Forward");
        assert_eq!(h.query_all_by_label("Plans").count() > before, there);
    }
}
