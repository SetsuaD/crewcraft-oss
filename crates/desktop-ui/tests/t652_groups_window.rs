//! T652: small groups in the call's bar and dialog, driven headless through egui's accessibility tree: who can split, who is
//! put where, what everybody reads and hears said, and where the focus goes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::call_acts::{CallAct, CallNow};
use crewcraft_client_core::call_groups::CallGroups;
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{Command, DeviceChoice};
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const GUS: &str = "guest:5";

fn told(h: &mut Harness<'_, Window>, update: Update) {
    h.state_mut().apply(update);
    h.run_steps(4);
}

/// Ana in a call with Bo, Cy and a guest.
fn in_call(size: [f32; 2], leads: bool, offered: bool) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.set_sound_choice(DeviceChoice::default());
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    told(&mut h, Update::CallGroupsOffered(offered));
    told(&mut h, Update::SignedIn { email: ME.into(), rooms: vec!["general".into()] });
    let participants = [ME, BO, CY].map(str::to_owned).to_vec();
    let open = Some(OpenCall { call: 7, video: false, started_by: ME.into(), started_ms: 0, participants });
    told(&mut h, Update::Calls { room: "general".into(), open, lines: Vec::new() });
    told(&mut h, Update::CallGuests { room: "general".into(), guests: BTreeMap::from([(GUS.to_owned(), "Guest Gus".to_owned())]) });
    told(&mut h, Update::InCall { room: "general".into(), call: Some(7), reason: None });
    told(&mut h, now(leads, None));
    h.state_mut().take_actions();
    h
}

fn now(leads: bool, groups: Option<(u16, &[(&str, u8)])>) -> Update {
    Update::CallNow(CallNow { leads, groups: groups.map(|(minutes, places)| CallGroups { minutes, places: placed(places) }), ..Default::default() })
}

fn placed(places: &[(&str, u8)]) -> Vec<(String, u8)> {
    places.iter().map(|(who, group)| ((*who).to_owned(), *group)).collect()
}

fn key(h: &mut Harness<'_, Window>, label: &str) -> Vec<Action> {
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.state_mut().take_actions()
}

fn act(act: CallAct) -> Action {
    Action::Room(Command::CallAct { act })
}

fn focused(h: &Harness<'_, Window>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_focused()
}

#[test]
fn whoever_leads_the_call_deals_people_into_groups() {
    for size in [[1100.0, 700.0], [360.0, 640.0]] {
        let mut h = in_call(size, true, true);
        key(&mut h, "Small groups");
        assert!(focused(&h, "More groups"), "{size:?}");
        key(&mut h, "More groups");
        assert!(h.query_by_label("3 groups").is_some());
        // Cy goes along with Bo.
        key(&mut h, CY);
        h.get_by_label("Group 1").click_accesskit();
        h.run_steps(4);
        key(&mut h, "How long");
        h.get_by_label("10 minutes").click_accesskit();
        h.run_steps(4);
        let asked = key(&mut h, "Split the call");
        assert_eq!(asked, [act(CallAct::Split { minutes: 10, places: placed(&[(BO, 1), (CY, 1), (GUS, 3)]) })], "{size:?}");
        assert!(h.query_by_label("Split the call").is_none() && focused(&h, "Small groups"), "{size:?}");
    }
}

#[test]
fn people_are_moved_and_brought_back_while_it_is_split() {
    let mut h = in_call([1100.0, 700.0], true, true);
    told(&mut h, now(true, Some((0, &[(BO, 1), (GUS, 2)]))));
    key(&mut h, "Small groups");
    assert!(focused(&h, "Bring everybody back"));
    key(&mut h, "Guest Gus");
    h.get_by_label("Group 1").click_accesskit();
    h.run_steps(4);
    assert_eq!(h.state_mut().take_actions(), [act(CallAct::Place { person: GUS.into(), group: 1 })]);
    // To visit one.
    key(&mut h, "You");
    h.get_by_label("Group 3").click_accesskit();
    h.run_steps(4);
    assert_eq!(h.state_mut().take_actions(), [act(CallAct::Place { person: ME.into(), group: 3 })]);
    assert_eq!(key(&mut h, "Bring everybody back"), [act(CallAct::Split { minutes: 0, places: Vec::new() })]);
}

#[test]
fn everybody_reads_and_hears_where_they_are() {
    let mut h = in_call([1100.0, 700.0], false, true);
    assert!(h.query_by_label("Small groups").is_none(), "Ana does not lead it");
    told(&mut h, now(false, Some((5, &[(ME, 2), (BO, 1), (GUS, 2)]))));
    let text = "You are in group 2 with Guest Gus. Only this group hears and sees you. Everybody is together again in 5 minutes.";
    assert_eq!(h.state().announcement(), Some(text));
    assert!(h.query_all_by_label(text).count() > 1, "it stays in the bar");
    told(&mut h, now(false, Some((4, &[(ME, 2), (BO, 1), (GUS, 2)]))));
    assert_eq!(h.state().announcement(), Some(text), "not every minute");
    told(&mut h, now(false, Some((1, &[(ME, 2), (BO, 1), (GUS, 2)]))));
    assert_eq!(h.state().announcement(), Some("The small groups have 1 minute left."));

    assert_eq!(key(&mut h, "Leave the group"), [act(CallAct::Place { person: ME.into(), group: 0 })]);
    told(&mut h, now(false, Some((1, &[(BO, 1), (GUS, 2)]))));
    assert!(h.query_by_label("Leave the group").is_none());
    assert!(h.state().announcement().unwrap().starts_with("The call is split into small groups, and you are in none."));
    assert!(focused(&h, "React"));
    told(&mut h, now(false, None));
    assert_eq!(h.state().announcement(), Some("Everybody is together again."));
}

#[test]
fn a_hand_says_in_which_group_it_is_and_an_older_server_shows_nothing() {
    let mut h = in_call([1100.0, 700.0], true, true);
    let groups = Some(CallGroups { minutes: 0, places: placed(&[(BO, 2)]) });
    told(&mut h, Update::CallNow(CallNow { leads: true, hands: vec![BO.into(), CY.into()], groups, ..Default::default() }));
    assert!(h.query_by_label_contains(&format!("Hands up: {BO} (group 2), {CY}.")).is_some());
    let h = in_call([1100.0, 700.0], true, false);
    assert!(h.query_by_label("Small groups").is_none());
}
