//! T480 in the window: the Calls page lists calls and missed calls in plain words, reads older ones, keeps up with a call
//! that begins, calls back or joins from a row or from the list of people, and gives the focus back when it closes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::call_history::PastCall;
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";
const DIRECT: &str = "dm-bo";
const NOTES: &str = "dm-me";

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let rooms = [ROOM, DIRECT, NOTES].map(str::to_owned).to_vec();
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms });
    let labels = BTreeMap::from([(DIRECT.to_owned(), BO.to_owned()), (NOTES.to_owned(), "Notes (only you)".to_owned())]);
    h.state_mut().apply(Update::Directs { offered: true, labels });
    h.state_mut().apply(Update::CallHistoryOffered(true));
    h.run();
    h.state_mut().take_actions();
    h
}

fn call(call: u64, room: &str, started_by: &str, joined: bool) -> PastCall {
    let started_ms = 1_800_000_000_000 + call * 60_000;
    let ended_ms = Some(started_ms + 720_000);
    PastCall { call, room: room.into(), started_by: started_by.into(), video: false, joined, missed: !joined, started_ms, ended_ms, people: 3 }
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn told(h: &mut Harnessed, missed: bool, before: u64, calls: Vec<PastCall>, more: bool) {
    h.state_mut().apply(Update::PastCalls { missed, before, answer: Ok((calls, more)) });
    h.run();
}

fn rooms_asked(h: &mut Harnessed) -> Vec<Command> {
    let actions = h.state_mut().take_actions();
    actions.into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).collect()
}

fn listed(missed: bool, before: u64) -> Command {
    Command::ListCalls { missed, before }
}

#[test]
fn it_lists_calls_and_calls_back() {
    let mut h = window([1000.0, 900.0]);
    press(&mut h, "Calls");
    assert_eq!(rooms_asked(&mut h), [listed(false, 0)]);
    h.get_by_label("Reading the calls…");
    let mut started = call(9, ROOM, ME, true);
    started.video = true;
    told(&mut h, false, 0, vec![started, call(7, DIRECT, BO, false), call(4, ROOM, BO, true), call(3, "left-room", BO, false)], false);
    h.get_by_label("You started a video call");
    h.get_by_label("Missed call");
    h.get_by_label(&format!("Call from {BO}"));
    assert_eq!(h.query_all_by_label_contains("12 min, 3 people").count(), 3, "not the call of a room the person is not in");
    assert!(h.query_by_label("Show earlier calls").is_none());

    press(&mut h, &format!("Video call {BO}"));
    assert!(rooms_asked(&mut h).contains(&Command::CallStart { room: DIRECT.into(), video: true }));
    assert_eq!(h.state().selected_room(), Some(DIRECT));
    assert!(h.query_by_label("Close calls").is_none());
}

#[test]
fn missed_calls_people_and_what_went_wrong() {
    let mut h = window([1000.0, 900.0]);
    press(&mut h, "Calls");
    press(&mut h, "Missed");
    assert_eq!(rooms_asked(&mut h), [listed(false, 0), listed(true, 0)]);
    told(&mut h, false, 0, vec![call(1, ROOM, ME, true)], false);
    h.get_by_label("Reading the calls…");
    h.state_mut().apply(Update::PastCalls { missed: true, before: 0, answer: Err("Not connected.".into()) });
    h.run();
    h.get_by_label("Not connected.");
    press(&mut h, "Try again");
    assert_eq!(rooms_asked(&mut h), [listed(true, 0)]);
    told(&mut h, true, 0, vec![], false);
    h.get_by_label("You missed no calls.");

    press(&mut h, "People");
    assert!(h.query_by_label("Call Notes (only you)").is_none());
    assert_eq!(rooms_asked(&mut h), []);
    press(&mut h, &format!("Call {BO}"));
    assert!(rooms_asked(&mut h).contains(&Command::CallStart { room: DIRECT.into(), video: false }));
}

#[test]
fn older_calls_join_the_list_and_a_new_call_shows_at_once() {
    let mut h = window([1000.0, 500.0]);
    press(&mut h, "Calls");
    told(&mut h, false, 0, vec![call(9, ROOM, BO, true), call(8, ROOM, BO, true)], true);
    h.state_mut().take_actions();
    h.get_by_label("Show earlier calls").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(rooms_asked(&mut h), [listed(false, 8)]);
    told(&mut h, false, 8, vec![call(5, DIRECT, BO, true)], false);
    assert!(h.query_by_label("Show earlier calls").is_none());
    h.run();
    assert!(h.get_by_label(&format!("Call {BO}")).accesskit_node().is_focused(), "on the first of the older ones");

    let open = OpenCall { call: 10, video: false, started_by: BO.into(), started_ms: 1_800_000_000_000, participants: vec![BO.into()] };
    h.state_mut().apply(Update::Calls { room: ROOM.into(), open: Some(open), lines: vec![] });
    h.run();
    assert_eq!(rooms_asked(&mut h), [listed(false, 0)]);
    let now = PastCall { ended_ms: None, missed: false, ..call(10, ROOM, BO, false) };
    told(&mut h, false, 0, vec![now, call(9, ROOM, BO, true)], true);
    assert_eq!(h.query_all_by_label_contains("Open room").count(), 4, "with the older ones");
    assert!(h.query_by_label("Show earlier calls").is_none());
    h.query_all_by_label("Join call general").next().unwrap().click();
    h.run();
    assert!(rooms_asked(&mut h).contains(&Command::CallJoin { room: ROOM.into(), call: 10 }));

    // So many new calls that some between are not known: the list starts anew.
    h.state_mut().apply(Update::Calls { room: ROOM.into(), open: None, lines: vec![] });
    press(&mut h, "Calls");
    told(&mut h, false, 0, vec![call(9, ROOM, BO, true)], false);
    told(&mut h, false, 0, vec![call(50, ROOM, BO, true), call(49, ROOM, BO, true)], true);
    assert_eq!(h.query_all_by_label_contains("Open room").count(), 2);
    h.get_by_label("Show earlier calls");
}

#[test]
fn it_closes_by_key_and_shows_only_where_the_server_lists_calls() {
    let mut h = window([1000.0, 700.0]);
    h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, Key::Num6);
    h.run();
    h.get_by_label("Close calls");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Close calls").is_none());
    assert!(h.get_by_label("Calls").accesskit_node().is_focused());
    press(&mut h, "Calls");
    press(&mut h, "Files");
    assert!(h.query_by_label("Close calls").is_none());
    press(&mut h, "Calls");
    h.state_mut().apply(Update::CallHistoryOffered(false));
    h.run();
    assert!(h.query_by_label("Calls").is_none() && h.query_by_label("Close calls").is_none());

    let mut phone = window([390.0, 700.0]);
    press(&mut phone, "Calls");
    told(&mut phone, false, 0, vec![call(1, ROOM, BO, false)], false);
    let button = phone.get_by_label("Call general").rect();
    assert!(button.height() >= 44.0 && button.right() <= 390.0, "{button:?}");
    phone.key_press(Key::BrowserBack);
    phone.run();
    assert!(phone.get_by_label("Calls").accesskit_node().is_focused());
}
