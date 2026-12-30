//! T566: who will do what in a meeting, chosen in the window before it begins: by keyboard, on the page the calendar opens, and
//! only by those who may.
use crewcraft_client_core::call_acts::CallAct;
use crewcraft_client_core::call_roles::{CallRoles, MeetingRoles, SHOW, SPEAK};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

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
    h.state_mut().apply(Update::MeetingRolesOffered(true));
    h.get_by_label("Calendar").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::ListMeetings { weeks: 0 })]);
    h.state_mut().apply(week(meetings));
    h.run();
    h
}

const BO: &str = "bo@example.org";

const CY: &str = "cy@example.org";
/// An admin of the room.
const DEE: &str = "dee@example.org";

fn ask(act: CallAct) -> Vec<Action> {
    vec![Action::Room(Command::MeetingRoles { room: ROOM.into(), meeting: 7, act })]
}

fn members() -> Members {
    let people = [(ME, MemberRole::Member), (BO, MemberRole::Member), (CY, MemberRole::Member), (DEE, MemberRole::Admin)];
    Members {
        mine: MemberRole::Member,
        changes: Changes::Any,
        more: false,
        people: people.into_iter().map(|(person, role)| (person.to_owned(), role)).collect(),
    }
}

fn told(h: &mut Harness<'static, Window>, may: bool, only: u8, presenters: &[&str], members: Option<Members>) {
    let roles = CallRoles { only, presenters: presenters.iter().map(|person| (*person).to_owned()).collect() };
    h.state_mut().apply(Update::MeetingRoles { meeting: 7, answer: Ok(MeetingRoles { may, roles }), members });
    h.run();
}

fn press(h: &mut Harness<'static, Window>, role: Role, label: &str, key: Key) {
    h.get_by_role_and_label(role, label).focus();
    h.run();
    h.key_press(key);
    h.run();
}

/// The page of Budget, before the server has answered.
fn page() -> Harness<'static, Window> {
    let mut h = calendar(vec![listed(7, 1, "Budget", MeetingState::Scheduled), listed(8, 1, "Party", MeetingState::Held)]);
    assert!(h.query_by_label("Presenters of Party").is_none(), "it was joined");
    press(&mut h, Role::Button, "Presenters of Budget", Key::Enter);
    assert_eq!(h.state_mut().take_actions(), ask(CallAct::Look));
    h.get_by_label("Reading who may do what…");
    assert!(h.get_by_role_and_label(Role::Button, "Back to the calendar").is_focused());
    h
}

#[test]
fn whoever_called_the_meeting_chooses() {
    let mut h = page();
    assert!(h.query_by_role(Role::CheckBox).is_none(), "nothing is chosen before it was read");
    told(&mut h, true, 0, &[], Some(members()));
    h.get_by_label("Everybody may speak, show a camera and share a screen.");
    assert_eq!(h.get_all_by_role(Role::CheckBox).count(), 3, "presenters matter only where not everybody may do everything");
    press(&mut h, Role::CheckBox, "Everybody may speak", Key::Space);
    assert_eq!(h.state_mut().take_actions(), ask(CallAct::OnlyPresenters(SPEAK)));
    told(&mut h, true, SPEAK, &[], None);
    h.get_by_label("Only presenters may speak.");
    assert!(h.get_by_role_and_label(Role::CheckBox, "Everybody may speak").is_focused(), "the focus stays");
    for leads in [ME, DEE] {
        assert!(h.query_by_label(&format!("{leads} presents")).is_none(), "{leads} may do everything anyway");
    }
    h.get_by_role_and_label(Role::CheckBox, &format!("{BO} presents"));
    press(&mut h, Role::CheckBox, &format!("{CY} presents"), Key::Space);
    assert_eq!(h.state_mut().take_actions(), ask(CallAct::Present(CY.into())));
    told(&mut h, true, SPEAK, &[CY], None);
    h.get_by_label(&format!("Only presenters may speak. Presenters: {CY}."));
    press(&mut h, Role::CheckBox, &format!("{CY} presents"), Key::Space);
    assert_eq!(h.state_mut().take_actions(), ask(CallAct::StopPresenting(CY.into())));

    h.key_press(Key::Escape);
    h.run();
    assert!(h.get_by_role_and_label(Role::Button, "Presenters of Budget").is_focused());
}

#[test]
fn a_refusal_is_said_and_shows_nothing_as_chosen() {
    let mut h = page();
    told(&mut h, true, SPEAK, &["gone@example.org"], Some(members()));
    h.get_by_role_and_label(Role::CheckBox, "gone@example.org presents");
    press(&mut h, Role::CheckBox, "Everybody may show a camera", Key::Space);
    assert_eq!(h.state_mut().take_actions(), ask(CallAct::OnlyPresenters(SPEAK | SHOW)));
    h.state_mut().apply(Update::MeetingRoles { meeting: 7, answer: Err("Too late.".into()), members: None });
    h.run();
    h.get_by_label("Too late.");
    let toggled = h.get_by_role_and_label(Role::CheckBox, "Everybody may show a camera").accesskit_node().toggled();
    assert_eq!(toggled, Some(egui::accesskit::Toggled::True));
    press(&mut h, Role::Button, "Read again", Key::Enter);
    assert_eq!(h.state_mut().take_actions(), ask(CallAct::Look));
    // What is about another meeting is not shown here.
    let other = MeetingRoles { may: true, roles: CallRoles::default() };
    h.state_mut().apply(Update::MeetingRoles { meeting: 6, answer: Ok(other), members: None });
    h.run();
    h.get_by_label("Too late.");
}

#[test]
fn anybody_else_only_reads() {
    let mut h = page();
    told(&mut h, false, SPEAK, &[BO, ME], Some(members()));
    h.get_by_label(&format!("Only presenters may speak. Presenters: you, {BO}."));
    h.get_by_label(&format!("{BO} presents"));
    assert!(h.query_by_role(Role::CheckBox).is_none());
}

#[test]
fn an_older_server_offers_none() {
    let mut h = calendar(vec![listed(7, 1, "Budget", MeetingState::Scheduled)]);
    h.get_by_label("Presenters of Budget");
    h.state_mut().apply(Update::MeetingRolesOffered(false));
    h.run();
    assert!(h.query_by_label("Presenters of Budget").is_none());
}
