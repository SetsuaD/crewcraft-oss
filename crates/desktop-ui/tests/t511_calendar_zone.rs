//! T511: the calendar in the person's own time zone, in the window: the week and its meetings, the start that the form
//! shows and takes, a meeting in the hour the clocks show twice, and when a guest link ends.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts, read_start};
use crewcraft_proto::guest::GuestLobby;
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::guest::GuestUpdate;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// 2027-11-07 07:00 UTC, a Sunday: the clocks here go from five hours behind UTC back to six.
const CHANGE: u64 = 1_825_570_800_000;
/// Monday of the week after, 00:00 here; and its Wednesday, 13:20.
const MONDAY: u64 = CHANGE + 23 * HOUR;
const NOW: u64 = MONDAY + 2 * DAY + 13 * HOUR + 20 * MINUTE;
const START: &str = "Start (your time, YYYY-MM-DD HH:MM)";

fn central() -> Clock {
    Clock { now_ms: || NOW, offset_seconds: |ms| if ms < CHANGE { -5 * 3600 } else { -6 * 3600 } }
}

fn meeting(start_ms: u64) -> Meeting {
    Meeting {
        id: 7,
        room: "plans".into(),
        version: 1,
        owner: "ana@example.org".into(),
        audience: Audience::Staff,
        start_ms,
        duration: 45,
        title: "Weekly review".into(),
        agenda: String::new(),
        state: MeetingState::Scheduled,
    }
}

/// The calendar of a window with `clock`, showing `from_ms`'s week with `meetings`.
fn calendar(clock: Option<Clock>, from_ms: u64, meetings: Vec<Meeting>) -> Harness<'static, Window> {
    let mut window = Window::new();
    if let Some(clock) = clock {
        window.set_clock(clock);
    }
    let mut h = Harness::builder()
        .with_size([1100.0, 760.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    h.run();
    press(&mut h, "Calendar");
    h.state_mut().apply(Update::Meetings { from_ms, to_ms: from_ms + 5 * DAY, now_ms: NOW, meetings, more: false });
    h.run();
    h
}

/// Press the button and return what the window asked for.
fn press(h: &mut Harness<'_, Window>, label: &str) -> Vec<Action> {
    h.state_mut().take_actions();
    h.get_by_label(label).click();
    h.run();
    h.state_mut().take_actions()
}

fn start(h: &Harness<'_, Window>, label: &str) -> String {
    h.get_by_label(label).value().unwrap()
}

/// Write `text` as the start and save: the start that is sent.
fn saved(h: &mut Harness<'_, Window>, text: Option<&str>) -> u64 {
    if let Some(text) = text {
        h.get_by_label(START).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, egui::Key::A);
        h.run();
        h.get_by_label(START).type_text(text);
        h.run();
    }
    let actions = press(h, "Save");
    let [Action::Room(Command::SaveMeeting { start_ms, .. })] = actions.as_slice() else { panic!("not one save: {actions:?}") };
    *start_ms
}

#[test]
fn the_week_and_its_meetings_are_in_the_persons_own_time() {
    // Late on Thursday here; Friday in UTC.
    let mut h = calendar(Some(central()), MONDAY, vec![meeting(MONDAY + 3 * DAY + 20 * HOUR)]);
    h.get_by_label("Week of 2027-11-08");
    h.get_by_label("2027-11-11 20:00, 45 min, in plans");
    press(&mut h, "Edit Weekly review");
    assert_eq!(start(&h, START), "2027-11-11 20:00");
    assert_eq!(saved(&mut h, Some("2027-11-12 07:30")), MONDAY + 4 * DAY + 7 * HOUR + 30 * MINUTE);

    // A meeting of today says its day too, unlike a message.
    let h = calendar(Some(central()), MONDAY, vec![meeting(NOW + HOUR)]);
    h.get_by_label("2027-11-10 14:20, 45 min, in plans");

    // A window that was given no clock says that it shows UTC.
    let mut h = calendar(None, MONDAY - 6 * HOUR, vec![meeting(NOW)]);
    h.get_by_label("Week of 2027-11-08 (times are UTC)");
    h.get_by_label("2027-11-10 19:20 UTC, 45 min, in plans");
    press(&mut h, "Edit Weekly review");
    assert_eq!(start(&h, "Start (UTC, YYYY-MM-DD HH:MM)"), "2027-11-10 19:20");
}

#[test]
fn a_new_meeting_begins_at_the_next_full_hour_here() {
    let mut h = calendar(Some(central()), MONDAY, Vec::new());
    press(&mut h, "Schedule a meeting");
    assert_eq!(start(&h, START), "2027-11-10 14:00");
    h.get_by_label("Title").type_text("Plan");
    h.run();
    h.get_by_label(START).click();
    h.run();
    h.get_by_label(START).type_text("x");
    h.run();
    assert!(press(&mut h, "Save").is_empty());
    h.get_by_label("Write the start as YYYY-MM-DD HH:MM, in your own time.");

    // Five and a half hours ahead of UTC it is 00:50.
    let india = Clock { offset_seconds: |_| 5 * 3600 + 1800, ..central() };
    let mut h = calendar(Some(india), MONDAY, Vec::new());
    press(&mut h, "Schedule a meeting");
    assert_eq!(start(&h, START), "2027-11-11 01:00");
}

#[test]
fn an_edit_moves_no_meeting_in_the_hour_the_clocks_show_twice() {
    let clock = Some(central());
    // 01:30 comes twice that Sunday, an hour apart.
    for at in [CHANGE - 30 * MINUTE, CHANGE + 30 * MINUTE] {
        let mut h = calendar(clock, MONDAY - 7 * DAY - HOUR, vec![meeting(at)]);
        press(&mut h, "Edit Weekly review");
        assert_eq!(start(&h, START), "2027-11-07 01:30");
        assert_eq!(saved(&mut h, None), at);
    }
    // On both sides of the change, what is written is read by the zone then.
    assert_eq!(read_start(clock, "2027-11-06 09:00"), Some(CHANGE - 17 * HOUR));
    assert_eq!(read_start(clock, " 2027-11-08 09:00 "), Some(CHANGE + 32 * HOUR));
    assert_eq!(read_start(None, "2027-11-07 07:00"), Some(CHANGE));
    assert_eq!(read_start(clock, "2027-13-08 09:00"), None);
}

#[test]
fn a_guest_link_ends_at_a_time_here() {
    let guests = Meeting { audience: Audience::Guests, ..meeting(NOW + HOUR) };
    let mut h = calendar(Some(central()), MONDAY, vec![guests]);
    h.state_mut().apply(Update::GuestLobby(GuestUpdate::Available(true)));
    h.run();
    press(&mut h, "Lobby Weekly review");
    let lobby = GuestLobby { meeting: 7, revision: 1, expires_ms: NOW + DAY, lobby: true, closed: false, entries: Vec::new() };
    h.state_mut().apply(Update::GuestLobby(GuestUpdate::Snapshot { room: "plans".into(), lobby, code: None }));
    h.run();
    h.get_by_label("Link expires 2027-11-11 13:20");
}
