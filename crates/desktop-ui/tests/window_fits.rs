//! The wide layout fits at every size the desktop window can have: nothing covers anything else, nothing is cut off at
//! the window's edge, and what a short window scrolls out of view comes into view when it gets the keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{OpenCall, QuoteLine, Quoted, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::appearance::{Appearance, Choice};
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Clock, FileChip, PHONE_MAX_WIDTH, SearchResult, Update, Window, fonts};
use crewcraft_proto::activity::{ActivityFilter, ActivityItem, ActivityKind, ActivitySnapshot};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_proto::reaction::Reaction;
use crewcraft_proto::request::{ListedFile, SavedMessage};
use egui::accesskit::Role;
use egui::{Key, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};

/// The narrowest window with the wide layout: the space at the window's sides comes on top.
const NARROWEST: f32 = PHONE_MAX_WIDTH + 16.0;
const ADDRESS: &str = "annemarie.van-den-hoogenhuyze.workshop@example.org";

fn chat(width: f32, height: f32, unread: u32) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([width, height])
        .with_context_setup(|ctx| {
            ctx.set_fonts(fonts());
            Appearance::resolve(None, None).0.install(ctx);
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_quiet_times(QuietTimes::default());
    for update in [
        Update::Enrolled { server: "chat.branch-office.example.org:8444".into() },
        Update::SignedIn { email: ADDRESS.into(), rooms: vec!["general".into(), "site".into()] },
        Update::Unread { room: "site".into(), unread },
    ] {
        h.state_mut().apply(update);
    }
    h.run_steps(4);
    h
}

/// Every control, and every text, with its place.
fn drawn(h: &Harness<'_, Window>) -> Vec<(String, Rect)> {
    let of_interest = |role| matches!(role, Role::Button | Role::RadioButton | Role::TextInput | Role::MultilineTextInput | Role::Label);
    h.root()
        .children_recursive()
        .filter(|node| of_interest(node.accesskit_node().role()))
        .map(|node| (node.accesskit_node().label().or(node.accesskit_node().value()).unwrap_or_default(), node.rect()))
        .filter(|(_, rect)| rect.is_positive())
        .collect()
}

fn assert_fits(h: &Harness<'_, Window>, what: &str) {
    let (drawn, window) = (drawn(h), h.ctx.content_rect().expand(0.5));
    assert!(drawn.len() > 15, "{what}: {drawn:?}");
    for (at, (name, rect)) in drawn.iter().enumerate() {
        assert!(window.contains_rect(*rect), "{what}: {name:?} is cut off: {rect:?}");
        for (other, covered) in &drawn[at + 1..] {
            assert!(!rect.shrink(1.0).intersects(covered.shrink(1.0)), "{what}: {name:?} and {other:?} cover each other: {rect:?} {covered:?}");
        }
    }
}

#[test]
fn nothing_is_covered_or_cut_off_at_any_width() {
    for unread in [0, 1280] {
        for width in [NARROWEST, 720.0, 840.0, 960.0, 1050.0, 1066.0, 1400.0] {
            let mut h = chat(width, 640.0, unread);
            assert_fits(&h, &format!("{width} wide, {unread} unread"));
            h.get_by_label("Attach file").click();
            h.run_steps(4);
            h.get_by_label("Path of the file to attach");
            assert_fits(&h, &format!("{width} wide, attaching"));
        }
    }
}

const NAME: &str = "drawings-of-the-north-entrance-and-the-stairs-revision-12-final.pdf";
const TITLE: &str = "Everything about the work at the north entrance of the building";
const WORDS: &str = "The delivery comes on Thursday between seven and nine, so please leave the gate free and tell the driver to ring first.";
const KEYS: &str = "End-to-end encrypted: keys from 1 of 1";
const LAST: &str = "Thanks! I will be there with the plans, and with coffee.";

/// A room with a long name in which each person sent a long text, quoted one, sent a file with a long name, and got
/// reactions; the other person's `LAST` ends it.
fn long_names(width: f32) -> Harness<'static, Window> {
    let mut h = chat(width, 900.0, 128);
    let line =
        |cursor: u64, author: &str, text: &str| Shown::Line(Line { cursor, author: author.into(), html: format!("<p>{text}</p>"), edited: false });
    let bo = "bo@example.org";
    let file = || vec![FileChip { file: [1; 16], name: NAME.into(), size: 4_200_000 }];
    let quote = || QuoteLine { of: 1, author: bo.into(), says: Quoted::Text(WORDS.into()) };
    let room = || "general".to_owned();
    h.state_mut().set_clock(Clock { now_ms: || 1_795_695_600_000, offset_seconds: |_| 0 });
    for update in [
        Update::RoomDetails { offered: true, details: [(room(), (TITLE.to_owned(), WORDS.to_owned()))].into_iter().collect() },
        Update::QuotesOffered(true),
        Update::ForwardOffered(true),
        Update::MentionsOnlyOffered(true),
        Update::Snapshot {
            room: room(),
            shown: vec![line(1, bo, WORDS), line(2, ADDRESS, WORDS), line(3, bo, "Here it is."), line(4, ADDRESS, "Mine."), line(5, bo, LAST)],
        },
        Update::Times { room: room(), times: (1..=5).map(|cursor| (cursor, 1_795_695_600_000)).collect() },
        Update::Quotes { room: room(), quotes: vec![(2, quote()), (3, quote())] },
        Update::Attachments { room: room(), files: vec![(3, file()), (4, file())] },
        Update::Reactions { room: room(), reactions: vec![(4, (1..=6).map(|code| (Reaction::Named(code), vec![bo.to_owned()])).collect())] },
    ] {
        h.state_mut().apply(update);
    }
    h.run_steps(4);
    if width >= NARROWEST {
        h.get_by_label("Options").click();
        h.run_steps(4);
    }
    h
}

/// Like `assert_fits`, for what is in view of the pane that scrolls: from the last text up, nothing leaves the pane at
/// its sides and nothing covers anything else.
fn assert_conversation_fits(h: &Harness<'_, Window>, what: &str) {
    // A time is one line high, also where much room is left below it.
    let times: Vec<_> = drawn(h).into_iter().filter(|(name, _)| name == "12:20").collect();
    assert!(times.len() == 5 && times.iter().all(|(_, rect)| rect.height() < 30.0), "{what}: {times:?}");
    let last = h.get_by_label(LAST).rect();
    let top = h.get_by_label("Nothing").rect().bottom();
    let pane = h.get_by_label("Attach file").rect().left();
    let drawn: Vec<_> = drawn(h).into_iter().filter(|(_, rect)| rect.left() > 330.0 && rect.top() > top).collect();
    assert!(drawn.len() > 20, "{what}: {drawn:?}");
    assert!(last.left() >= pane, "{what}: the last message is out of view: {last:?}");
    for (at, (name, rect)) in drawn.iter().enumerate() {
        assert!(rect.left() >= pane - 0.5 && rect.right() <= h.ctx.content_rect().right() + 0.5, "{what}: {name:?} is cut off: {rect:?}");
        for (other, covered) in &drawn[at + 1..] {
            // A quote is a button with its text in it.
            assert!(!rect.shrink(1.0).intersects(covered.shrink(1.0)), "{what}: {name:?} and {other:?} cover each other: {rect:?} {covered:?}");
        }
    }
}

#[test]
fn long_names_and_texts_stay_in_the_conversation() {
    for width in [NARROWEST, 960.0, 1400.0] {
        let mut h = long_names(width);
        assert_conversation_fits(&h, &format!("{width} wide"));
        // What can be done with a message, for one's own and for another's.
        for message in ["Mine.", LAST] {
            h.get_by_label(message).click();
            h.run_steps(4);
            h.get_by_label("Quote");
            assert_conversation_fits(&h, &format!("{width} wide, {message:?} selected"));
        }
    }
}

#[test]
fn long_names_and_texts_stay_on_a_phone_too() {
    let mut h = long_names(390.0);
    h.get_by_label_contains(TITLE).click();
    h.run_steps(4);
    for message in ["Mine.", LAST] {
        h.get_by_label(message).click();
        h.run_steps(4);
        h.get_by_label("Quote");
        for (name, rect) in drawn(&h) {
            assert!(rect.left() >= 0.0 && rect.right() <= 390.0, "{message:?} selected: {name:?} is cut off: {rect:?}");
        }
    }
}

#[test]
fn a_call_has_its_place_beside_a_long_room_name() {
    let mut keys = Vec::new();
    for width in [NARROWEST, 960.0, 1400.0] {
        let mut h = long_names(width);
        let people = vec!["bo@example.org".to_owned(), ADDRESS.to_owned()];
        let open = OpenCall { call: 7, video: true, started_by: ADDRESS.into(), started_ms: 0, participants: people };
        let header = |h: &Harness<'_, Window>, controls: &[&str]| {
            let title = drawn(h).into_iter().find(|(name, rect)| name == TITLE && rect.left() > 330.0).unwrap().1;
            for name in controls {
                let control = h.get_by_label(name).rect();
                let inside = control.left() >= title.left() - 0.5 && h.ctx.content_rect().contains_rect(control);
                assert!(inside && !control.intersects(title.shrink(1.0)), "{width} wide: {name} {control:?} {title:?}");
            }
        };
        header(&h, &["Call", "Video call"]);
        h.state_mut().apply(Update::Calls { room: "general".into(), open: Some(open), lines: Vec::new() });
        h.run_steps(4);
        header(&h, &["Move call here", "In call on another device (2)"]);
        h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
        h.state_mut().apply(Update::CallSecurity { room: "general".into(), call: 7, kid: 1, from: vec!["bo@example.org".into()] });
        h.run_steps(4);
        header(&h, &["Leave call", "In call (2)", KEYS]);
        keys.push(h.get_by_label(KEYS).rect().width());
    }
    // In a very small window it is cut short; at the size the window opens with, all of it is there to read.
    assert!(keys[0] < keys[1] && (keys[1] - keys[2]).abs() < 1.0, "{keys:?}");
}

#[test]
fn the_lists_of_files_saved_messages_and_results_fit() {
    let room = || "general".to_owned();
    for width in [NARROWEST, 960.0] {
        for list in ["Files", "Saved", "Search"] {
            let mut h = long_names(width);
            if list != "Search" {
                h.get_by_label(list).click();
                h.run_steps(2);
            }
            h.state_mut().apply(match list {
                "Files" => {
                    let file = ListedFile {
                        file: [1; 16],
                        room: room(),
                        cursor: 3,
                        uploader: ADDRESS.into(),
                        name: NAME.into(),
                        size: 4_200_000,
                        image: None,
                    };
                    Update::Files { files: vec![file.clone(), ListedFile { file: [2; 16], ..file }] }
                }
                "Saved" => {
                    let message = SavedMessage { room: room(), cursor: 1, author: ADDRESS.into(), html: format!("<p>{WORDS}</p>"), edited: true };
                    Update::SavedMessages { messages: vec![message] }
                }
                _ => Update::SearchResults {
                    query: WORDS.into(),
                    results: vec![SearchResult { room: room(), cursor: 1, author: ADDRESS.into(), snippet: WORDS.into() }],
                },
            });
            h.run_steps(4);
            assert_fits(&h, &format!("{list}, {width} wide"));
        }
    }
}

/// Every other area and form, with long names in it, and what opens over the window.
#[test]
fn every_area_form_and_dialog_fits() {
    let room = || "general".to_owned();
    let bo = || "bo@example.org".to_owned();
    let (now, day) = (1_795_695_600_000, 86_400_000);
    for width in [NARROWEST, 960.0] {
        for open in ["Activity", "Calendar", "Schedule a meeting", "Members", "New room", "Direct message", "Quiet", "Go to"] {
            let mut h = long_names(width);
            h.state_mut().apply(Update::MembersOffered(true));
            h.state_mut().apply(Update::CreateRoomsOffered(true));
            h.state_mut().apply(Update::Directs { offered: true, labels: Default::default() });
            h.run_steps(4);
            if open == "Schedule a meeting" {
                h.get_by_label("Calendar").click();
                h.run_steps(4);
            }
            h.get_by_label(open).click();
            h.run_steps(4);
            let update = match open {
                "Activity" => {
                    let item = |id, kind| ActivityItem {
                        id,
                        room: room(),
                        actor: ADDRESS.into(),
                        at_ms: now,
                        target: 5,
                        parent: None,
                        kind,
                        snippet: WORDS.into(),
                    };
                    let items = vec![
                        item(2, ActivityKind::Message { mentioned: true, replied: true }),
                        item(1, ActivityKind::Reaction { reaction: 1.into() }),
                    ];
                    Some(Update::Activity {
                        filter: ActivityFilter::All,
                        snapshot: ActivitySnapshot { head: 2, seen: 0, unread: 2, more: true, items },
                    })
                }
                "Calendar" => {
                    let monday = now - 3 * day - now % day;
                    let (audience, state) = (Audience::Staff, MeetingState::Scheduled);
                    let start_ms = monday + day / 2;
                    let meeting = Meeting {
                        id: 1,
                        room: room(),
                        version: 1,
                        owner: ADDRESS.into(),
                        audience,
                        start_ms,
                        duration: 45,
                        title: TITLE.into(),
                        agenda: WORDS.into(),
                        state,
                    };
                    Some(Update::Meetings { from_ms: monday, to_ms: monday + 5 * day, now_ms: now, meetings: vec![meeting], more: false })
                }
                "Members" => {
                    let people = vec![(ADDRESS.to_owned(), MemberRole::Owner), (bo(), MemberRole::Admin)];
                    Some(Update::Members { room: room(), members: Members { mine: MemberRole::Owner, changes: Changes::Any, more: false, people } })
                }
                _ => None,
            };
            if let Some(update) = update {
                h.state_mut().apply(update);
                h.run_steps(4);
            }
            let what = format!("{open}, {width} wide");
            match open {
                // The conversation, which scrolls, is beside or behind these.
                "Members" | "Quiet" | "Go to" => assert_conversation_sides(&h, &what),
                _ => assert_fits(&h, &what),
            }
        }
    }
}

/// Where the conversation is drawn too, which scrolls: nothing leaves the window at its sides.
fn assert_conversation_sides(h: &Harness<'_, Window>, what: &str) {
    for (name, rect) in drawn(h) {
        assert!(rect.left() >= 0.0 && rect.right() <= h.ctx.content_rect().right() + 0.5, "{what}: {name:?} is cut off: {rect:?}");
    }
}

#[test]
fn what_a_short_window_scrolls_away_comes_into_view_with_the_keyboard() {
    // Lower than this the window has the phone's layout, without these tabs (T575).
    let mut h = chat(NARROWEST, 430.0, 0);
    h.state_mut().apply(Update::FeedbackOffered(true));
    h.state_mut().apply(Update::DirectoryOffered(true));
    h.state_mut().offer_about("CrewCraft".into(), Box::new(|_| None));
    h.state_mut().offer_colors(Appearance::default(), Choice::default());
    h.run_steps(4);
    let seen = |h: &Harness<'_, Window>, name: &str| h.ctx.content_rect().contains_rect(h.get_by_label(name).rect());
    let last = "Go to";
    assert!(!seen(&h, last));
    h.get_by_label("Saved").focus();
    h.run_steps(4);
    assert!(seen(&h, "Saved"));
    for _ in 0..12 {
        if h.get_by_label(last).is_focused() {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(4);
    }
    assert!(h.get_by_label(last).is_focused() && seen(&h, last));
}
