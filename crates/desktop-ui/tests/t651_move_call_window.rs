//! T651: a call the person is in with another device is offered as one to move here, in the room's header, on the page of
//! calls and in the Ctrl+K box; and not one they are in here, or have just left here.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{Command, DeviceChoice};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const MOVE: &str = "Move call here";
const ELSEWHERE: &str = "In call on another device (2)";

fn told(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run_steps(4);
}

/// Ana's app, and the open call 7 of `general` with `people`.
fn window(people: &[&str]) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.set_sound_choice(DeviceChoice::default());
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    told(&mut h, Update::CallHoldOffered(true));
    told(&mut h, Update::CallHistoryOffered(true));
    told(&mut h, Update::SignedIn { email: ME.into(), rooms: vec!["general".into()] });
    call(&mut h, people);
    h
}

fn call(h: &mut Harness<'_, Window>, people: &[&str]) {
    let participants = people.iter().map(|who| (*who).to_owned()).collect();
    let open = Some(OpenCall { call: 7, video: false, started_by: BO.into(), started_ms: 0, participants });
    told(h, Update::Calls { room: "general".into(), open, lines: Vec::new() });
}

fn in_call(h: &mut Harness<'_, Window>, call: Option<u64>, reason: Option<&str>) {
    told(h, Update::InCall { room: "general".into(), call, reason: reason.map(str::to_owned) });
}

fn joins(h: &mut Harness<'_, Window>) -> bool {
    h.state_mut().take_actions().contains(&Action::Room(Command::CallJoin { room: "general".into(), call: 7 }))
}

#[test]
fn a_call_on_another_device_is_moved_here() {
    let mut h = window(&["Ana@example.org", BO]);
    assert!(h.query_by_label(ELSEWHERE).is_some());
    h.get_by_label(MOVE).click();
    h.run_steps(4);
    assert!(joins(&mut h));

    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    h.run_steps(4);
    h.get_by_label("Room, person or command").type_text("move the call");
    h.run_steps(4);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(joins(&mut h));

    in_call(&mut h, Some(7), None);
    assert!(h.query_by_label(MOVE).is_none() && h.query_by_label("In call (2)").is_some());
    // It goes on on the other one.
    in_call(&mut h, None, Some("You are in this call on another device now."));
    assert!(h.query_by_label(MOVE).is_some());
}

#[test]
fn a_call_that_is_left_here_is_joined_again_and_not_moved() {
    let mut h = window(&[BO]);
    assert!(h.query_by_label("Join call").is_some() && h.query_by_label("Call in progress (1)").is_some());
    in_call(&mut h, Some(7), None);
    assert!(h.query_by_label("In call (2)").is_some(), "counted before the server's list comes");
    call(&mut h, &[BO, ME]);
    in_call(&mut h, None, None);
    assert!(h.query_by_label("Join call").is_some() && h.query_by_label("Call in progress (1)").is_some());

    // On hold the person is still in it.
    call(&mut h, &[BO, ME]);
    in_call(&mut h, Some(7), None);
    told(&mut h, Update::HeldCalls { calls: vec![("general".into(), 7)], over: None });
    in_call(&mut h, None, None);
    assert!(h.query_by_label("Resume call").is_some() && h.query_by_label("Call on hold (2)").is_some());
}

#[test]
fn the_page_of_calls_offers_it_too() {
    let mut h = window(&[BO, ME]);
    h.get_by_label("Calls").click();
    h.run_steps(4);
    let past = crewcraft_proto::call_history::PastCall {
        call: 7,
        room: "general".into(),
        video: false,
        started_by: BO.into(),
        started_ms: 0,
        ended_ms: None,
        joined: true,
        missed: false,
        people: 2,
    };
    told(&mut h, Update::PastCalls { missed: false, before: 0, answer: Ok((vec![past], false)) });
    h.get_by_label_contains("Move call here ").click();
    h.run_steps(4);
    assert!(joins(&mut h));
}
