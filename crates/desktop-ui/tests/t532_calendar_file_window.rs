//! T532: a meeting in the window's calendar can be saved as a file for the person's own calendar, while it is still to come.
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const ROOM: &str = "general";
/// Monday 2026-11-23 00:00 UTC, and Thursday of that week at 12:20 UTC.
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = 1_795_695_600_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    let details = [(ROOM.to_owned(), ("General".to_owned(), String::new()))].into();
    h.state_mut().apply(Update::RoomDetails { offered: true, details });
    h.run();
    h.state_mut().take_actions();
    h
}

fn listed(id: u64, version: u64, title: &str, state: MeetingState) -> Meeting {
    Meeting {
        id,
        room: ROOM.into(),
        version,
        owner: ME.into(),
        audience: Audience::Staff,
        start_ms: MONDAY + 3 * DAY + 15 * 60 * 60 * 1000,
        duration: 45,
        title: title.into(),
        agenda: String::new(),
        state,
    }
}

fn week(meetings: Vec<Meeting>) -> Update {
    Update::Meetings { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY, now_ms: NOW, meetings, more: false }
}

/// Open the Calendar from the app bar and give it this week with `meetings`.
fn calendar(meetings: Vec<Meeting>) -> Harness<'static, Window> {
    let mut h = window([1100.0, 760.0]);
    h.get_by_label("Calendar").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::ListMeetings { weeks: 0 })]);
    h.state_mut().apply(week(meetings));
    h.run();
    h
}

#[test]
fn a_meeting_that_is_to_come_can_be_saved_as_a_calendar_file() {
    let soon = listed(7, 1, "Weekly review", MeetingState::Scheduled);
    let now = listed(8, 1, "Stand-up", MeetingState::InProgress);
    let held = listed(9, 1, "Kick-off", MeetingState::Held);
    let cancelled = listed(10, 1, "Party", MeetingState::Cancelled);
    let mut h = calendar(vec![soon.clone(), now.clone(), held, cancelled]);
    assert!(h.query_by_label("Save Kick-off as a calendar file").is_none() && h.query_by_label("Save Party as a calendar file").is_none());
    for meeting in [soon, now] {
        h.get_by_label(&format!("Save {} as a calendar file", meeting.title)).click();
        h.run();
        let wanted = Command::MeetingFile { meeting, place: "General".into(), to: None };
        assert_eq!(h.state_mut().take_actions(), vec![Action::Room(wanted)], "with the room's name as the person sees it");
    }
}
