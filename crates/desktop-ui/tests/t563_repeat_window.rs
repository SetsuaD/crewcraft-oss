//! T563 in the window: how often a message is sent and until when is chosen by keyboard too; the times are right when the clocks
//! change and in short months; and the list says what is still to come.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::later::{Act, Again, Every, Waiting};
use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::later::{read_time, repeat};
use crewcraft_desktop_ui::{Action, Clock, FileChip, Update, Window, fonts, utc_time};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ANA: &str = "ana@example.org";
const HOUR: u64 = 3_600_000;
/// Friday, 2027-01-15, 08:00 UTC: 02:00 where the clock is.
const NOW: u64 = 1_800_000_000_000;
/// 2027-03-14, 08:00 UTC: the clocks go forward there.
const SPRING: u64 = NOW + 58 * 24 * HOUR;
const CLOCK: Clock = Clock { now_ms: || NOW, offset_seconds: |ms| if ms < SPRING { -6 * 3600 } else { -5 * 3600 } };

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
        Update::RepeatsOffered(true),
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
        Action::Room(command @ (Command::SendLater { .. } | Command::SendRepeatedly { .. } | Command::Waiting { .. })) => Some(command),
        _ => None,
    };
    h.state_mut().take_actions().into_iter().filter_map(of).collect()
}

/// The times of `every` after the one written as `first`, in UTC.
fn times(first: &str, every: Every, last_day: &str) -> Result<Vec<String>, String> {
    let repeat = repeat(CLOCK, read_time(CLOCK, first)?, every, last_day)?;
    assert_eq!(repeat.every, every);
    Ok(repeat.times.into_iter().map(|at_ms| utc_time(at_ms)[..16].to_owned()).collect())
}

#[test]
fn the_times_follow_the_persons_calendar_and_clock() {
    // Always at 8 there, also once the clocks went forward.
    let weekly = times("2027-03-01 08:00", Every::Week, "2027-03-22").unwrap();
    assert_eq!(weekly, ["2027-03-08 14:00", "2027-03-15 13:00", "2027-03-22 13:00"]);
    assert_eq!(times("2027-03-01 08:00", Every::TwoWeeks, "2027-03-28").unwrap(), ["2027-03-15 13:00"]);
    let monthly = times("2027-01-31 08:00", Every::Month, "2027-04-30").unwrap();
    assert_eq!(monthly, ["2027-02-28 14:00", "2027-03-31 13:00", "2027-04-30 13:00"]);
    let weekdays = times("2027-01-21 08:00", Every::Weekday, "2027-01-26").unwrap();
    assert_eq!(weekdays, ["2027-01-22 14:00", "2027-01-25 14:00", "2027-01-26 14:00"], "not at the weekend");
    assert!(times("2027-01-23 08:00", Every::Weekday, "2027-01-26").unwrap_err().contains("weekend"));
    assert!(times("2027-01-21 08:00", Every::Week, "2027-01-27").unwrap_err().contains("later"));
    assert!(times("2027-01-21 08:00", Every::Week, "soon").unwrap_err().contains("like this"));
    // No longer than a message can wait, however far away the last day is.
    let far = repeat(CLOCK, NOW + 9 * HOUR, Every::Day, "2999-01-01").unwrap().times;
    assert!(far.last().unwrap() - NOW <= crewcraft_client_core::later::MAX_AHEAD_MS && far.len() > 360);
}

#[test]
fn it_is_chosen_with_the_time() {
    for size in [[1100.0, 800.0], [390.0, 760.0]] {
        let mut h = window(size);
        h.get_by_label("Message").focus();
        h.run();
        h.get_by_label("Message").type_text("Stand-up");
        h.run();
        press(&mut h, "Send later");
        assert!(h.query_by_label("Last day").is_none());
        press(&mut h, "Every weekday");
        press(&mut h, "Send at that time");
        assert!(asked(&mut h).is_empty() && h.query_by_label_contains("on a weekend").is_some(), "tomorrow is a Saturday");
        press(&mut h, "Every week");
        if size[0] < 600.0 {
            assert!(h.get_by_label("Every week").rect().height() >= 44.0);
        }
        press(&mut h, "Monday at 08:00");
        h.get_by_label("Last day").focus();
        h.run();
        h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::A);
        h.run();
        h.get_by_label("Last day").type_text("2027-02-08");
        h.run();
        assert!(h.query_by_label_contains("It is sent 4 times, the last").is_some());
        key(&mut h, Key::Enter);
        let sent = asked(&mut h);
        let [Command::SendRepeatedly { draft, repeat }] = sent.as_slice() else { panic!("{sent:?}") };
        assert_eq!((draft.text.as_str(), repeat.every, repeat.times.len()), ("Stand-up", Every::Week, 3));
        assert_eq!(draft.at_ms, read_time(CLOCK, "2027-01-18 08:00").unwrap());
        tell(&mut h, Update::KeptForLater(Ok(())));
        assert_eq!(h.state().announcement(), Some("The message will be sent 4 times, first 2027-01-18 08:00."));
    }
}

#[test]
fn a_message_with_a_file_is_sent_once() {
    let mut h = window([1100.0, 800.0]);
    tell(&mut h, Update::Uploaded { room: "general".into(), file: FileChip { file: [7; 16], name: "map.png".into(), size: 9 } });
    press(&mut h, "Send later");
    assert!(h.get_by_label("Every week").accesskit_node().is_disabled());
    assert!(h.query_by_label_contains("with a file or a quote is sent once").is_some());
    press(&mut h, "Send at that time");
    assert!(matches!(asked(&mut h).as_slice(), [Command::SendLater { .. }]));
    // A server that cannot do it is not asked for it.
    let mut h = window([1100.0, 800.0]);
    tell(&mut h, Update::RepeatsOffered(false));
    h.get_by_label("Message").focus();
    h.run();
    h.get_by_label("Message").type_text("Once");
    h.run();
    press(&mut h, "Send later");
    assert!(h.query_by_label("Every week").is_none() && h.query_by_label("Send at that time").is_some());
}

#[test]
fn the_list_says_what_is_still_to_come() {
    let mut h = window([1100.0, 800.0]);
    let again = Some(Again { every: Every::Week, times: 3, last_ms: NOW + 500 * HOUR });
    let text = "Stand-up".to_owned();
    let one =
        Waiting { number: 1, room: "general".into(), at_ms: NOW + HOUR, importance: None, quoting: false, files: 0, stopped: None, text, again };
    tell(&mut h, Update::Waiting(vec![one.clone()]));
    press(&mut h, "Waiting to be sent: 1");
    assert!(h.query_by_label_contains("Every week after that: 3 more times, the last").is_some());
    press(&mut h, "Delete: message 1 to general");
    assert!(h.query_by_label("Delete this message? It is not sent again then.").is_some());
    press(&mut h, "Keep: message 1 to general");
    press(&mut h, "Send now: message 1 to general");
    assert!(matches!(asked(&mut h).as_slice(), [Command::Waiting { act: Act::Change { number: 1, at_ms: 0, .. } }]));
    let last = Again { every: Every::Week, times: 1, last_ms: NOW + 500 * HOUR };
    tell(&mut h, Update::Waiting(vec![Waiting { again: Some(last), ..one }]));
    assert!(h.query_by_label_contains("in place of its next time").is_some() && h.query_by_label_contains("1 more time, the last").is_some());
}
