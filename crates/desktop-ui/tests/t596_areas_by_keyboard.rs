//! T596: Activity, Saved, Files, Calls and what a search found, by keyboard only: F6 goes into the area and out again, what
//! is opened from it has the keyboard, and so has the area when what was pressed goes away. And it can be seen what has it.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::call_history::PastCall;
use crewcraft_client_core::file_pages::{Ask as FilesAsk, PagedFile, Place as FilePlace};
use crewcraft_client_core::find::{Found, Place};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Update, Window, appearance, fonts};
use crewcraft_proto::activity::{ActivityFilter, ActivityItem, ActivityKind, ActivitySnapshot};
use crewcraft_proto::request::SavedMessage;
use crewcraft_theme::{Variant, contrast_ratio};
use crewcraft_ui_model::Command;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "design";
/// The button of the saved message `older`.
const OPEN: &str = "Open message: bo@example.org in design: older";

type Harnessed = Harness<'static, Window>;

/// The conversation has message 5 and its reply 6, and message 7.
fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let line = |cursor, text: &str| Shown::Line(Line { cursor, author: BO.into(), html: format!("<p>{text}</p>"), edited: false });
    let state = h.state_mut();
    state.apply(Update::FindOffered(true));
    state.apply(Update::FilePagesOffered(true));
    state.apply(Update::CallHistoryOffered(true));
    state.apply(Update::SignedIn { email: ME.into(), rooms: vec![ROOM.into(), "general".into()] });
    state.apply(Update::Snapshot { room: ROOM.into(), shown: vec![line(5, "first"), line(6, "an answer"), line(7, "last")] });
    state.apply(Update::Threads { room: ROOM.into(), parents: vec![(6, 5)] });
    h.run();
    h
}

const WIDE: [f32; 2] = [1100.0, 700.0];
const PHONE: [f32; 2] = [390.0, 700.0];

fn tell(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn key(h: &mut Harnessed, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run();
    h.run();
}

/// Go to the control with this name and press Enter there.
fn enter(h: &mut Harnessed, name: &str) {
    h.get_by_label(name).focus();
    h.run();
    key(h, Modifiers::NONE, Key::Enter);
}

/// The name of what has the keyboard.
fn at(h: &Harnessed) -> Option<String> {
    let mut all = vec![h.root()];
    while let Some(node) = all.pop() {
        let node_ref = node.accesskit_node();
        if node_ref.is_focused() {
            return Some(node_ref.label().or_else(|| node_ref.value()).unwrap_or_default());
        }
        all.extend(node.children());
    }
    None
}

#[track_caller]
fn is_at(h: &Harnessed, name: &str) {
    let at = at(h);
    assert!(at.as_deref().is_some_and(|at| at.contains(name)), "the keyboard is at {at:?}, not {name:?}");
}

const COMMAND: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

fn saved(cursor: u64, text: &str) -> SavedMessage {
    SavedMessage { room: ROOM.into(), cursor, author: BO.into(), html: format!("<p>{text}</p>"), edited: false }
}

fn activity(items: Vec<ActivityItem>) -> Update {
    Update::Activity { filter: ActivityFilter::All, snapshot: ActivitySnapshot { head: 9, seen: 1, unread: 2, more: false, items } }
}

fn item(target: u64, parent: Option<u64>) -> ActivityItem {
    let kind = ActivityKind::Message { mentioned: parent.is_none(), replied: parent.is_some() };
    ActivityItem { id: target, room: ROOM.into(), actor: BO.into(), at_ms: 1, target, parent, kind, snippet: "words".into() }
}

#[test]
fn f6_goes_into_an_area_and_out_again() {
    let mut h = window(WIDE);
    for (number, button, first) in [
        (Key::Num1, "Activity", "All activity"),
        (Key::Num3, "Calendar", "Previous week"),
        (Key::Num4, "Files", "Refresh files"),
        (Key::Num5, "Saved", "Refresh saved messages"),
        (Key::Num6, "Calls", "All calls"),
    ] {
        key(&mut h, COMMAND, number);
        is_at(&h, button);
        key(&mut h, Modifiers::NONE, Key::F6);
        is_at(&h, first);
        // From any control of the area.
        key(&mut h, Modifiers::NONE, Key::Tab);
        key(&mut h, Modifiers::NONE, Key::F6);
        is_at(&h, button);
    }
    // Back in the conversation it goes on as before.
    key(&mut h, Modifiers::NONE, Key::Escape);
    h.get_by_label("Message").focus();
    h.run();
    key(&mut h, Modifiers::NONE, Key::F6);
    is_at(&h, ROOM);
}

#[test]
fn a_saved_message_opens_with_the_keyboard_on_it() {
    let mut h = window(WIDE);
    // The box has it before, and does not keep it.
    h.get_by_label("Message").focus();
    h.run();
    key(&mut h, COMMAND, Key::Num5);
    tell(&mut h, Update::SavedMessages { messages: vec![saved(7, "last")] });
    enter(&mut h, &OPEN.replace("older", "last"));
    is_at(&h, "last");
}

#[test]
fn a_message_that_comes_later_does_not_take_the_keyboard_from_the_box() {
    let mut h = window(WIDE);
    key(&mut h, COMMAND, Key::Num5);
    tell(&mut h, Update::SavedMessages { messages: vec![saved(3, "older")] });
    enter(&mut h, OPEN);
    h.get_by_label("Message").focus();
    h.run();
    let line = |cursor, text: &str| Shown::Line(Line { cursor, author: BO.into(), html: format!("<p>{text}</p>"), edited: false });
    tell(&mut h, Update::Snapshot { room: ROOM.into(), shown: vec![line(3, "older"), line(7, "last")] });
    tell(&mut h, Update::LoadedAround { room: ROOM.into(), target: 3, found: Some(true) });
    assert_eq!(h.state().focus(), Some((ROOM, 3)));
    is_at(&h, "Message");
}

#[test]
fn removing_saved_messages_goes_on_with_the_next() {
    let mut h = window(WIDE);
    key(&mut h, COMMAND, Key::Num5);
    let all = [saved(5, "first"), saved(6, "an answer"), saved(7, "last")];
    tell(&mut h, Update::SavedMessages { messages: all.to_vec() });
    let remove = |h: &mut Harnessed, nth: usize| {
        h.get_all_by_label_contains("Remove from saved").nth(nth).unwrap().focus();
        h.run();
        key(h, Modifiers::NONE, Key::Enter);
        let asked = h.state_mut().take_actions().into_iter().find_map(|action| match action {
            Action::Room(Command::SaveMessage { target, on: false, .. }) => Some(target),
            _ => None,
        });
        asked.unwrap()
    };
    assert_eq!(remove(&mut h, 1), 6);
    tell(&mut h, Update::SavedMessages { messages: vec![all[0].clone(), all[2].clone()] });
    assert!(h.get_all_by_label_contains("Remove from saved").nth(1).unwrap().is_focused(), "the one after it");
    assert_eq!(remove(&mut h, 1), 7);
    tell(&mut h, Update::SavedMessages { messages: vec![all[0].clone()] });
    is_at(&h, "Remove from saved");
    assert_eq!(remove(&mut h, 0), 5);
    tell(&mut h, Update::SavedMessages { messages: vec![] });
    is_at(&h, "Refresh saved messages");
}

#[test]
fn what_activity_opens_has_the_keyboard() {
    let mut h = window(WIDE);
    key(&mut h, COMMAND, Key::Num1);
    tell(&mut h, activity(vec![item(6, Some(5))]));
    enter(&mut h, "View thread");
    is_at(&h, "an answer");
    key(&mut h, COMMAND, Key::Num1);
    tell(&mut h, activity(vec![item(7, None)]));
    // The button cannot be pressed twice.
    enter(&mut h, "Mark seen");
    is_at(&h, "All activity");
    enter(&mut h, "Open room");
    is_at(&h, "Message");
}

#[test]
fn what_files_and_calls_open_has_the_keyboard() {
    let mut h = window(WIDE);
    key(&mut h, COMMAND, Key::Num4);
    let place = FilePlace { message: Place { sent_ms: 1, room: ROOM.into(), cursor: 7 }, nth: 0 };
    let file = PagedFile { place, file: [1; 16], sender: BO.into(), name: "plan.pdf".into(), size: 9 };
    tell(&mut h, Update::FilePage { ask: FilesAsk::default(), answer: Ok((vec![file], false)) });
    enter(&mut h, "Show message with plan.pdf");
    is_at(&h, "last");
    key(&mut h, COMMAND, Key::Num6);
    let call = PastCall {
        call: 1,
        room: ROOM.into(),
        started_by: BO.into(),
        video: false,
        joined: true,
        missed: false,
        started_ms: 1,
        ended_ms: Some(2),
        people: 2,
    };
    tell(&mut h, Update::PastCalls { missed: false, before: 0, answer: Ok((vec![call], false)) });
    enter(&mut h, &format!("Open room {ROOM}"));
    is_at(&h, "Message");
}

#[test]
fn a_message_that_was_searched_for_has_the_keyboard() {
    for size in [WIDE, PHONE] {
        let mut h = window(size);
        if size == PHONE {
            h.get_by_label("Search").click();
            h.run();
        }
        h.get_by_label("Search messages").focus();
        h.run();
        h.get_by_label("Search messages").type_text("answer");
        h.run();
        key(&mut h, Modifiers::NONE, Key::Enter);
        let ask = h.state_mut().take_actions().into_iter().find_map(|action| match action {
            Action::Room(Command::Find(ask)) => Some(ask),
            _ => None,
        });
        let found = Found { place: Place { sent_ms: 1, room: ROOM.into(), cursor: 6 }, author: BO.into(), snippet: "an answer".into() };
        tell(&mut h, Update::Found { ask: ask.unwrap(), answer: Ok((vec![found], false)) });
        let result = at_result(&h);
        if size == WIDE {
            // The rooms are beside what was found.
            key(&mut h, Modifiers::NONE, Key::F6);
            is_at(&h, "All rooms");
            key(&mut h, Modifiers::NONE, Key::F6);
            is_at(&h, ROOM);
        }
        enter(&mut h, &result);
        // A reply opens in its thread.
        is_at(&h, "an answer");
        assert!(h.query_by_label("Reply in thread").is_some());
    }
}

/// In a high contrast theme every line may have the same color, so the one around what has the keyboard is wider too; and
/// nothing moves when it goes there.
#[test]
fn what_has_the_keyboard_stands_out_in_every_theme() {
    for theme in crewcraft_theme::builtin_themes() {
        for variant in [Variant::Light, Variant::Dark] {
            let style = appearance::style(&theme, variant);
            let visuals = &style.visuals;
            let usual = visuals.widgets.inactive.bg_stroke;
            for line in [visuals.widgets.active.bg_stroke, visuals.selection.stroke] {
                assert!(line.width >= 2.0 * usual.width, "{} {variant:?}", theme.id);
                for behind in [visuals.panel_fill, visuals.window_fill, visuals.extreme_bg_color, visuals.selection.bg_fill] {
                    let color = |color: egui::Color32| crewcraft_theme::Color { r: color.r(), g: color.g(), b: color.b() };
                    assert!(contrast_ratio(color(line.color), color(behind)) >= 3.0, "{} {variant:?} on {behind:?}", theme.id);
                }
            }
        }
    }
    let mut h = window(WIDE);
    for name in ["Message", "Attach file", "Files"] {
        let before = h.get_by_label(name).rect();
        h.get_by_label(name).focus();
        h.run();
        assert_eq!(h.get_by_label(name).rect(), before, "{name}");
    }
}

/// The whole name of the one result.
fn at_result(h: &Harnessed) -> String {
    h.get_by_label_contains(": an answer").accesskit_node().label().unwrap()
}
