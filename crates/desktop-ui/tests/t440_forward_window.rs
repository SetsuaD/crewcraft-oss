//! T440: forwarding in the window, driven headless through egui's accessibility tree and, where it says so, from the
//! keyboard. Forward on a message asks where it goes; choosing a room sends nothing; the answer is said in words, and
//! focus comes back to the message. A forwarded message says who wrote it and when, and cannot be edited.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::{Origin, QuoteLine, Quoted, Shown};
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::{Live, Role};
use egui::{Event, Key};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const ROOM: &str = "general";
const SITE: &str = "site";
/// The direct message with `CY`, shown by that address.
const DIRECT: &str = "dm-1";
const OLD: &str = "old-times";
const DESKTOP: [f32; 2] = [1100.0, 760.0];
const PHONE: [f32; 2] = [390.0, 844.0];

fn line(cursor: u64, author: &str, html: &str) -> Shown {
    Shown::Line(Line { cursor, author: author.into(), html: html.into(), edited: false })
}

fn settle(h: &mut Harness<'_, Window>) {
    h.run();
    h.run();
}

fn apply(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    settle(h);
}

fn press(h: &mut Harness<'_, Window>, key: Key) {
    h.key_press(key);
    settle(h);
}

fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    settle(h);
}

/// Type into whatever has keyboard focus, as a keyboard does.
fn typed(h: &mut Harness<'_, Window>, text: &str) {
    h.event(Event::Text(text.into()));
    settle(h);
}

/// Tab to the control named `label` and press Enter on it.
#[track_caller]
fn activate(h: &mut Harness<'_, Window>, label: &str) {
    for _ in 0..60 {
        press(h, Key::Tab);
        if h.query_by_label(label).is_some_and(|node| node.is_focused()) {
            return press(h, Key::Enter);
        }
    }
    panic!("Tab did not reach {label:?}");
}

/// What the window asked for, apart from reading and syncing rooms.
fn asked(h: &mut Harness<'_, Window>) -> Vec<Command> {
    let commands = h.state_mut().take_actions().into_iter().filter_map(|action| match action {
        Action::Room(Command::Read { .. } | Command::Sync { .. }) => None,
        Action::Room(command) => Some(command),
        _ => None,
    });
    commands.collect()
}

/// Bo's plan and Ana's own note in `general`, with `site`, a direct message and an archive to choose from.
fn chat(size: [f32; 2], offered: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    apply(&mut h, Update::ForwardOffered(offered));
    let labels = std::collections::BTreeMap::from([(DIRECT.to_owned(), CY.to_owned())]);
    apply(&mut h, Update::Directs { offered: false, labels });
    apply(&mut h, Update::SignedIn { email: ME.into(), rooms: [ROOM, SITE, DIRECT, OLD].map(str::to_owned).into() });
    apply(&mut h, Update::Archive { room: OLD.into(), times: vec![] });
    apply(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![line(5, BO, "<p>the plan</p>"), line(6, ME, "<p>my note</p>")] });
    click(&mut h, ROOM);
    h.state_mut().take_actions();
    h
}

fn forward(cursor: u64, to: &str) -> Command {
    Command::Forward { from: ROOM.into(), cursor, to: to.into() }
}

fn forwarded(cursor: u64, to: &str) -> Update {
    Update::Forwarded { from: ROOM.into(), cursor, to: to.into() }
}

fn refused(cursor: u64, to: &str) -> Update {
    Update::NotForwarded { from: ROOM.into(), cursor, to: to.into(), reason: "You cannot send messages there.".into() }
}

#[test]
fn a_message_is_forwarded_from_the_keyboard() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        activate(&mut h, "the plan");
        activate(&mut h, "Forward");
        h.get_by_label("bo@example.org: the plan");
        assert!(h.get_by_label("Find a room or a person").is_focused());
        // An archive takes no messages, so it is not a choice.
        assert!(h.query_all_by_label(OLD).all(|node| !in_form(&node)), "{size:?}");
        typed(&mut h, "CY@");
        assert_eq!(h.get_by_label("1 room").accesskit_node().live(), Live::Polite);
        // Enter in the search chooses nobody.
        press(&mut h, Key::Enter);
        press(&mut h, Key::Tab);
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [], "choosing sends nothing");
        assert!(h.get_by_label("Forward to cy@example.org").is_focused());
        press(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [forward(5, DIRECT)]);
        h.get_by_label("Forwarding...");

        apply(&mut h, forwarded(5, DIRECT));
        assert_eq!(h.get_by_label("Forwarded to cy@example.org.").accesskit_node().live(), Live::Polite);
        assert!(h.get_by_label("the plan").is_focused(), "focus goes back to the message, {size:?}");
    }
}

/// Whether `node` is a choice in the form rather than a room in the list beside it.
fn in_form(node: &egui_kittest::Node<'_>) -> bool {
    node.rect().left() > 300.0 || node.accesskit_node().role() != Role::Button
}

#[test]
fn a_refusal_stays_in_the_form_and_another_room_can_be_chosen() {
    let mut h = chat(PHONE, true);
    click(&mut h, "the plan");
    click(&mut h, "Forward");
    click(&mut h, SITE);
    click(&mut h, "Forward to site");
    assert_eq!(asked(&mut h), [forward(5, SITE)]);
    apply(&mut h, refused(5, SITE));
    let said = h.get_by_label("Not forwarded to site: You cannot send messages there.");
    assert_eq!(said.accesskit_node().live(), Live::Polite);
    click(&mut h, "cy@example.org");
    assert!(h.query_by_label_contains("Not forwarded").is_none());
    click(&mut h, "Forward to cy@example.org");
    assert_eq!(asked(&mut h), [forward(5, DIRECT)]);
}

#[test]
fn it_can_be_called_off_and_a_late_answer_is_still_told() {
    for size in [DESKTOP, PHONE] {
        for by_key in [true, false] {
            let mut h = chat(size, true);
            click(&mut h, "my note");
            click(&mut h, "Forward");
            if by_key {
                press(&mut h, Key::Escape);
            } else {
                click(&mut h, "Cancel");
            }
            assert!(h.get_by_label("my note").is_focused(), "{size:?}, by key: {by_key}");
            assert_eq!(asked(&mut h), []);
        }
    }
    let mut h = chat(PHONE, true);
    click(&mut h, "my note");
    click(&mut h, "Forward");
    click(&mut h, SITE);
    click(&mut h, "Forward to site");
    click(&mut h, "Cancel");
    // The answer about the first message does not answer for the one being forwarded now.
    click(&mut h, "the plan");
    click(&mut h, "Forward");
    click(&mut h, SITE);
    click(&mut h, "Forward to site");
    apply(&mut h, refused(6, SITE));
    h.get_by_label("Forwarding...");
    apply(&mut h, forwarded(5, SITE));
    h.get_by_label("Forwarded to site.");
    assert!(h.query_by_label("Forward message").is_none());
}

#[test]
fn a_forwarded_message_says_who_wrote_it_and_when_and_is_not_edited() {
    let mut h = chat(DESKTOP, true);
    h.state_mut().set_clock(Clock { now_ms: || 1_800_000_000_000, offset_seconds: |_| 3600 });
    let origins =
        vec![(5, Origin { author: CY.into(), sent_ms: Some(1_800_000_000_000 - 60_000) }), (6, Origin { author: "Dee".into(), sent_ms: None })];
    apply(&mut h, Update::Origins { room: ROOM.into(), origins });
    // 2027-01-15 08:00 UTC is 09:00 there.
    h.get_by_label("Forwarded from cy@example.org, 08:59");
    h.get_by_label("Forwarded from Dee");
    click(&mut h, "my note");
    h.get_by_label("Delete");
    assert!(h.query_by_label("Edit").is_none(), "nobody rewrites what someone else wrote");
}

#[test]
fn forwarding_is_offered_only_where_it_works_and_from_an_archive_too() {
    let mut h = chat(DESKTOP, false);
    click(&mut h, "the plan");
    h.get_by_label("Reply");
    assert!(h.query_by_label("Forward").is_none());

    let mut h = chat(DESKTOP, true);
    click(&mut h, OLD);
    apply(&mut h, Update::Snapshot { room: OLD.into(), shown: vec![line(3, BO, "<p>long ago</p>")] });
    asked(&mut h);
    click(&mut h, "long ago");
    assert!(h.query_by_label("Reply").is_none());
    click(&mut h, "Forward");
    // Another room, opened from the list beside the form, puts the form away.
    let beside = h.query_all_by_label(ROOM).find(|node| !in_form(node)).unwrap();
    beside.click();
    settle(&mut h);
    assert!(h.query_by_label("Forward message").is_none());
    h.get_by_label("the plan");
}

/// On both sides of the conversation and on both sizes, what a message quotes and where it comes from stand above its
/// words, and the bubble keeps to its side.
#[test]
fn what_belongs_above_the_words_is_above_them() {
    for size in [DESKTOP, PHONE] {
        let mut h = chat(size, true);
        let plain = ["the plan", "my note"].map(|words| h.get_by_label(words).rect());
        let origins = vec![(5, Origin { author: CY.into(), sent_ms: None }), (6, Origin { author: "Dee".into(), sent_ms: None })];
        apply(&mut h, Update::Origins { room: ROOM.into(), origins });
        let quote = |of, says: &str| QuoteLine { of, author: BO.into(), says: Quoted::Text(says.into()) };
        apply(&mut h, Update::Quotes { room: ROOM.into(), quotes: vec![(5, quote(1, "first")), (6, quote(2, "second"))] });
        for (quoted, from, words) in [("first", CY, "the plan"), ("second", "Dee", "my note")] {
            let quoted = h.get_by(|node| node.role() == Role::Button && node.label().is_some_and(|label| label.contains(quoted))).rect();
            let from = h.get_by_label(&format!("Forwarded from {from}")).rect();
            let words = h.get_by_label(words).rect();
            assert!(quoted.bottom() <= from.top() && from.bottom() <= words.top(), "{size:?}: {quoted:?} {from:?} {words:?}");
        }
        assert_eq!(h.get_by_label("the plan").rect().left(), plain[0].left());
        assert_eq!(h.get_by_label("my note").rect().right(), plain[1].right());
    }
}
