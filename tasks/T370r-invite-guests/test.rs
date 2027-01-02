//! T370r: staff invite guests from the lobby, right after they scheduled the meeting, through the real window's accessibility
//! tree.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::guest::{GuestCode, GuestLobby, GuestMeetingDraft};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use crewcraft_ui_model::guest::{GuestCommand, GuestUpdate, Invitation, Person};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const STAFF: &str = "staff@example.org";
const ROOM: &str = "planning";
const MEETING: u64 = 7;
const DAY: u64 = 24 * 60 * 60 * 1_000;
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = MONDAY + 2 * DAY;
const LINK: &str = "https://meet.example.org/m/AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_ABCDE#ABCDABCDABCDABCDABCDABCD";

fn window() -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([1100.0, 760.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: STAFF.into(), rooms: vec!["general".into(), ROOM.into()] });
    h.run();
    h.state_mut().take_actions();
    h
}

fn update(h: &mut Harness<'_, Window>, update: GuestUpdate) {
    h.state_mut().apply(Update::GuestLobby(update));
    h.run();
}

fn click(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn calendar() -> Harness<'static, Window> {
    let mut h = window();
    update(&mut h, GuestUpdate::Available(true));
    click(&mut h, "Calendar");
    h.state_mut().take_actions();
    h.state_mut().apply(Update::Meetings { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY, now_ms: NOW, meetings: Vec::new(), more: false });
    h.run();
    h
}

fn submit_guest_meeting(h: &mut Harness<'_, Window>) -> GuestMeetingDraft {
    click(h, "Schedule guest meeting");
    click(h, "Title");
    h.get_by_label("Title").type_text("External review");
    h.run();
    click(h, "Host name");
    h.get_by_label("Host name").type_text("Host");
    h.run();
    click(h, "Save");
    let actions = h.state_mut().take_actions();
    let [Action::Room(Command::GuestLobby(GuestCommand::Create(draft)))] = actions.as_slice() else {
        panic!("expected one guest meeting creation: {actions:?}");
    };
    draft.clone()
}

fn lobby(revision: u64, closed: bool) -> GuestLobby {
    GuestLobby { meeting: MEETING, revision, expires_ms: NOW + DAY, lobby: true, closed, entries: Vec::new() }
}

fn invitation(meeting: u64) -> GuestUpdate {
    let meeting = Meeting {
        id: meeting,
        room: ROOM.into(),
        version: 1,
        owner: STAFF.into(),
        audience: Audience::Guests,
        start_ms: NOW + DAY,
        duration: 30,
        title: "External review".into(),
        agenda: "private".into(),
        state: MeetingState::Scheduled,
    };
    let organizer = Person { name: "Host".into(), email: STAFF.into() };
    let (guests, message, uid_domain) = (Vec::new(), String::new(), "chat.example.org".into());
    GuestUpdate::Link(Box::new(Invitation { meeting, uid_domain, organizer, guests, message, link: LINK.into(), stamp_ms: NOW, offset_seconds: 0 }))
}

/// The lobby of a meeting that was just scheduled, on a server guests can reach.
fn scheduled() -> (Harness<'static, Window>, String) {
    let mut h = calendar();
    let draft = submit_guest_meeting(&mut h);
    let code = Some(GuestCode("ABCD".repeat(6)));
    update(&mut h, GuestUpdate::Snapshot { room: draft.room.clone(), lobby: lobby(1, false), code });
    h.get_by_label("Copy guest code");
    update(&mut h, invitation(MEETING + 1));
    assert!(h.query_by_label("Copy guest link").is_none(), "it is of another meeting");
    update(&mut h, invitation(MEETING));
    assert!(h.query_by_label("Copy guest code").is_none(), "the link has it");
    (h, draft.room)
}

/// What clicking `label` copies.
fn copied(h: &mut Harness<'_, Window>, label: &str) -> Option<String> {
    h.get_by_label(label).click();
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|command| match command {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    h.run();
    copied
}

fn write(h: &mut Harness<'_, Window>, field: &str, text: &str) {
    h.get_by_label(field).focus();
    h.run();
    h.get_by_label(field).type_text(text);
    h.run();
}

const TO: &str = "Email addresses, with commas between them";

#[test]
fn an_invitation_is_copied_or_saved_as_it_was_written() {
    let (mut h, _) = scheduled();
    assert_eq!(copied(&mut h, "Copy guest link").as_deref(), Some(LINK));
    write(&mut h, "Message to them (optional)", "See you.");
    let text = copied(&mut h, "Copy invitation").unwrap();
    assert!(text.contains("External review") && text.contains("See you.") && text.contains(LINK) && !text.contains("private"), "{text}");

    write(&mut h, TO, "vera@example.com; walt@example.com, zoe");
    click(&mut h, "Save invitation");
    h.get_by_label("zoe is not an email address.");
    assert!(h.state_mut().take_actions().is_empty());
    write(&mut h, TO, "@example.com");
    click(&mut h, "Save invitation");
    assert!(h.query_by_label_contains("is not an email address").is_none());
    let actions = h.state_mut().take_actions();
    let [Action::Room(Command::GuestLobby(GuestCommand::SaveInvitation { invitation, to: None }))] = actions.as_slice() else {
        panic!("expected one invitation: {actions:?}");
    };
    let guests: Vec<_> = invitation.guests.iter().map(|guest| guest.email.as_str()).collect();
    assert_eq!(guests, ["vera@example.com", "walt@example.com", "zoe@example.com"]);
    assert_eq!(invitation.message, "See you.");
    h.get_by_label("Copy guest link");
}

#[test]
fn the_link_goes_when_it_is_hidden_closed_or_left() {
    let (mut h, _) = scheduled();
    click(&mut h, "Hide guest link");
    assert!(h.query_by_label("Save invitation").is_none() && h.query_by_label("Copy guest code").is_none());

    let (mut h, room) = scheduled();
    update(&mut h, GuestUpdate::Snapshot { room, lobby: lobby(2, true), code: None });
    assert!(h.query_by_label("Save invitation").is_none());

    let (mut h, _) = scheduled();
    click(&mut h, "Back to calendar");
    update(&mut h, invitation(MEETING));
    assert!(h.query_by_label("Copy guest link").is_none());
}
