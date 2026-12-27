//! T492 in the window: what a search found shows page after page, where to look can be chosen, a message opens in its room,
//! and the focus goes where it is expected; on a phone the search has a page of its own.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::find::{Ask, Found, Place, Scope};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const WIDE: [f32; 2] = [1100.0, 700.0];
const PHONE: [f32; 2] = [390.0, 700.0];

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let rooms = ["general", "old-talk"].map(str::to_owned).to_vec();
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms });
    h.state_mut().apply(Update::FindOffered(true));
    h.run();
    h.state_mut().take_actions();
    h
}

fn message(room: &str, cursor: u64, text: &str) -> Found {
    let place = Place { sent_ms: 1_800_000_000_000 + cursor, room: room.into(), cursor };
    Found { place, author: BO.into(), snippet: text.into() }
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn key(h: &mut Harnessed, key: Key) {
    h.key_press(key);
    h.run();
}

fn told(h: &mut Harnessed, ask: &Ask, found: Vec<Found>, more: bool) {
    h.state_mut().apply(Update::Found { ask: ask.clone(), answer: Ok((found, more)) });
    h.run();
}

/// What was asked since the last time.
#[track_caller]
fn asked(h: &mut Harnessed) -> Ask {
    let mut asked: Vec<Ask> = h
        .state_mut()
        .take_actions()
        .into_iter()
        .filter_map(|action| if let Action::Room(Command::Find(ask)) = action { Some(ask) } else { None })
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    asked.remove(0)
}

fn search(h: &mut Harnessed, words: &str) -> Ask {
    h.get_by_label("Search messages").focus();
    h.run();
    h.get_by_label("Search messages").type_text(words);
    h.run();
    key(h, Key::Enter);
    asked(h)
}

#[track_caller]
fn assert_focused(h: &Harnessed, label: &str) {
    assert!(h.get_by_label(label).accesskit_node().is_focused(), "{label} has no focus");
}

#[test]
fn older_messages_join_the_list_and_one_opens_in_its_room() {
    let mut h = window(WIDE);
    let first = search(&mut h, " plan ");
    assert_eq!(first, Ask { query: "plan".into(), ..Ask::default() });
    h.get_by_label("Searching…");
    told(&mut h, &first, vec![message("general", 9, "the plan"), message("old-talk", 7, "a plan")], true);
    h.get_by_label("The newest 2 messages.");

    h.get_by_label("Show older messages").focus();
    h.run();
    key(&mut h, Key::Enter);
    let next = asked(&mut h);
    assert_eq!(next, Ask { after: Some(message("old-talk", 7, "").place), ..first.clone() });
    // The first page again, late: it is not what was asked for now.
    told(&mut h, &first, vec![message("general", 9, "the plan")], false);
    told(&mut h, &next, vec![message("general", 3, "an older plan")], false);
    h.run();
    h.get_by_label("3 messages.");
    assert!(h.query_by_label("Show older messages").is_none());
    let older = h.get_by_label_contains("an older plan");
    assert!(older.accesskit_node().is_focused(), "the first of the older ones");

    key(&mut h, Key::Enter);
    assert_eq!(h.state().selected_room(), Some("general"));
    assert!(h.query_by_label("Close search").is_none());
}

#[test]
fn where_to_look_is_a_choice() {
    let mut h = window(WIDE);
    let first = search(&mut h, "plan");
    told(&mut h, &first, vec![], false);
    h.get_by_label("No messages match.");
    assert!(h.query_by_label("Archived rooms").is_none(), "there is no archive");

    press(&mut h, "Only in general");
    let here = asked(&mut h);
    assert_eq!(here, Ask { room: Some("general".into()), ..first.clone() });
    // The answer for all rooms comes late.
    told(&mut h, &first, vec![message("old-talk", 7, "a plan")], false);
    h.get_by_label("Searching…");
    h.state_mut().apply(Update::Found { ask: here.clone(), answer: Err("Not connected.".into()) });
    h.run();
    h.get_by_label("Not connected.");
    press(&mut h, "Try again");
    assert_eq!(asked(&mut h), here);

    h.state_mut().apply(Update::Archive { room: "old-talk".to_owned(), times: Vec::new() });
    h.run();
    press(&mut h, "Archived rooms");
    let archive = asked(&mut h);
    assert_eq!(archive, Ask { scope: Scope::Archive, ..first.clone() });
    told(&mut h, &archive, vec![message("old-talk", 7, "a plan")], false);
    assert!(h.query_by_label_contains("in old-talk (archive), ").is_some());

    key(&mut h, Key::Escape);
    assert!(h.query_by_label("Close search").is_none());
    assert_focused(&h, "Search messages");
}

#[test]
fn another_room_from_the_list_takes_its_place() {
    let mut h = window(WIDE);
    let first = search(&mut h, "plan");
    told(&mut h, &first, vec![message("general", 9, "the plan")], false);
    press(&mut h, "old-talk");
    assert_eq!(h.state().selected_room(), Some("old-talk"));
    assert!(h.query_by_label("Close search").is_none());
}

#[test]
fn a_phone_has_a_page_for_it() {
    let mut h = window(PHONE);
    press(&mut h, "Search");
    h.run();
    assert_focused(&h, "Search messages");
    let first = search(&mut h, "plan");
    told(&mut h, &first, vec![message("general", 9, "the plan")], false);
    h.get_by_label("1 message.");
    key(&mut h, Key::BrowserBack);
    h.run();
    assert_focused(&h, "Search");

    press(&mut h, "Search");
    assert!(h.query_by_label("1 message.").is_none());
    let first = search(&mut h, "plan");
    told(&mut h, &first, vec![message("general", 9, "the plan")], false);
    h.get_by_label_contains("the plan").click();
    h.run();
    assert_eq!(h.state().selected_room(), Some("general"));
    h.get_by_label("< Chats");
}

#[test]
fn a_server_without_it_is_asked_the_old_way() {
    let mut h = window(WIDE);
    h.state_mut().apply(Update::FindOffered(false));
    h.get_by_label("Search messages").focus();
    h.run();
    h.get_by_label("Search messages").type_text("plan");
    h.run();
    key(&mut h, Key::Enter);
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::Search { query: "plan".into() })]);
}
