//! T487 in the window: a message is handed to the server to send later, with its files, quote and mark, and leaves the message box
//! only once the server has it; and the ones that wait are listed, changed, sent now and taken back, by keyboard too.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::later::{Act, Draft, Stopped, Waiting};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::later::read_time;
use crewcraft_desktop_ui::{Action, Clock, FileChip, Update, Window, fonts};
use crewcraft_proto::importance::Importance;
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const HOUR: u64 = 3_600_000;
/// Friday, 2027-01-15, 08:00 UTC: 02:00 where the clock is.
const NOW: u64 = 1_800_000_000_000;
const CLOCK: Clock = Clock { now_ms: || NOW, offset_seconds: |_| -6 * 3600 };
/// 08:00 there the next day, a Saturday, and on Monday.
const TOMORROW: u64 = NOW + 30 * HOUR;
const MONDAY: u64 = TOMORROW + 48 * HOUR;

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
        Update::MarksOffered(true),
        Update::QuotesOffered(true),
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
        Action::Room(command @ (Command::SendLater { .. } | Command::Waiting { .. })) => Some(command),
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

fn waiting(number: u64, at_ms: u64, text: &str) -> Waiting {
    Waiting { number, room: "general".into(), at_ms, importance: None, quoting: false, files: 0, stopped: None, text: text.into(), again: None }
}

#[test]
fn a_time_is_read_in_the_persons_time_zone() {
    assert_eq!(read_time(CLOCK, " 2027-01-16 08:00 "), Ok(TOMORROW));
    assert!(read_time(CLOCK, "2027-01-15 02:00").unwrap_err().contains("has passed"));
    assert!(read_time(CLOCK, "2028-01-15 02:00").is_ok() && read_time(CLOCK, "2028-02-15 02:00").unwrap_err().contains("year"));
    for text in ["", "08:00", "2027-02-30 08:00", "2027-01-16 25:00", "2027-01-16", "999999999-01-01 00:00"] {
        assert!(read_time(CLOCK, text).unwrap_err().contains("2027-01-15 03:00"), "{text}");
    }
}

#[test]
fn a_message_is_handed_in_whole() {
    for size in [[1100.0, 800.0], [390.0, 760.0]] {
        let mut h = window(size);
        assert!(h.get_by_label("Send later").accesskit_node().is_disabled(), "nothing is written");
        press(&mut h, "Who comes?");
        press(&mut h, "Quote");
        write(&mut h, "Message", "I do");
        let file = [7; 16];
        tell(&mut h, Update::Uploaded { room: "general".into(), file: FileChip { file, name: "map.png".into(), size: 9 } });
        press(&mut h, "Importance");
        press(&mut h, "Important");
        let button = h.get_by_label("Send later");
        if size[0] < 600.0 {
            assert!(button.rect().height() >= 44.0);
        }
        button.focus();
        h.run();
        key(&mut h, Key::Enter);
        let when = h.get_by_label("When, in your time zone");
        assert!(when.accesskit_node().is_focused());
        assert_eq!(when.accesskit_node().value().unwrap(), "2027-01-16 08:00");
        press(&mut h, "Monday at 08:00");
        let draft = |at_ms| Draft {
            room: "general".into(),
            at_ms,
            importance: Some(Importance::Important),
            quoted: Some(1),
            text: "I do".into(),
            files: vec![file],
        };
        press(&mut h, "Send at that time");
        press(&mut h, "Send at that time");
        assert_eq!(asked(&mut h), [Command::SendLater { draft: draft(MONDAY) }], "once");
        key(&mut h, Key::Escape);
        assert!(h.query_by_label("Send at that time").is_some(), "the answer closes it");
        // It says why not, and everything is still there.
        tell(&mut h, Update::KeptForLater(Err("Not now.".into())));
        assert!(h.query_by_label("Not now.").is_some());
        press(&mut h, "Tomorrow at 08:00");
        h.get_by_label("When, in your time zone").focus();
        h.run();
        key(&mut h, Key::Enter);
        assert_eq!(asked(&mut h), [Command::SendLater { draft: draft(TOMORROW) }]);
        assert!(h.query_all_by_label_contains("map.png").next().is_some());
        tell(&mut h, Update::KeptForLater(Ok(())));
        assert!(h.query_by_label("Send at that time").is_none() && h.query_all_by_label_contains("map.png").next().is_none());
        let message = h.get_by_label("Message");
        assert!(message.accesskit_node().is_focused() && message.accesskit_node().value().unwrap_or_default().is_empty());
        assert_eq!(h.state().announcement(), Some("The message will be sent 2027-01-16 08:00."));
        // The next message starts plain.
        write(&mut h, "Message", "Next");
        press(&mut h, "Send later");
        press(&mut h, "Send at that time");
        let plain = Draft { importance: None, quoted: None, text: "Next".into(), files: Vec::new(), ..draft(TOMORROW) };
        assert_eq!(asked(&mut h), [Command::SendLater { draft: plain }]);
    }
}

#[test]
fn esc_leaves_the_message_where_it_was() {
    let mut h = window([1100.0, 800.0]);
    write(&mut h, "Message", "Hello");
    press(&mut h, "Send later");
    write(&mut h, "When, in your time zone", "x");
    press(&mut h, "Send at that time");
    assert!(asked(&mut h).is_empty() && h.query_by_label_contains("like this: 2027-01-15 03:00").is_some());
    key(&mut h, Key::Escape);
    assert!(h.query_by_label("Send at that time").is_none() && h.get_by_label("Send later").accesskit_node().is_focused());
    assert_eq!(h.get_by_label("Message").accesskit_node().value().unwrap(), "Hello");
    tell(&mut h, Update::LaterOffered(false));
    assert!(h.query_by_label("Send later").is_none());
}

#[test]
fn what_waits_is_changed_sent_or_deleted() {
    for size in [[1100.0, 800.0], [390.0, 760.0]] {
        let mut h = window(size);
        assert!(h.query_by_label_contains("Waiting to be sent").is_none());
        let stopped = Waiting { stopped: Some(Stopped::Files), files: 2, quoting: true, ..waiting(2, NOW - HOUR, "Second") };
        tell(&mut h, Update::Waiting(vec![stopped, waiting(1, TOMORROW, "First")]));
        assert_eq!(h.state().announcement(), Some("A message of yours could not be sent at its time."));
        press(&mut h, "Waiting to be sent: 2, could not be sent: 1");
        assert!(h.get_by_label("Done").accesskit_node().is_focused());
        assert!(h.query_by_label_contains("a file of it is gone").is_some() && h.query_by_label("quotes a message, 2 files").is_some());

        // A new time is offered for one whose time has passed.
        press(&mut h, "Change: message 2 to general");
        let when = h.get_by_label("When, in your time zone");
        assert!(when.accesskit_node().is_focused());
        assert_eq!(when.accesskit_node().value().unwrap(), "2027-01-15 03:00");
        write(&mut h, "What it says", "!");
        press(&mut h, "Tomorrow at 08:00");
        press(&mut h, "Save the change");
        assert!(
            matches!(asked(&mut h).as_slice(), [Command::Waiting { act: Act::Change { number: 2, at_ms: TOMORROW, text } }] if text.contains('!'))
        );
        tell(&mut h, Update::WaitingFailed("Not now.".into()));
        assert!(h.query_by_label("Not now.").is_some() && h.query_by_label("Save the change").is_some(), "what was typed is still there");
        press(&mut h, "Save the change");
        asked(&mut h);
        tell(&mut h, Update::Waiting(vec![waiting(1, TOMORROW, "First"), waiting(2, TOMORROW, "Second!")]));
        assert!(h.query_by_label("The message is changed.").is_some() && h.query_by_label("Save the change").is_none());
        key(&mut h, Key::Escape);
        press(&mut h, "Waiting to be sent: 2");

        // Asked first; Esc takes that back before it closes the dialog.
        press(&mut h, "Delete: message 1 to general");
        assert!(h.get_by_label("Keep: message 1 to general").accesskit_node().is_focused());
        key(&mut h, Key::Escape);
        assert!(h.get_by_label("Delete: message 1 to general").accesskit_node().is_focused() && asked(&mut h).is_empty());
        press(&mut h, "Delete: message 1 to general");
        press(&mut h, "Delete: message 1 to general");
        assert_eq!(asked(&mut h), [Command::Waiting { act: Act::Remove(1) }]);
        tell(&mut h, Update::Waiting(vec![waiting(2, TOMORROW, "Second!")]));
        assert!(h.query_by_label("The message is deleted.").is_some() && h.query_by_label("First").is_none());

        // One that was sent while it was being changed says so.
        press(&mut h, "Change: message 2 to general");
        tell(&mut h, Update::Waiting(vec![waiting(3, TOMORROW, "Third")]));
        assert!(h.query_by_label("That message does not wait any more.").is_some() && h.query_by_label("Save the change").is_none());
        press(&mut h, "Send now: message 3 to general");
        assert_eq!(asked(&mut h), [Command::Waiting { act: Act::Change { number: 3, at_ms: 0, text: "Third".into() } }]);
        tell(&mut h, Update::Waiting(Vec::new()));
        assert!(h.query_by_label("No message waits to be sent.").is_some());
        press(&mut h, "Done");
        assert!(h.query_by_label("Messages waiting to be sent").is_none() && h.query_by_label_contains("Waiting to be sent").is_none());
        assert!(h.get_by_label("Message").accesskit_node().is_focused());
    }
}
