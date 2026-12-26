//! T439: when a message was sent, in the window: in the person's own time zone, without the date when it was today, in a
//! room, an archive and Activity; and in UTC, saying so, in a window that was given no clock.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::{Clock, Update, Window, fonts, shown_time};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const HOUR: u64 = 3_600_000;
/// 2024-03-10 14:07 UTC. The test's zone, six hours behind UTC, went to summer time (five hours) at 08:00 UTC that day.
const NOW: u64 = 1_710_079_620_000;
const CHANGE: u64 = 1_710_057_600_000;

fn central() -> Clock {
    Clock { now_ms: || NOW, offset_seconds: |ms| if ms < CHANGE { -6 * 3600 } else { -5 * 3600 } }
}

#[test]
fn a_time_is_local_and_dated_only_on_another_day() {
    let clock = Some(central());
    assert_eq!(shown_time(clock, NOW), "09:07");
    // Before the change that morning, by winter time; still today.
    assert_eq!(shown_time(clock, CHANGE - HOUR), "01:00");
    // Late in the evening here, already the next day in UTC.
    assert_eq!(shown_time(clock, NOW - 9 * HOUR), "2024-03-09 23:07");
    assert_eq!(shown_time(clock, NOW + 24 * HOUR), "2024-03-11 09:07");
    // In the evening, when UTC is a day ahead, today is still the day here.
    let evening = Some(Clock { now_ms: || NOW + 13 * HOUR, ..central() });
    assert_eq!(shown_time(evening, NOW), "09:07");
    assert_eq!(shown_time(evening, NOW + 12 * HOUR), "21:07");
    assert_eq!(shown_time(None, NOW), "2024-03-10 14:07 UTC");
    // Times at the ends of what a number holds are shown somehow, not a crash.
    for ms in [0, u64::MAX] {
        assert!(!shown_time(clock, ms).is_empty());
    }
}

fn window(clock: Option<Clock>, size: [f32; 2]) -> Harness<'static, Window> {
    let mut state = Window::new();
    if let Some(clock) = clock {
        state.set_clock(clock);
    }
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), state);
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into(), "old-team".into()] });
    let line = |cursor, author: &str, html: &str| Shown::Line(Line { cursor, author: author.into(), html: html.into(), edited: false });
    let shown = vec![line(1, "bo@example.org", "yesterday's plan"), line(2, "ana@example.org", "on my way")];
    h.state_mut().apply(Update::Snapshot { room: "general".into(), shown });
    h.state_mut().apply(Update::Times { room: "general".into(), times: vec![(1, NOW - 9 * HOUR), (2, NOW)] });
    h.state_mut().apply(Update::Archive { room: "old-team".into(), times: vec![(4, NOW - 48 * HOUR)] });
    h.state_mut().apply(Update::Snapshot { room: "old-team".into(), shown: vec![line(4, "bo@example.org", "an old one")] });
    h.run();
    h
}

#[test]
fn every_message_says_when_it_was_sent() {
    for size in [[1100.0, 700.0], [390.0, 844.0]] {
        let mut h = window(Some(central()), size);
        // A phone shows the room list first.
        if size[0] < 500.0 {
            h.get_by_label("general").click();
            h.run();
        }
        let (message, time) = (h.get_by_label("on my way").rect(), h.get_by_label("09:07").rect());
        assert!(time.top() >= message.top(), "the time belongs under its message");
        h.get_by_label("2024-03-09 23:07");
    }
    let mut h = window(Some(central()), [1100.0, 700.0]);
    h.get_by_label("old-team").click();
    h.run();
    h.get_by_label("2024-03-08 08:07");
}

#[test]
fn a_window_without_a_clock_says_utc() {
    let h = window(None, [1100.0, 700.0]);
    h.get_by_label("2024-03-10 14:07 UTC");
}
