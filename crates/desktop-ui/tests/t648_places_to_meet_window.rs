//! T648: places to meet, in the window: the week says where a meeting is, a page books a place for it and those after it, and an
//! administrator changes the list. By keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::later::Every;
use crewcraft_client_core::series::{Occurrence, SeriesAct};
use crewcraft_client_core::venues::{Venue, VenueAnswer, VenueAsk};
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ROOM: &str = "general";
/// Monday 2026-11-23 00:00 UTC, and Thursday of that week at 12:20 UTC.
const MONDAY: u64 = 1_795_392_000_000;
const NOW: u64 = 1_795_695_600_000;
const DAY: u64 = 24 * 60 * 60 * 1000;
/// Thursday at 15:00.
const START: u64 = MONDAY + 3 * DAY + 15 * 60 * 60 * 1000;

/// The clock shows UTC.
fn window(size: [f32; 2]) -> Harness<'static, Window> {
    let mut state = Window::new();
    state.set_clock(Clock { now_ms: || NOW, offset_seconds: |_| 0 });
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), state);
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec![ROOM.to_owned()] });
    let details = [(ROOM.to_owned(), ("General".to_owned(), String::new()))].into();
    h.state_mut().apply(Update::RoomDetails { offered: true, details });
    h.run();
    h.state_mut().take_actions();
    h
}

fn listed(id: u64, title: &str, owner: &str) -> Meeting {
    Meeting {
        id,
        room: ROOM.into(),
        version: 1,
        owner: owner.into(),
        audience: Audience::Staff,
        start_ms: START,
        duration: 45,
        title: title.into(),
        agenda: String::new(),
        state: MeetingState::Scheduled,
    }
}

fn week(meetings: Vec<Meeting>) -> Update {
    Update::Meetings { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY, now_ms: NOW, meetings, more: false }
}

/// Open the Calendar from the app bar and give it this week with `meetings`.
fn calendar(meetings: Vec<Meeting>) -> Harness<'static, Window> {
    let mut h = window([1100.0, 760.0]);
    h.state_mut().apply(Update::SeriesOffered(true));
    h.state_mut().apply(Update::VenuesOffered(true));
    h.get_by_label("Calendar").click();
    h.run();
    assert_eq!(h.state_mut().take_actions(), vec![Action::Room(Command::ListMeetings { weeks: 0 })]);
    h.state_mut().apply(week(meetings));
    h.run();
    h
}

fn press(h: &mut Harness<'static, Window>, role: Role, label: &str, key: Key) {
    h.get_by_role_and_label(role, label).focus();
    h.run();
    h.key_press(key);
    h.run();
}

/// What the window asked about meetings since it was last looked at.
fn asked(h: &mut Harness<'static, Window>) -> Vec<Command> {
    h.state_mut().take_actions().into_iter().filter_map(|action| if let Action::Room(command) = action { Some(command) } else { None }).collect()
}

fn told(h: &mut Harness<'static, Window>, ask: VenueAsk, answer: VenueAnswer) {
    h.state_mut().apply(Update::Venues { ask, answer: Ok(answer) });
    h.run();
}

fn venue(id: u32, name: &str, seats: u16, booked: u32) -> Venue {
    Venue { id, name: name.to_owned(), seats, booked }
}

const NORTH: u32 = 1;
const SOUTH: u32 = 2;

fn both(may_change: bool) -> VenueAnswer {
    VenueAnswer::All { venues: vec![venue(NORTH, "North room", 8, 2), venue(SOUTH, "South room", 0, 0)], may_change }
}

/// This week's calendar with Round and Budget, which is in the north room.
fn with_both(may_change: bool) -> Harness<'static, Window> {
    let mut h = calendar(vec![listed(7, "Round", ME), listed(3, "Budget", BO)]);
    told(&mut h, VenueAsk::List, both(may_change));
    told(&mut h, VenueAsk::Between { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY }, VenueAnswer::Booked(vec![(3, NORTH)]));
    h
}

fn free(meetings: &[u64]) -> VenueAsk {
    VenueAsk::Free { meetings: meetings.to_vec() }
}

fn book(venue: Option<u32>, meetings: &[u64]) -> VenueAsk {
    VenueAsk::Book { venue, meetings: meetings.to_vec() }
}

fn chosen(h: &Harness<'static, Window>, label: &str) -> bool {
    h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

fn asks(h: &mut Harness<'static, Window>) -> Vec<VenueAsk> {
    asked(h).into_iter().filter_map(|command| if let Command::Venues { ask } = command { Some(ask) } else { None }).collect()
}

/// Type `text` in the place of what the field `label` has.
fn typed(h: &mut Harness<'static, Window>, label: &str, text: &str) {
    h.get_by_role_and_label(Role::TextInput, label).focus();
    h.run();
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, label).type_text(text);
    h.run();
}

#[test]
fn a_place_is_booked_for_a_meeting_and_changed_when_somebody_was_faster() {
    let mut h = with_both(false);
    h.get_by_label("Place: North room");
    press(&mut h, Role::Button, "Place for Round", Key::Enter);
    assert!(h.get_by_label("Back to the calendar").is_focused());
    assert_eq!(asks(&mut h), [VenueAsk::List, VenueAsk::Of { meetings: vec![7] }, free(&[7])]);
    h.get_by_label("Reading which places are free…");
    told(&mut h, VenueAsk::Of { meetings: vec![7] }, VenueAnswer::Booked(vec![]));
    told(&mut h, free(&[7]), VenueAnswer::Free(vec![(NORTH, 0), (SOUTH, 1)]));
    assert!(chosen(&h, "No place"));
    assert!(h.get_by_label("North room, 8 seats: taken").accesskit_node().is_disabled());

    press(&mut h, Role::RadioButton, "South room: free", Key::Space);
    assert_eq!(asks(&mut h), [book(Some(SOUTH), &[7])]);
    assert!(chosen(&h, "No place"), "until the server says so");
    h.state_mut().apply(Update::Venues { ask: book(Some(SOUTH), &[7]), answer: Err("That place is taken at that time.".into()) });
    h.run();
    h.get_by_label("That place is taken at that time.");
    assert_eq!(asks(&mut h), [free(&[7])], "what is free is read again");
    told(&mut h, free(&[7]), VenueAnswer::Free(vec![(NORTH, 1), (SOUTH, 0)]));
    press(&mut h, Role::RadioButton, "North room, 8 seats: free", Key::Space);
    assert_eq!(asks(&mut h), [book(Some(NORTH), &[7])]);
    told(&mut h, book(Some(NORTH), &[7]), VenueAnswer::Booked(vec![(7, NORTH)]));
    h.get_by_label("The meeting is in North room.");
    assert!(chosen(&h, "North room, 8 seats: booked"));
    assert!(h.get_by_label("North room, 8 seats: booked").is_focused());

    h.key_press(Key::Escape);
    h.run();
    assert!(h.get_by_label("Place for Round").is_focused());
    assert_eq!(h.query_all_by_label("Place: North room").count(), 2);
}

#[test]
fn a_place_is_booked_for_those_after_it_too_and_given_back() {
    let mut h = with_both(false);
    press(&mut h, Role::Button, "Place for Round", Key::Enter);
    let all = [7, 8, 9].map(|meeting| Occurrence { meeting, version: 1, start_ms: START + (meeting - 7) * 7 * DAY, every: Every::Week });
    h.state_mut().apply(Update::Series { act: SeriesAct::From { meeting: 7 }, answer: Ok(all.into()) });
    told(&mut h, free(&[7]), VenueAnswer::Free(vec![(NORTH, 1), (SOUTH, 1)]));
    asks(&mut h);
    press(&mut h, Role::RadioButton, "This meeting and the 2 after it", Key::Space);
    let those = [7, 8, 9];
    assert_eq!(asks(&mut h).pop(), Some(free(&those)));
    told(&mut h, free(&[7]), VenueAnswer::Free(vec![(NORTH, 1), (SOUTH, 1)]));
    assert!(h.query_by_label_contains("South room").is_none(), "an answer about fewer of them");
    told(&mut h, free(&those), VenueAnswer::Free(vec![(NORTH, 2), (SOUTH, 3)]));
    h.get_by_label("South room: free");
    press(&mut h, Role::RadioButton, "North room, 8 seats: free for 2 of 3", Key::Space);
    assert_eq!(asks(&mut h), [book(Some(NORTH), &those)]);
    told(&mut h, book(Some(NORTH), &those), VenueAnswer::Booked(vec![(7, NORTH), (9, NORTH)]));
    h.get_by_label("2 of 3 meetings are in North room, because it is taken at the time of the rest.");
    assert!(!chosen(&h, "North room, 8 seats: free for 2 of 3") && !chosen(&h, "No place"), "some are there and some are nowhere");
    press(&mut h, Role::RadioButton, "No place", Key::Space);
    assert_eq!(asks(&mut h), [book(None, &those)]);
    told(&mut h, book(None, &those), VenueAnswer::Booked(vec![]));
    h.get_by_label("The 3 meetings have no place.");
    assert!(chosen(&h, "No place"));
}

#[test]
fn an_administrator_changes_the_list() {
    let mut h = with_both(true);
    press(&mut h, Role::Button, "Places to meet", Key::Enter);
    assert!(h.get_by_label("Back to the calendar").is_focused());
    assert_eq!(asks(&mut h), [VenueAsk::List]);
    h.get_by_label("North room, 8 seats, 2 meetings to come");
    h.get_by_label("South room, no meetings to come");

    typed(&mut h, "Name", " Attic ");
    typed(&mut h, "Seats (if you know)", "many");
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label("Write how many seats it has as a number, or nothing.");
    assert_eq!(asks(&mut h), []);
    typed(&mut h, "Seats (if you know)", "4");
    h.key_press(Key::Enter);
    h.run();
    let add = VenueAsk::Add { name: "Attic".into(), seats: 4 };
    assert_eq!(asks(&mut h), std::slice::from_ref(&add));
    h.state_mut().apply(Update::Venues { ask: add.clone(), answer: Err("Another place has that name.".into()) });
    h.run();
    h.get_by_label("Another place has that name.");
    assert!(h.get_by_role_and_label(Role::TextInput, "Name").value().is_some_and(|name| name.contains("Attic")), "what was typed stays");
    let more = |venues: Vec<Venue>| VenueAnswer::All { venues, may_change: true };
    told(&mut h, add, more(vec![venue(3, "Attic", 4, 0), venue(NORTH, "North room", 8, 2)]));
    h.get_by_label("Added Attic.");
    assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused(), "for the next one");

    press(&mut h, Role::Button, "Change Attic", Key::Enter);
    assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused());
    typed(&mut h, "Name", "Loft");
    press(&mut h, Role::Button, "Save", Key::Enter);
    let change = VenueAsk::Change { venue: 3, name: "Loft".into(), seats: 4 };
    assert_eq!(asks(&mut h), std::slice::from_ref(&change));
    told(&mut h, change, more(vec![venue(3, "Loft", 4, 0), venue(NORTH, "North room", 8, 2)]));
    assert!(h.get_by_label("Change Loft").is_focused());

    press(&mut h, Role::Button, "Remove North room", Key::Enter);
    h.get_by_label("Remove North room? 2 meetings to come then have no place.");
    assert!(h.get_by_label("Keep it").is_focused(), "the safe answer");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.get_by_label("Remove North room").is_focused());
    press(&mut h, Role::Button, "Remove North room", Key::Enter);
    press(&mut h, Role::Button, "Yes, remove it", Key::Enter);
    assert_eq!(asks(&mut h), [VenueAsk::Remove { venue: NORTH }]);
    told(&mut h, VenueAsk::Remove { venue: NORTH }, more(vec![venue(3, "Loft", 4, 0)]));
    h.get_by_label("The place is removed.");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.get_by_label("Places to meet").is_focused());
    assert!(h.query_by_label("Place: North room").is_none());
}

#[test]
fn others_read_the_list_and_nobody_is_offered_what_is_not_there() {
    let mut h = with_both(false);
    press(&mut h, Role::Button, "Places to meet", Key::Enter);
    h.get_by_label("South room, no meetings to come");
    assert!(h.query_by_label("Change South room").is_none() && h.query_by_label("Add a place").is_none());

    let mut h = calendar(vec![listed(7, "Round", ME)]);
    told(&mut h, VenueAsk::List, VenueAnswer::All { venues: vec![], may_change: false });
    assert!(h.query_by_label("Place for Round").is_none() && h.query_by_label("Places to meet").is_none());
    told(&mut h, VenueAsk::List, VenueAnswer::All { venues: vec![], may_change: true });
    assert!(h.query_by_label("Place for Round").is_none());
    h.get_by_label("Places to meet");
}
