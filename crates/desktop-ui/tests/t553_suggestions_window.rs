//! T553 in the window: the messages that services suggest are shown with who wrote them, what they answer and the note, and only
//! a button of the person sends one, as it is or changed, now or later, or deletes it; by keyboard too.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::later::{Act, Waiting};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::suggestions::Suggested;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const HOUR: u64 = 3_600_000;
/// Friday, 2027-01-15, 08:00 UTC: 02:00 where the clock is.
const NOW: u64 = 1_800_000_000_000;
const CLOCK: Clock = Clock { now_ms: || NOW, offset_seconds: |_| -6 * 3600 };
/// 08:00 there the next day.
const TOMORROW: u64 = NOW + 30 * HOUR;

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut state = Window::new();
    state.set_clock(CLOCK);
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), state);
    let line = Line { cursor: 1, author: "bo@example.org".into(), html: "<p>Who comes?</p>".into(), edited: false };
    for update in [
        Update::SignedIn { email: ANA.into(), rooms: vec!["general".into()] },
        Update::LaterOffered(true),
        Update::Snapshot { room: "general".into(), shown: vec![Shown::Line(line)] },
    ] {
        h.state_mut().apply(update);
    }
    h.run();
    if size[0] < 600.0 {
        assert!(h.state_mut().open_notified("general"));
        h.run();
    }
    h
}

fn tell(h: &mut Harnessed, update: Update) {
    h.state_mut().apply(update);
    h.run();
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
}

fn asked(h: &mut Harnessed) -> Vec<Command> {
    let of = |action| match action {
        Action::Room(command @ Command::Waiting { .. }) => Some(command),
        _ => None,
    };
    h.state_mut().take_actions().into_iter().filter_map(of).collect()
}

fn write(h: &mut Harnessed, label: &str, text: &str) {
    let edit = h.get_by_label(label);
    edit.focus();
    edit.type_text(text);
    h.run();
}

fn suggested(number: u64, text: &str) -> Suggested {
    let (by, answers, note) = ("service:helper".into(), "bo@example.org: Who comes?".into(), "Your Friday is free".into());
    Suggested { number, by, room: "general".into(), made_ms: NOW - HOUR, answers, text: text.into(), note }
}

#[test]
fn a_suggestion_is_sent_changed_or_deleted_by_the_person() {
    for size in [[1100.0, 800.0], [390.0, 760.0]] {
        let mut h = window(size);
        assert!(h.query_by_label_contains("Suggested to you").is_none());
        tell(&mut h, Update::Suggestions(vec![suggested(1, "I do"), suggested(2, "Not I")]));
        assert_eq!(h.state().announcement(), Some("helper suggests a message for you to send."));
        press(&mut h, "Suggested to you: 2");
        assert!(h.get_by_label("Done").accesskit_node().is_focused());
        assert_eq!(h.query_all_by_label_contains("helper (service) suggests, to general").count(), 2);
        assert_eq!(h.query_all_by_label("Answers bo@example.org: Who comes?").count(), 2);
        assert_eq!(h.query_all_by_label_contains("not sent: Your Friday is free").count(), 2);
        assert!(h.query_by_label("I do").is_some() && asked(&mut h).is_empty());

        // As it is: once, whatever is pressed until the answer.
        press(&mut h, "Send as you: suggestion 1 to general");
        press(&mut h, "Send as you: suggestion 1 to general");
        assert_eq!(asked(&mut h), [Command::Waiting { act: Act::Change { number: 1, at_ms: 0, text: "I do".into() } }]);
        // It leaves this list, and is said to be on its way.
        tell(&mut h, Update::Suggestions(vec![suggested(2, "Not I")]));
        tell(&mut h, Update::Waiting(Vec::new()));
        assert!(h.query_by_label("The message is being sent.").is_some() && h.query_by_label("I do").is_none());

        // Changed first, by keyboard. Esc leaves it as it was.
        h.get_by_label("Change or send later: suggestion 2 to general").focus();
        h.run();
        key(&mut h, Key::Enter);
        let words = h.get_by_label("What it says");
        assert!(words.accesskit_node().is_focused());
        assert_eq!(words.accesskit_node().value().unwrap(), "Not I");
        assert!(h.query_by_label_contains("helper (service) suggests, to general").is_some(), "where it goes");
        key(&mut h, Key::Escape);
        assert!(h.get_by_label("Change or send later: suggestion 2 to general").accesskit_node().is_focused());
        press(&mut h, "Change or send later: suggestion 2 to general");
        write(&mut h, "What it says", "?");
        press(&mut h, "Send as you now");
        let sent = asked(&mut h);
        assert!(matches!(sent.as_slice(), [Command::Waiting { act: Act::Change { number: 2, at_ms: 0, text } }] if text.contains('?')), "{sent:?}");
        // It could not be: what was typed is still there, and can go later.
        tell(&mut h, Update::WaitingFailed("Not now.".into()));
        press(&mut h, "Tomorrow at 08:00");
        press(&mut h, "Send as you at that time");
        assert!(
            matches!(asked(&mut h).as_slice(), [Command::Waiting { act: Act::Change { number: 2, at_ms: TOMORROW, text } }] if text.contains('?'))
        );
        tell(&mut h, Update::Suggestions(vec![suggested(3, "Third")]));
        let waits = Waiting {
            number: 2,
            room: "general".into(),
            at_ms: TOMORROW,
            importance: None,
            quoting: true,
            files: 0,
            stopped: None,
            text: "Not I?".into(),
            again: None,
        };
        tell(&mut h, Update::Waiting(vec![waits]));
        assert!(h.query_by_label("Change: message 2 to general").is_some() && h.query_by_label("Send as you now").is_none());

        // Deleting asks first.
        press(&mut h, "Delete: suggestion 3 to general");
        assert!(h.get_by_label("Keep: suggestion 3 to general").accesskit_node().is_focused() && asked(&mut h).is_empty());
        press(&mut h, "Delete: suggestion 3 to general");
        assert_eq!(asked(&mut h), [Command::Waiting { act: Act::Remove(3) }]);
        tell(&mut h, Update::WaitingFailed("Not now.".into()));

        press(&mut h, "Keep: suggestion 3 to general");

        // One that its service took back while it was open says so.
        press(&mut h, "Change or send later: suggestion 3 to general");
        tell(&mut h, Update::Suggestions(Vec::new()));
        assert!(h.query_by_label("That message does not wait any more.").is_some() && h.query_by_label("Send as you now").is_none());
        press(&mut h, "Done");
        assert!(h.query_by_label_contains("Suggested to you").is_none() && h.query_by_label("Waiting to be sent: 1").is_some());
        assert!(h.get_by_label("Message").accesskit_node().is_focused(), "the button that opened it is gone");
        press(&mut h, "Waiting to be sent: 1");
        tell(&mut h, Update::Suggestions(vec![suggested(4, "Fourth")]));
        press(&mut h, "Done");
        assert!(h.get_by_label("Waiting to be sent: 1").accesskit_node().is_focused(), "and that one is not");
    }
}
