//! T649: a call on hold in the window, driven headless through egui's accessibility tree: the button, the bar of a call that
//! is on hold, answering another call meanwhile, what is said of others, and where the focus goes.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::call_acts::CallNow;
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, CallWindowOffer, Update, Window, fonts};
use crewcraft_ui_model::{Command, DeviceChoice};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const RESUME: &str = "Resume the call in general";

/// Ana in call 7 of `general` with Bo.
fn in_call(size: [f32; 2], holds: bool) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.set_sound_choice(DeviceChoice::default());
    window.offer_call_window(CallWindowOffer::default());
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.state_mut().apply(Update::CallHoldOffered(holds));
    h.state_mut().apply(Update::SignedIn { email: ME.into(), rooms: vec!["general".into(), "plans".into()] });
    open(&mut h, "general", 7, &[BO, ME]);
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    h.run_steps(4);
    h.state_mut().take_actions();
    h
}

fn open(h: &mut Harness<'_, Window>, room: &str, call: u64, people: &[&str]) {
    let participants = people.iter().map(|who| (*who).to_owned()).collect();
    let open = Some(OpenCall { call, video: false, started_by: people[0].into(), started_ms: 0, participants });
    h.state_mut().apply(Update::Calls { room: room.into(), open, lines: Vec::new() });
    h.run_steps(4);
}

/// What the app says once `calls` are on hold, and it is in the call `now`, `(room, call)`.
fn held(h: &mut Harness<'_, Window>, calls: &[(&str, u64)], now: (&str, Option<u64>)) {
    let calls = calls.iter().map(|(room, call)| ((*room).to_owned(), *call)).collect();
    h.state_mut().apply(Update::HeldCalls { calls, over: None });
    h.state_mut().apply(Update::InCall { room: now.0.into(), call: now.1, reason: None });
    h.run_steps(4);
}

fn press(h: &mut Harness<'_, Window>, label: &str) -> Vec<Action> {
    h.get_by_label(label).click();
    h.run_steps(4);
    h.state_mut().take_actions()
}

fn key(h: &mut Harness<'_, Window>, label: &str) -> Vec<Action> {
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.state_mut().take_actions()
}

fn focused(h: &Harness<'_, Window>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_focused()
}

fn join(room: &str, call: u64) -> Action {
    Action::Room(Command::CallJoin { room: room.into(), call })
}

#[test]
fn a_call_on_hold_has_a_bar_until_it_is_resumed_or_left() {
    let mut h = in_call([1300.0, 700.0], true);
    assert_eq!(key(&mut h, "Hold"), [Action::Room(Command::CallHold { then: None })]);
    held(&mut h, &[("general", 7)], ("general", None));
    assert_eq!(h.state().announcement(), Some("The call in general is on hold."));
    assert!(h.query_by_label(&format!("On hold: general. {BO} is in it.")).is_some());
    assert!(h.query_by_label("Hold").is_none() && h.query_by_label("Resume call").is_some(), "the room's header says it too");
    assert!(focused(&h, RESUME), "the button that was pressed is gone");

    assert_eq!(key(&mut h, RESUME), [join("general", 7)]);
    held(&mut h, &[], ("general", Some(7)));
    assert!(h.query_by_label(RESUME).is_none() && focused(&h, "Hold"));

    // Others may come and go meanwhile.
    held(&mut h, &[("general", 7)], ("general", None));
    open(&mut h, "general", 7, &[BO, CY, ME]);
    assert!(h.query_by_label(&format!("On hold: general. {BO} and 1 more are in it.")).is_some());
    open(&mut h, "general", 7, &[ME]);
    assert!(h.query_by_label("On hold: general. Nobody else is in it.").is_some());
    let left = Action::Room(Command::CallLeave { room: "general".into(), call: 7 });
    assert_eq!(press(&mut h, "Leave the call in general"), [left]);
    h.state_mut().apply(Update::HeldCalls { calls: Vec::new(), over: Some("general".into()) });
    h.run_steps(4);
    assert!(h.query_by_label("The call on hold in general is over for you.").is_some());
}

#[test]
fn another_call_is_answered_with_this_one_on_hold() {
    let mut h = in_call([1300.0, 700.0], true);
    open(&mut h, "plans", 9, &[CY]);
    h.state_mut().apply(Update::Ring { room: "plans".into(), call: 9 });
    h.run_steps(4);
    let asked = press(&mut h, "Hold and join");
    assert!(asked.contains(&Action::Room(Command::CallHold { then: Some(("plans".into(), 9)) })), "{asked:?}");
    assert!(!asked.contains(&join("plans", 9)), "joining alone leaves the first");
    open(&mut h, "plans", 9, &[CY, ME]);
    held(&mut h, &[("general", 7)], ("plans", Some(9)));
    assert!(h.query_by_label(RESUME).is_some() && h.query_by_label("Hold").is_some());
    assert!(h.query_by_label("Not now").is_none(), "neither of them rings");
}

#[test]
fn who_has_the_call_on_hold_is_said_and_shown() {
    let mut h = in_call([1300.0, 700.0], true);
    let mut told = |people: &[&str]| {
        let held = people.iter().map(|who| (*who).to_owned()).collect();
        h.state_mut().apply(Update::CallNow(CallNow { held, ..CallNow::default() }));
        h.run_steps(4);
        (h.state().announcement().map(str::to_owned), h.query_by_label(&format!("On hold: {BO}.")).is_some())
    };
    told(&[]);
    assert_eq!(told(&[BO]), (Some(format!("{BO} put the call on hold.")), true));
    assert_eq!(told(&[]), (Some(format!("{BO} is not on hold any more.")), false));
}

#[test]
fn it_is_in_the_calls_own_window_and_on_a_phone_and_not_with_an_older_server() {
    let mut h = in_call([1300.0, 700.0], true);
    press(&mut h, "Pop out the call");
    h.run_steps(4);
    assert_eq!(h.query_all_by_label("Hold").count(), 1, "where the call is");
    assert_eq!(key(&mut h, "Hold"), [Action::Room(Command::CallHold { then: None })]);

    let mut h = in_call([360.0, 740.0], true);
    let hold = h.get_by_label("Hold").rect();
    assert!(hold.height() >= 44.0 && hold.right() <= 360.0, "{hold:?}");
    held(&mut h, &[("general", 7)], ("general", None));
    for button in [RESUME, "Leave the call in general"] {
        let button = h.get_by_label(button).rect();
        assert!(button.height() >= 44.0 && button.right() <= 360.0, "{button:?}");
    }

    let h = in_call([1300.0, 700.0], false);
    assert!(h.query_by_label("Hold").is_none());
}
