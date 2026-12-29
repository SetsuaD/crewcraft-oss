//! T518: whoever may let guests in gets a system notification when one waits. Choosing it opens the lobby, and it goes when
//! they look at the lobby or nobody waits any more.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::RoomSettings;
use crewcraft_desktop_ui::quiet::QuietTimes;
use crewcraft_desktop_ui::{Action, Clock, Notification, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::guest::{GuestCommand, GuestUpdate};
use egui::{Key, UserAttentionType, ViewportCommand, ViewportId};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const STAFF: &str = "staff@example.org";
const ROOM: &str = "planning";
const HOUR: u64 = 60 * 60 * 1_000;
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = MONDAY + 50 * HOUR;

type Harnessed = Harness<'static, Window>;

/// Staff in two rooms, whose window does not have the keyboard. Nobody waits in either.
fn window() -> Harnessed {
    let mut h = Harness::builder()
        .with_size([1100.0, 760.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    sign_in(&mut h);
    focus(&mut h, false);
    waiting(&mut h, ROOM, 0);
    waiting(&mut h, "general", 0);
    h
}

fn sign_in(h: &mut Harnessed) {
    h.state_mut().apply(Update::SignedIn { email: STAFF.into(), rooms: vec!["general".into(), ROOM.into()] });
    h.state_mut().apply(Update::GuestLobby(GuestUpdate::Available(true)));
    h.run();
}

fn focus(h: &mut Harnessed, focused: bool) {
    h.input_mut().focused = focused;
    h.run();
}

fn tell(h: &mut Harnessed, update: GuestUpdate) {
    h.state_mut().apply(Update::GuestLobby(update));
    h.run();
}

fn waiting(h: &mut Harnessed, room: &str, waiting: u32) {
    tell(h, GuestUpdate::Waiting { room: room.into(), waiting, notify: waiting > 0 });
}

fn meeting(id: u64, room: &str, audience: Audience, state: MeetingState, start_ms: u64) -> Meeting {
    let (title, agenda) = (format!("Meeting {id}"), String::new());
    Meeting { id, room: room.into(), version: 1, owner: STAFF.into(), audience, start_ms, duration: 30, title, agenda, state }
}

/// The meetings of the week that has `now_ms` in it or not.
fn week(h: &mut Harnessed, from_ms: u64) {
    let guests = |id, state, start| meeting(id, ROOM, Audience::Guests, state, start);
    let meetings = vec![
        guests(1, MeetingState::Scheduled, NOW - 24 * HOUR),
        guests(2, MeetingState::Cancelled, NOW),
        meeting(3, ROOM, Audience::Staff, MeetingState::InProgress, NOW),
        meeting(4, "general", Audience::Guests, MeetingState::Scheduled, NOW),
        guests(5, MeetingState::Scheduled, NOW + HOUR),
        guests(6, MeetingState::Scheduled, NOW + 5 * HOUR),
    ];
    h.state_mut().apply(Update::Meetings { from_ms, to_ms: from_ms + 7 * 24 * HOUR, now_ms: NOW, meetings, more: false });
    h.run();
}

/// What the system was asked: the title and the words of what to show, or `None` for a notification that goes.
fn asked(h: &mut Harnessed) -> Vec<Option<(String, String)>> {
    let asks = h.state_mut().take_notifications().into_iter();
    asks.map(|ask| match ask {
        Notification::Show { title, body, .. } => Some((title, body)),
        Notification::Clear { .. } => None,
    })
    .collect()
}

fn key(h: &mut Harnessed) -> String {
    let [Notification::Show { room, .. }] = &h.state_mut().take_notifications()[..] else { panic!("no notification") };
    room.clone()
}

fn commands(h: &mut Harnessed) -> Vec<Command> {
    let command = |action| if let Action::Room(command) = action { Some(command) } else { None };
    h.state_mut().take_actions().into_iter().filter_map(command).collect()
}

#[test]
fn a_waiting_guest_is_notified_until_nobody_waits() {
    let mut h = window();
    assert_eq!(asked(&mut h), []);
    let wait = GuestUpdate::Waiting { room: ROOM.into(), waiting: 1, notify: true };
    h.state_mut().apply(Update::GuestLobby(wait));
    h.step();
    let flash = ViewportCommand::RequestUserAttention(UserAttentionType::Informational);
    assert!(h.output().viewport_output[&ViewportId::ROOT].commands.contains(&flash), "the taskbar entry asks for attention");
    h.run();
    let wanted = (ROOM.to_owned(), "A guest is waiting to be let in.".to_owned());
    assert_eq!(asked(&mut h), [Some(wanted.clone())]);
    waiting(&mut h, ROOM, 2);
    assert_eq!(asked(&mut h), [Some(wanted.clone())], "another one");
    waiting(&mut h, ROOM, 1);
    assert_eq!(asked(&mut h), [], "one still waits");
    // Somebody else let the guest in.
    waiting(&mut h, ROOM, 0);
    assert_eq!(asked(&mut h), [None]);

    // The messages of the room have their own: looking at them is no look at the lobby.
    waiting(&mut h, ROOM, 1);
    assert!(h.state_mut().open_notified(ROOM));
    focus(&mut h, true);
    assert_eq!(asked(&mut h), [Some(wanted)]);
    // The link is closed.
    tell(&mut h, GuestUpdate::ClearRoom { room: ROOM.into() });
    assert_eq!(asked(&mut h), [None]);
}

#[test]
fn a_muted_room_and_whoever_may_let_nobody_in_have_none() {
    let muted = RoomSettings { muted: true, ..RoomSettings::default() };
    let mut h = window();
    waiting(&mut h, ROOM, 1);
    waiting(&mut h, "general", 1);
    let up = key_of(&mut h, "general");
    h.state_mut().apply(Update::RoomSettings { room: ROOM.into(), settings: muted });
    h.run();
    assert_eq!(asked(&mut h), [None]);
    waiting(&mut h, ROOM, 2);
    assert_eq!(asked(&mut h), []);
    // After a cut connection the guest still waits, and so does the notification.
    sign_in(&mut h);
    assert_eq!(asked(&mut h), []);
    tell(&mut h, GuestUpdate::Available(false));
    assert_eq!(asked(&mut h), [None]);
    assert!(!h.state_mut().open_notified(&up));
    h.state_mut().apply(Update::SignedOut);
    assert!(!h.state_mut().open_notified(&up), "signed out");
}

fn key_of(h: &mut Harnessed, title: &str) -> String {
    let asks = h.state_mut().take_notifications().into_iter();
    let mut keys = asks.filter_map(|ask| if let Notification::Show { room, title: of, .. } = ask { (of == title).then_some(room) } else { None });
    keys.next().unwrap()
}

#[test]
fn it_opens_the_lobby_of_the_meeting_the_guest_waits_for() {
    let mut h = window();
    waiting(&mut h, ROOM, 1);
    let up = key(&mut h);
    // The calendar shows another week.
    h.get_by_label("Calendar").click();
    h.run();
    h.get_by_label("Next week").click();
    h.run();
    commands(&mut h);
    focus(&mut h, true);
    assert!(h.state_mut().open_notified(&up));
    assert_eq!(commands(&mut h), [Command::ListMeetings { weeks: 0 }]);
    // The answer for that other week was still on its way.
    week(&mut h, MONDAY + 7 * 24 * HOUR);
    assert_eq!(commands(&mut h), []);
    assert_eq!(asked(&mut h), [], "she does not see the lobby yet");
    week(&mut h, MONDAY);
    assert_eq!(commands(&mut h), [Command::GuestLobby(GuestCommand::Open { room: ROOM.into(), meeting: 5 })], "the closest one with guests");
    assert_eq!(asked(&mut h), [None]);
    // In front of her the next guest needs no notification, and behind another program one does.
    waiting(&mut h, ROOM, 2);
    assert_eq!(asked(&mut h), []);
    waiting(&mut h, "general", 1);
    assert_eq!(asked(&mut h).len(), 1, "that is another lobby");
    focus(&mut h, false);
    waiting(&mut h, ROOM, 3);
    assert!(h.state_mut().open_notified(&up));
    assert_eq!(commands(&mut h), [], "it is open already");
    assert_eq!(asked(&mut h).len(), 1);

    // Reading the week again later opens nothing.
    focus(&mut h, true);
    h.key_press(Key::Escape);
    h.run();
    assert!(h.get_by_label("Lobby Meeting 5").accesskit_node().is_focused());
    commands(&mut h);
    week(&mut h, MONDAY);
    assert_eq!(commands(&mut h), []);
}

#[test]
fn a_meeting_that_is_being_written_stays() {
    let mut h = window();
    waiting(&mut h, ROOM, 1);
    let up = key(&mut h);
    h.get_by_label("Calendar").click();
    h.run();
    h.get_by_label("Schedule a meeting").click();
    h.run();
    commands(&mut h);
    assert!(h.state_mut().open_notified(&up));
    h.run();
    week(&mut h, MONDAY);
    assert_eq!(commands(&mut h), []);
    h.get_by_label("Save");
}

#[test]
fn what_she_does_before_the_meetings_are_read_counts() {
    for pressed in ["Close calendar", "Schedule a meeting", "Lobby Meeting 6"] {
        let mut h = window();
        waiting(&mut h, ROOM, 1);
        let up = key(&mut h);
        h.get_by_label("Calendar").click();
        h.run();
        week(&mut h, MONDAY);
        assert!(h.state_mut().open_notified(&up));
        h.run();
        h.get_by_label(pressed).click();
        h.run();
        commands(&mut h);
        week(&mut h, MONDAY);
        assert_eq!(commands(&mut h), [], "{pressed}");
    }
}

#[test]
fn a_question_that_was_open_is_not_there_afterwards() {
    let mut h = window();
    waiting(&mut h, ROOM, 1);
    let up = key(&mut h);
    h.get_by_label("Calendar").click();
    h.run();
    week(&mut h, MONDAY);
    h.get_by_label("Cancel Meeting 6").click();
    h.run();
    h.get_by_label("Keep the meeting");
    assert!(h.state_mut().open_notified(&up));
    week(&mut h, MONDAY);
    h.key_press(Key::Escape);
    h.run();
    h.get_by_label("Lobby Meeting 5");
    assert!(h.query_by_label("Keep the meeting").is_none());
}

#[test]
fn it_is_quiet_when_she_asked_for_that() {
    let mut h = window();
    h.state_mut().set_clock(Clock { now_ms: || 1_000_000, offset_seconds: |_| 0 });
    h.state_mut().set_quiet_times(QuietTimes { paused_until: 4_000_000, ..Default::default() });
    h.run();
    waiting(&mut h, ROOM, 1);
    assert_eq!(asked(&mut h), []);
    h.get_by_label_contains("1 waiting");
}
