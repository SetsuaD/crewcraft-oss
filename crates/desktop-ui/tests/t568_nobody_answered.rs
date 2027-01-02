//! T568: when the other person did not answer a call in a direct message, the caller can leave a voice message with one button.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::voice::{VoiceAsk, VoiceNews};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const OWN: &str = "Notes to self";
const WITH_BO: &str = "dm-1";
const LEAVE: &str = "Leave a voice message";
const NOT_NOW: &str = "Not now, no voice message";
const STOP: &str = "Stop recording and attach it";

type App = Harness<'static, Window>;

/// Ana, with her conversation with Bo open; beside it one with Cy, her own notes and a room of several people.
fn chat(size: [f32; 2], records: bool) -> App {
    let mut window = Window::new();
    if records {
        window.offer_voice();
    }
    window.apply(Update::SignedIn { email: ANA.into(), rooms: vec![WITH_BO.into(), "dm-2".into(), "own".into(), "plans".into()] });
    let labels = [(WITH_BO, BO), ("dm-2", CY), ("own", OWN)].map(|(room, label)| (room.to_owned(), label.to_owned()));
    window.apply(Update::Directs { offered: true, labels: labels.into() });
    let builder = Harness::builder().with_size(size).with_context_setup(|ctx| ctx.set_fonts(fonts()));
    let mut h = builder.build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run_steps(4);
    h
}

fn wide() -> App {
    chat([1100.0, 700.0], true)
}

fn open(h: &mut App, room: &str, by: &str, people: &[&str]) {
    let participants = people.iter().map(|who| (*who).to_owned()).collect();
    let open = OpenCall { call: 7, video: false, started_by: by.into(), started_ms: 0, participants };
    h.state_mut().apply(Update::Calls { room: room.into(), open: Some(open), lines: Vec::new() });
    h.run_steps(3);
}

fn over(h: &mut App, room: &str) {
    h.state_mut().apply(Update::Calls { room: room.into(), open: None, lines: Vec::new() });
    h.run_steps(3);
}

fn here(h: &mut App, room: &str, call: Option<u64>) {
    h.state_mut().apply(Update::InCall { room: room.into(), call, reason: None });
    h.run_steps(3);
}

/// Ana calls, and leaves after `people` were in the call.
fn call(h: &mut App, room: &str, by: &str, people: &[&str]) {
    here(h, room, Some(7));
    open(h, room, by, &[ANA]);
    open(h, room, by, people);
    here(h, room, None);
    over(h, room);
}

fn offered(h: &App) -> bool {
    h.query_by_role_and_label(Role::Button, LEAVE).is_some()
}

fn click(h: &mut App, button: &str) {
    h.get_by_role_and_label(Role::Button, button).click();
    h.run_steps(4);
}

#[test]
fn one_button_leaves_a_voice_message() {
    let mut h = wide();
    call(&mut h, WITH_BO, ANA, &[ANA]);
    assert_eq!(h.state().announcement(), Some("bo@example.org did not answer. You can leave a voice message."));
    h.state_mut().take_actions();
    click(&mut h, LEAVE);
    let asks: Vec<VoiceAsk> =
        h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Voice(ask) = action { Some(ask) } else { None }).collect();
    assert_eq!(asks, [VoiceAsk::Record { room: WITH_BO.into() }]);
    assert!(h.get_by_role_and_label(Role::Button, STOP).is_focused());
    h.state_mut().apply(Update::Voice(VoiceNews::Recorded { room: WITH_BO.into(), seconds: 3, note: None }));
    h.run_steps(4);
    assert!(!offered(&h), "it is not offered twice");
}

#[test]
fn it_is_offered_only_when_a_call_of_ones_own_was_not_answered() {
    // Bo came, and left again before Ana did.
    let mut h = wide();
    here(&mut h, WITH_BO, Some(7));
    open(&mut h, WITH_BO, ANA, &[ANA, BO]);
    open(&mut h, WITH_BO, ANA, &[ANA]);
    here(&mut h, WITH_BO, None);
    over(&mut h, WITH_BO);
    assert!(!offered(&h));
    // Bo called.
    let mut h = wide();
    call(&mut h, WITH_BO, BO, &[ANA]);
    assert!(!offered(&h));
    // In a room of several people nobody is asked for, nor in one's own notes.
    for (room, label) in [("plans", "plans"), ("own", OWN)] {
        let mut h = wide();
        click(&mut h, label);
        call(&mut h, room, ANA, &[ANA]);
        assert!(!offered(&h) && h.state().announcement().is_none_or(|said| !said.contains("did not answer")), "{room}");
    }
    // An app that cannot record.
    let mut h = chat([1100.0, 700.0], false);
    call(&mut h, WITH_BO, ANA, &[ANA]);
    assert!(!offered(&h));
}

#[test]
fn the_call_going_on_without_this_device_is_not_over() {
    let mut h = wide();
    here(&mut h, WITH_BO, Some(7));
    open(&mut h, WITH_BO, ANA, &[ANA]);
    // Ana takes it on another device, and Bo answers there.
    here(&mut h, WITH_BO, None);
    assert!(!offered(&h));
    open(&mut h, WITH_BO, ANA, &[ANA, BO]);
    over(&mut h, WITH_BO);
    assert!(!offered(&h));
    // The two can be told in the other order too.
    here(&mut h, WITH_BO, Some(7));
    open(&mut h, WITH_BO, ANA, &[ANA]);
    over(&mut h, WITH_BO);
    assert!(!offered(&h), "the app is still in it");
    here(&mut h, WITH_BO, None);
    assert!(offered(&h));
}

#[test]
fn it_goes_when_the_person_does_something_else() {
    let mut h = wide();
    call(&mut h, WITH_BO, ANA, &[ANA]);
    click(&mut h, NOT_NOW);
    assert!(!offered(&h) && h.get_by_label("Message").is_focused());
    // They write instead.
    call(&mut h, WITH_BO, ANA, &[ANA]);
    assert!(offered(&h));
    h.get_by_label("Message").type_text("call me back");
    h.run_steps(2);
    click(&mut h, "Send");
    assert!(!offered(&h));
    // They call again.
    call(&mut h, WITH_BO, ANA, &[ANA]);
    assert!(offered(&h));
    here(&mut h, WITH_BO, Some(7));
    assert!(!offered(&h));
}

#[test]
fn it_is_on_a_phone_and_stays_with_its_conversation() {
    let mut h = chat([390.0, 780.0], true);
    h.state_mut().apply(Update::PicksFiles);
    h.run_steps(2);
    h.get_by_label_contains(BO).click();
    h.run_steps(4);
    call(&mut h, WITH_BO, ANA, &[ANA]);
    for button in [LEAVE, NOT_NOW] {
        let place = h.get_by_role_and_label(Role::Button, button).rect();
        assert!(place.height() >= 44.0 && place.right() <= 390.0, "{button}: {place:?}");
    }
    let mut h = wide();
    call(&mut h, WITH_BO, ANA, &[ANA]);
    click(&mut h, CY);
    assert!(!offered(&h));
    click(&mut h, BO);
    assert!(offered(&h));
}
