//! T481 in the window: what others show beside their direct message, under its heading, in Members and in Calls; the
//! dialog for one's own status by keyboard; and Do not disturb, which holds notifications and ringing back.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::presence::{Choice, Presence, Shown, State};
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const NOW: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_clock(Clock { now_ms: || NOW, offset_seconds: |_| 0 });
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: ["general", "dm-bo", "dm-cy"].map(str::to_owned).to_vec() });
    let labels = BTreeMap::from([("dm-bo".to_owned(), BO.to_owned()), ("dm-cy".to_owned(), CY.to_owned())]);
    h.state_mut().apply(Update::Directs { offered: true, labels });
    h.state_mut().apply(Update::PresenceOffered(true));
    h.run();
    h
}

fn shown(state: State, text: &str, until_ms: u64) -> Shown {
    Shown { state, text: text.into(), until_ms }
}

fn told(h: &mut Harnessed, choice: Choice, own: Shown) {
    let people = vec![("Bo@example.org".to_owned(), shown(State::Busy, "Back at two", NOW + HOUR))];
    h.state_mut().apply(Update::Presence(Some(Presence { choice, own, people, absence: None, absent: Vec::new() })));
    h.run();
}

fn available(h: &mut Harnessed) {
    told(h, Choice::Automatic, shown(State::Available, "", 0));
}

fn commands(h: &mut Harnessed) -> Vec<Command> {
    let actions = h.state_mut().take_actions();
    actions.into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).collect()
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

#[test]
fn what_others_show_is_said_where_they_are_named() {
    let mut h = window([1100.0, 800.0]);
    assert!(h.query_by_label_contains("offline").is_none() && h.query_by_label_contains("Status:").is_none(), "nothing is known yet");
    available(&mut h);
    h.get_by_label(&format!("{CY}, offline"));
    press(&mut h, &format!("{BO}, busy"));
    h.get_by_label_contains("Busy: Back at two (until ");

    h.state_mut().apply(Update::MembersOffered(true));
    press(&mut h, "general");
    assert!(h.query_by_label_contains("Back at two").is_none(), "a room is no person");
    press(&mut h, "Members");
    let people = vec![(ME.to_owned(), MemberRole::Owner), (BO.to_owned(), MemberRole::Member)];
    let members = Members { people, more: false, mine: MemberRole::Owner, changes: Changes::Any };
    h.state_mut().apply(Update::Members { room: "general".into(), members });
    h.run();
    h.get_by_label_contains("(you), owner. Available");
    h.get_by_label_contains("member. Busy: Back at two");

    h.state_mut().apply(Update::CallHistoryOffered(true));
    h.run();
    press(&mut h, "Calls");
    press(&mut h, "People");
    h.get_by_label_contains("Busy: Back at two");
    h.get_by_label("Offline");

    h.state_mut().apply(Update::Presence(None));
    h.run();
    assert!(h.query_by_label("Offline").is_none(), "without a connection nobody is said to be anything");
    h.get_all_by_label(BO).next().unwrap();
}

#[test]
fn the_status_is_set_by_keyboard() {
    let mut h = window([1100.0, 800.0]);
    available(&mut h);
    commands(&mut h);
    h.get_by_label("Status: Available").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.get_by_label_contains("Automatic: ").accesskit_node().is_focused());
    press(&mut h, "Busy");
    press(&mut h, "In 1 hour");
    h.get_by_label("Status message").focus();
    h.run();
    h.get_by_label("Status message").type_text("  In the\u{202e}  workshop ");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let set = |choice, text: &str, minutes| Command::SetStatus { choice, text: text.into(), minutes };
    assert!(commands(&mut h).contains(&set(Choice::Busy, "In the workshop", 60)));
    h.state_mut().apply(Update::StatusSet(Err("Too many changes.".into())));
    h.run();
    h.get_by_label("Too many changes.");
    press(&mut h, "At midnight");
    press(&mut h, "Save");
    // 08:00 in the clock's time zone.
    assert!(commands(&mut h).contains(&set(Choice::Busy, "In the workshop", 16 * 60)));
    told(&mut h, Choice::Busy, shown(State::Busy, "In the workshop", NOW + 2 * HOUR));
    h.state_mut().apply(Update::StatusSet(Ok(())));
    h.run();
    h.run();
    assert!(h.query_by_label("Save").is_none());
    h.get_by_label("Your status is set: Busy.");
    assert!(h.get_by_label("Status: Busy").accesskit_node().is_focused());

    // What was set stays as it was while something else is changed; Esc changes nothing.
    press(&mut h, "Status: Busy");
    press(&mut h, "Be right back");
    press(&mut h, "Save");
    assert!(commands(&mut h).contains(&set(Choice::BeRightBack, "In the workshop", 120)));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Save").is_none());
    assert!(!commands(&mut h).iter().any(|command| matches!(command, Command::SetStatus { .. })));

    let mut phone = window([390.0, 700.0]);
    available(&mut phone);
    press(&mut phone, "Account");
    assert!(phone.get_by_label("Status: Available").rect().height() >= 44.0);
}

#[test]
fn the_app_learns_that_the_person_uses_it_but_not_of_every_key() {
    let mut h = window([1100.0, 800.0]);
    let uses = |h: &mut Harnessed| commands(h).iter().filter(|command| **command == Command::InUse).count();
    h.run();
    commands(&mut h);
    for _ in 0..3 {
        h.key_press(Key::ArrowDown);
        h.run();
    }
    assert_eq!(uses(&mut h), 1);
    for _ in 0..3 {
        h.run();
    }
    assert_eq!(uses(&mut h), 0, "drawing is no use of it");
}

#[test]
fn not_to_be_disturbed_nothing_rings_until_it_ends() {
    let rings = |choice, until| {
        let mut h = window([1100.0, 800.0]);
        told(&mut h, choice, shown(State::DoNotDisturb, "", until));
        let open = OpenCall { call: 3, video: false, started_by: BO.into(), started_ms: NOW, participants: vec![BO.into()] };
        h.state_mut().apply(Update::Calls { room: "dm-bo".into(), open: Some(open), lines: vec![] });
        h.state_mut().apply(Update::Ring { room: "dm-bo".into(), call: 3 });
        h.run_steps(3);
        h.query_by_label("Not now").is_some()
    };
    assert!(rings(Choice::Busy, 0));
    assert!(!rings(Choice::DoNotDisturb, 0));
    assert!(!rings(Choice::DoNotDisturb, NOW + HOUR));
    assert!(rings(Choice::DoNotDisturb, NOW - 1), "it ended");
}
