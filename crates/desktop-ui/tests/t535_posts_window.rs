//! T535: a team's channel in the window reads as posts, each under its author with its latest replies below it, on a wide
//! window and a phone, by keyboard and by screen reader. A room of no team stays a conversation in bubbles.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::members::MemberRole;
use crewcraft_proto::posting::{Posting, Rule};
use crewcraft_proto::teams::{ChannelKind, Team};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const WIDE: [f32; 2] = [1100.0, 900.0];
const PHONE: [f32; 2] = [390.0, 1200.0];
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const GENERAL: &str = "crew-general";
const LUNCH: &str = "lunch";

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn line(cursor: u64, author: &str, text: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.into(), html: format!("<p>{text}</p>"), edited: false })
}

/// Two posts, the first with `replies` replies, by Ana and Bo in turn; the second is Ana's.
fn posts(h: &mut Harness<'_, Window>, room: &str, replies: u64) {
    let mut shown = vec![line(5, BO, "the plan"), line(6, ANA, "the drawing")];
    shown.extend((1..=replies).map(|n| line(10 + n, if n % 2 == 0 { BO } else { ANA }, &format!("answer {n}"))));
    apply(h, Update::Threads { room: room.into(), parents: (1..=replies).map(|n| (10 + n, 5)).collect() });
    apply(h, Update::Snapshot { room: room.into(), shown });
    h.state_mut().take_actions();
}

/// Ana in a team's General and in the room Lunch, with `room` open.
fn chat(size: [f32; 2], room: &str) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let channels = vec![(GENERAL.to_owned(), ChannelKind::General)];
    let team = Team { team: "crew".into(), name: "Crew".into(), role: MemberRole::Member, channels };
    apply(&mut h, Update::Teams { offered: true, teams: vec![team] });
    let named = |room: &str, name: &str| (room.to_owned(), (name.to_owned(), String::new()));
    apply(&mut h, Update::RoomDetails { offered: true, details: BTreeMap::from([named(GENERAL, "General"), named(LUNCH, "Lunch")]) });
    apply(&mut h, Update::QuotesOffered(true));
    apply(&mut h, Update::SignedIn { email: ANA.into(), rooms: vec![LUNCH.into(), GENERAL.into()] });
    h.get_by_label(if room == GENERAL { "General, in Crew" } else { "Lunch" }).click();
    settle(&mut h);
    h
}

fn key(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    settle(h);
}

/// Tab to the button called `label`.
#[track_caller]
fn tab_to(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..80 {
        if on(h, label) {
            return;
        }
        key(h, Key::Tab);
    }
    panic!("Tab did not reach {label:?}");
}

fn on(h: &Harness<'_, Window>, label: &str) -> bool {
    h.query_all_by_label(label).any(|node| node.is_focused())
}

/// The first text or button called `label`, from the top of the window.
#[track_caller]
fn place(h: &Harness<'_, Window>, label: &str) -> egui::Rect {
    let rects = h.query_all_by_label(label).map(|node| node.rect());
    rects.min_by(|a, b| a.top().total_cmp(&b.top())).unwrap_or_else(|| panic!("no {label:?}"))
}

#[test]
fn a_channel_shows_posts_with_their_latest_replies() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, GENERAL);
        posts(&mut h, GENERAL, 5);
        // The post, the way to the rest, the latest replies in their order, Reply, and then the next post.
        let order = ["the plan", "All 5 replies to bo@example.org", "answer 3", "answer 4", "answer 5", "Reply to bo@example.org", "the drawing"];
        let tops = order.map(|label| place(&h, label).top());
        assert!(tops.is_sorted_by(|a, b| a < b), "{tops:?}");
        assert!(h.query_by_label("answer 2").is_none());
        // Replies stand further in than posts, and Ana's own are on the same side as everybody's.
        assert!(place(&h, "answer 3").left() > place(&h, "the plan").left());
        assert_eq!(place(&h, "answer 3").left(), place(&h, "answer 4").left());
        assert_eq!(place(&h, "the drawing").left(), place(&h, "the plan").left());
        h.get_by_label("All 5 replies to bo@example.org").click();
        settle(&mut h);
        assert_eq!(h.state().open_thread(), Some((GENERAL, 5)));
        assert!(h.query_by_label("answer 1").is_some());
        // When all replies are here, nothing leads to more.
        posts(&mut h, GENERAL, 3);
        assert!(!h.query_all_by_role(Role::Button).any(|node| node.accesskit_node().label().is_some_and(|name| name.starts_with("All 3"))));
    }
}

#[test]
fn every_post_says_who_wrote_it_and_when() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, GENERAL);
        posts(&mut h, GENERAL, 0);
        // Two posts by Ana one after the other: each has its own line.
        apply(&mut h, Update::Snapshot { room: GENERAL.into(), shown: vec![line(6, ANA, "the drawing"), line(7, ANA, "the photos")] });
        apply(&mut h, Update::Times { room: GENERAL.into(), times: vec![(6, 60_000), (7, 120_000)] });
        for (time, text) in [("00:01", "the drawing"), ("00:02", "the photos")] {
            let text = place(&h, text);
            let over = |rect: egui::Rect| rect.bottom() <= text.top() && text.top() - rect.bottom() < 30.0;
            assert!(h.query_all_by_label(ANA).any(|node| over(node.rect())), "who wrote it is above each post");
            assert!(over(h.get_by_label_contains(time).rect()), "{time} is above its post");
        }
    }
}

#[test]
fn long_words_stay_in_the_window() {
    let mut h = chat(PHONE, GENERAL);
    let (post, reply) = ("p".repeat(300), "r".repeat(300));
    apply(&mut h, Update::Threads { room: GENERAL.into(), parents: vec![(11, 5)] });
    apply(&mut h, Update::Snapshot { room: GENERAL.into(), shown: vec![line(5, BO, &post), line(11, ANA, &reply)] });
    let (post, reply) = (place(&h, &post), place(&h, &reply));
    assert!(PHONE[0] - post.right() >= post.left() - 1.0, "as much room on the right as on the left: {post:?}");
    assert!(reply.right() <= post.right() + 1.0, "{reply:?}");
}

#[test]
fn a_room_of_no_team_stays_a_conversation() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, LUNCH);
        posts(&mut h, LUNCH, 5);
        assert!(h.query_by_label("answer 5").is_none() && h.query_by_label("Reply to bo@example.org").is_none());
        assert!(place(&h, "the drawing").right() > place(&h, "the plan").right(), "one's own are on the right");
        h.get_by_label("5 replies");
    }
}

#[test]
fn replying_by_keyboard_comes_back_to_the_post() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, GENERAL);
        posts(&mut h, GENERAL, 1);
        let reply = "Reply to bo@example.org";
        tab_to(&mut h, reply);
        // A reply that comes in above the button leaves the keyboard on it.
        posts(&mut h, GENERAL, 2);
        assert!(on(&h, reply));
        key(&mut h, Key::Enter);
        assert_eq!(h.state().open_thread(), Some((GENERAL, 5)));
        h.get_by_label("Reply in thread").focus();
        settle(&mut h);
        h.get_by_label("Reply in thread").type_text("on it");
        settle(&mut h);
        h.get_by_label("Send reply").click();
        settle(&mut h);
        let sent = Action::Room(Command::Reply { room: GENERAL.into(), parent: 5, text: "on it".into() });
        assert!(h.state_mut().take_actions().contains(&sent));
        h.get_by_label("Close thread").click();
        settle(&mut h);
        assert!(h.state().open_thread().is_none() && on(&h, reply));
    }
}

#[test]
fn a_reply_is_acted_on_where_it_stands() {
    for size in [WIDE, PHONE] {
        let mut h = chat(size, GENERAL);
        posts(&mut h, GENERAL, 2);
        // A reply is not quoted in a post of its own, and is answered with the button of its post.
        h.get_by_label("answer 2").click();
        settle(&mut h);
        assert!(h.query_by_label("Save message").is_some());
        assert!(h.query_by_label("Quote").is_none() && h.query_by_label("Reply").is_none());
        h.get_by_label("the plan").click();
        settle(&mut h);
        assert!(h.query_by_label("Quote").is_some() && h.query_by_label("Reply").is_none());
        // Deleting one's own asks first, with the keyboard on the safe answer.
        h.get_by_label("answer 1").click();
        settle(&mut h);
        h.get_by_label("Delete").click();
        settle(&mut h);
        assert!(on(&h, "Keep"));
        h.get_by_label("Delete").click();
        settle(&mut h);
        assert!(h.state_mut().take_actions().contains(&Action::Room(Command::Delete { room: GENERAL.into(), target: 11 })));
    }
}

#[test]
fn nobody_is_offered_an_answer_they_cannot_give() {
    let mut h = chat(WIDE, GENERAL);
    posts(&mut h, GENERAL, 5);
    let rule = |posting| Update::Posting { offered: true, rules: BTreeMap::from([(GENERAL.to_owned(), Rule { posting, free: false })]) };
    apply(&mut h, rule(Posting::Replies));
    assert!(h.query_by_label("Reply to bo@example.org").is_some());
    apply(&mut h, rule(Posting::Admins));
    assert!(h.query_by_label("Reply to bo@example.org").is_none());
    // The other replies can still be read.
    h.get_by_label("All 5 replies to bo@example.org").click();
    settle(&mut h);
    assert!(h.query_by_label("answer 1").is_some());
}

#[test]
fn a_reply_without_its_post_leads_to_the_thread() {
    let mut h = chat(WIDE, GENERAL);
    apply(&mut h, Update::Threads { room: GENERAL.into(), parents: vec![(11, 5)] });
    apply(&mut h, Update::Snapshot { room: GENERAL.into(), shown: vec![line(11, BO, "answer 1")] });
    assert!(h.query_by_label("answer 1").is_some() && h.query_by_label("Reply to bo@example.org").is_none());
    h.get_by_label("View thread").click();
    settle(&mut h);
    assert_eq!(h.state().open_thread(), Some((GENERAL, 5)));
}

#[test]
fn the_message_box_of_a_channel_starts_a_post() {
    for size in [WIDE, PHONE] {
        for (room, starts) in [(GENERAL, "Start a post"), (LUNCH, "Write a message")] {
            let mut h = chat(size, room);
            posts(&mut h, room, 0);
            let hint = h.get_by_label("Message").accesskit_node().placeholder().unwrap_or_default().to_owned();
            assert!(hint.starts_with(starts), "{hint}");
        }
    }
}
