//! T650: adding somebody to the call in the window, driven headless through egui's accessibility tree: the dialog, the
//! question about a new room, what is said, where the focus goes, and the bar of somebody who is rung.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::call_acts::CallNow;
use crewcraft_client_core::room_view::{OpenCall, RoomSettings};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_ui_model::{Command, DeviceChoice, RingOutcome};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const FIND: &str = "Find people by email address";

fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.set_sound_choice(DeviceChoice::default());
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.state_mut().apply(Update::CallHoldOffered(true));
    h.state_mut().apply(Update::SignedIn { email: ME.into(), rooms: vec!["general".into(), "plans".into()] });
    h.run_steps(4);
    h
}

fn open(h: &mut Harness<'_, Window>, room: &str, call: u64, people: &[&str]) {
    let participants = people.iter().map(|who| (*who).to_owned()).collect();
    let open = Some(OpenCall { call, video: false, started_by: people[0].into(), started_ms: 0, participants });
    h.state_mut().apply(Update::Calls { room: room.into(), open, lines: Vec::new() });
    h.run_steps(4);
}

/// Ana in call 7 of `general` with Bo.
fn in_call(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = window(size);
    open(&mut h, "general", 7, &[BO, ME]);
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    h.state_mut().apply(Update::CallNow(CallNow::default()));
    h.run_steps(4);
    h
}

fn key(h: &mut Harness<'_, Window>, label: &str) -> Vec<Action> {
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.state_mut().take_actions()
}

fn told(h: &mut Harness<'_, Window>, person: &str, outcome: RingOutcome) {
    h.state_mut().apply(Update::CallRing { person: person.into(), outcome });
    h.run_steps(4);
}

fn focused(h: &Harness<'_, Window>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_focused()
}

/// The dialog with Bo, who is in the call, and Cy found.
fn dialog(size: [f32; 2]) -> Harness<'static, Window> {
    let mut h = in_call(size);
    let asked = key(&mut h, "Add somebody");
    assert!(asked.contains(&Action::Room(Command::FindPeople { query: String::new() })), "{asked:?}");
    assert!(focused(&h, FIND));
    let found = Some(FoundPeople { people: vec![BO.into(), CY.into()], more: false });
    h.state_mut().apply(Update::People { query: String::new(), found });
    h.run_steps(4);
    h
}

fn rings(person: &str, new_room: bool, leave: bool) -> Vec<Action> {
    vec![Action::Room(Command::CallRing { person: person.into(), new_room, leave })]
}

#[test]
fn somebody_is_found_and_rung() {
    let mut h = dialog([1100.0, 700.0]);
    assert!(h.query_by_label("Ring bo@example.org").is_none(), "he is in the call");
    assert_eq!(key(&mut h, "Ring cy@example.org"), rings(CY, false, false));
    told(&mut h, CY, RingOutcome::Rings);
    assert!(h.query_by_label(FIND).is_none() && focused(&h, "Add somebody"));
    h.state_mut().apply(Update::CallNow(CallNow { rung: vec![CY.into()], ..CallNow::default() }));
    h.run_steps(4);
    assert!(h.query_by_label("Being rung: cy@example.org.").is_some());
    told(&mut h, CY, RingOutcome::NoAnswer);
    assert_eq!(h.state().announcement(), Some("cy@example.org did not answer."));

    // A refusal leaves the dialog open, and says why.
    key(&mut h, "Add somebody");
    told(&mut h, CY, RingOutcome::Not("This call is over.".into()));
    assert!(h.query_by_label("This call is over.").is_some() && focused(&h, FIND));
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_label(FIND).is_none() && focused(&h, "Add somebody"));
}

#[test]
fn whoever_is_not_in_the_room_is_rung_in_a_new_one() {
    let mut h = dialog([1100.0, 700.0]);
    h.get_by_label("Leave the call once they and somebody else are in it").click();
    h.run_steps(4);
    assert_eq!(key(&mut h, "Ring cy@example.org"), rings(CY, false, true));
    told(&mut h, CY, RingOutcome::NotInRoom);
    assert!(h.query_by_label_contains("cy@example.org is not in the room of this call.").is_some());
    assert!(focused(&h, "Go on in a new room"));
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(focused(&h, FIND), "back to the list, and nothing was done: {:?}", h.state_mut().take_actions());
    key(&mut h, "Ring cy@example.org");
    told(&mut h, CY, RingOutcome::NotInRoom);
    assert_eq!(key(&mut h, "Go on in a new room"), rings(CY, true, true));
    told(&mut h, CY, RingOutcome::GoesOnIn("plans".into()));
    assert_eq!(h.state().selected_room(), Some("plans"));
    assert!(h.query_by_label("The call goes on in plans. The others are rung, and can join it.").is_some());
}

#[test]
fn nobody_is_rung_into_a_call_with_guests_or_with_an_older_server() {
    let mut h = dialog([1100.0, 700.0]);
    h.state_mut().apply(Update::CallGuests { room: "general".into(), guests: [("guest:1".to_owned(), "Dee (guest)".to_owned())].into() });
    h.run_steps(4);
    assert!(h.query_by_label(FIND).is_none() && h.query_by_label("Add somebody").is_none());
    let mut h = in_call([1100.0, 700.0]);
    h.state_mut().apply(Update::CallHoldOffered(false));
    h.run_steps(4);
    assert!(h.query_by_label("Add somebody").is_none());
}

#[test]
fn a_person_who_is_rung_sees_by_whom_also_in_a_muted_room() {
    let mut h = window([360.0, 740.0]);
    h.state_mut().apply(Update::RoomSettings { room: "plans".into(), settings: RoomSettings { muted: true, ..RoomSettings::default() } });
    open(&mut h, "plans", 9, &[BO]);
    h.state_mut().apply(Update::Ring { room: "plans".into(), call: 9 });
    h.run_steps(4);
    assert_eq!(h.state().ringing(), None, "the call alone does not ring there");
    h.state_mut().apply(Update::Rung { room: "plans".into(), call: 9, by: CY.into() });
    h.run_steps(4);
    assert!(h.state().ringing() == Some(9) && h.query_by_label("Call from cy@example.org in plans").is_some());
    h.get_by_label("Join").click();
    h.run_steps(4);
    let joins = Action::Room(Command::CallJoin { room: "plans".into(), call: 9 });
    assert!(h.state_mut().take_actions().contains(&joins));
}

#[test]
fn the_dialog_fits_a_phone() {
    let mut h = dialog([360.0, 740.0]);
    for label in ["Ring cy@example.org", "Close"] {
        let button = h.get_by_label(label).rect();
        assert!(button.height() >= 44.0 && button.left() >= 0.0 && button.right() <= 360.0, "{label}: {button:?}");
    }
    key(&mut h, "Close");
    assert!(h.query_by_label(FIND).is_none());
}
