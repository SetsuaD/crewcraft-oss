//! T513 in the window: who is out of office is said above the message box, in the room list and in Members; the person says it
//! of themself in a dialog, by keyboard, and what cannot be is not sent.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::presence::{Absence, Choice, Presence, Shown, State};
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
/// A Friday, 08:00 in UTC and 10:00 in the clock's time zone.
const NOW: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2], offered: bool) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_clock(Clock { now_ms: || NOW, offset_seconds: |_| 7200 });
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: ["general", "dm-bo", "dm-cy"].map(str::to_owned).to_vec() });
    let labels = BTreeMap::from([("dm-bo".to_owned(), BO.to_owned()), ("dm-cy".to_owned(), CY.to_owned())]);
    h.state_mut().apply(Update::Directs { offered: true, labels });
    h.state_mut().apply(Update::PresenceOffered(true));
    h.state_mut().apply(Update::AbsencesOffered(offered));
    h.run();
    h
}

fn told(h: &mut Harnessed, absence: Option<Absence>, absent: &[&str]) {
    let own = Shown { state: State::Available, text: String::new(), until_ms: 0 };
    let trip = Absence { from_ms: NOW - DAY, until_ms: NOW + DAY, text: "Ask Cy about orders.".into() };
    let absent = absent.iter().map(|person| ((*person).to_owned(), trip.clone())).collect();
    h.state_mut().apply(Update::Presence(Some(Presence { choice: Choice::Automatic, own, people: Vec::new(), absence, absent })));
    h.run();
}

fn sent(h: &mut Harnessed) -> Vec<Option<Absence>> {
    let actions = h.state_mut().take_actions();
    actions.into_iter().filter_map(|action| if let Action::Room(Command::SetAbsence { absence }) = action { Some(absence) } else { None }).collect()
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn write(h: &mut Harnessed, label: &str, text: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_label(label).type_text(text);
    h.run();
}

#[test]
fn whoever_writes_to_them_is_told_first() {
    let mut h = window([1100.0, 800.0], true);
    let notice = format!("{BO} is out of office until 2027-01-16 10:00. Ask Cy about orders.");
    told(&mut h, None, &["Bo@example.org"]);
    assert!(h.get_by_label_contains("is out of office until").rect().bottom() <= h.get_by_label("Message").rect().top());
    h.get_by_label(&format!("{CY}, offline"));
    press(&mut h, &format!("{BO}, offline, out of office"));
    h.get_by_label(&notice.replacen('b', "B", 1));

    // In a room only of those the message mentions, by their address or their name before the @.
    told(&mut h, None, &[BO]);
    press(&mut h, "general");
    assert!(h.query_by_label_contains("is out of office").is_none());
    for text in [format!("@{BO} can you look?"), "@bo look".to_owned()] {
        write(&mut h, "Message", &text);
        h.get_by_label(&notice);
    }
    write(&mut h, "Message", "bo look");
    assert!(h.query_by_label_contains("is out of office").is_none());

    h.state_mut().apply(Update::MembersOffered(true));
    h.run();
    press(&mut h, "Members");
    let people = vec![(ME.to_owned(), MemberRole::Owner), (BO.to_owned(), MemberRole::Member)];
    h.state_mut()
        .apply(Update::Members { room: "general".into(), members: Members { people, more: false, mine: MemberRole::Owner, changes: Changes::Any } });
    h.run();
    h.get_by_label_contains("member. Offline. Out of office until 2027-01-16 10:00");
    assert!(h.query_by_label_contains("(you), owner. Available. Out").is_none());

    told(&mut h, None, &[]);
    assert!(h.query_by_label_contains("ut of office").is_none(), "they are back");
}

#[test]
fn many_who_are_mentioned_do_not_fill_the_window() {
    let mut h = window([1100.0, 800.0], true);
    let people: Vec<String> = (1..=5).map(|number| format!("p{number}@example.org")).collect();
    told(&mut h, None, &people.iter().map(String::as_str).collect::<Vec<_>>());
    press(&mut h, "general");
    write(&mut h, "Message", "@p1 @p2 @p3 @p4 @p5 ");
    let notice = h.get_by_label_contains("p3@example.org is out of office");
    let said = notice.accesskit_node().label().or_else(|| notice.accesskit_node().value()).unwrap();
    assert!(said.ends_with("2 more are out of office.") && !said.contains("p4@"), "{said}");
}

#[test]
fn it_is_set_changed_and_ended_by_keyboard() {
    let mut h = window([1100.0, 800.0], true);
    told(&mut h, None, &[]);
    press(&mut h, "Status: Available");
    h.get_by_label("Out of office...").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.query_by_label("Your status").is_none());
    assert!(h.get_by_label("From, in your time zone").accesskit_node().is_focused());

    // From now until Monday morning, unless they say something else.
    write(&mut h, "What to tell them, such as who helps meanwhile", "  Back\u{202e}  on Monday ");
    h.key_press(Key::Enter);
    h.run();
    // Monday 08:00 is 06:00 in UTC.
    let weekend = Absence { from_ms: NOW, until_ms: NOW + 3 * DAY - 2 * HOUR, text: "Back on Monday".into() };
    assert_eq!(sent(&mut h), [Some(weekend.clone())]);
    press(&mut h, "Save");
    h.get_by_label("Until, in your time zone").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(sent(&mut h), [], "one is on its way");
    h.state_mut().apply(Update::AbsenceSet(Err("The server does not take these times.".into())));
    h.run();
    h.get_by_label("The server does not take these times.");
    for (until, says) in [
        ("Monday", "Write the date and the time like this: 2027-01-15 10:00"),
        ("2027-01-15 09:00", "The end has passed."),
        ("2028-02-01 08:00", "The end can be a year ahead at most."),
    ] {
        write(&mut h, "Until, in your time zone", until);
        press(&mut h, "Save");
        h.get_by_label(says);
    }
    press(&mut h, "Tomorrow at 08:00");
    write(&mut h, "From, in your time zone", "2027-01-16 08:00");
    press(&mut h, "Save");
    h.get_by_label("The end must be after the start.");
    assert_eq!(sent(&mut h), []);
    write(&mut h, "From, in your time zone", "2027-01-15 12:00");
    press(&mut h, "Save");
    let later = Absence { from_ms: NOW + 2 * HOUR, until_ms: NOW + 22 * HOUR, text: "Back on Monday".into() };
    assert_eq!(sent(&mut h), [Some(later.clone())]);
    told(&mut h, Some(later.clone()), &[]);
    h.state_mut().apply(Update::AbsenceSet(Ok(())));
    h.run();
    h.run();
    h.get_by_label("You will be out of office from 2027-01-15 12:00 until 2027-01-16 08:00.");
    // It has not begun.
    assert!(h.get_by_label("Status: Available").accesskit_node().is_focused());

    told(&mut h, Some(weekend.clone()), &[]);
    press(&mut h, "Status: Available, out of office");
    press(&mut h, "Out of office...");
    press(&mut h, "Save");
    assert_eq!(sent(&mut h), [Some(weekend)], "it stands there as it was set");
    h.state_mut().apply(Update::AbsenceSet(Err(String::new())));
    h.run();
    press(&mut h, "I am back");
    assert_eq!(sent(&mut h), [None]);
    told(&mut h, None, &[]);
    h.state_mut().apply(Update::AbsenceSet(Ok(())));
    h.run();
    h.get_by_label("You are not out of office any more.");
    assert!(h.query_by_label("Save").is_none());
}

#[test]
fn escape_changes_nothing_and_an_older_server_offers_nothing() {
    let mut h = window([1100.0, 800.0], true);
    told(&mut h, None, &[]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("out of office");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    h.run();
    h.get_by_label("From, in your time zone");
    assert!(h.query_by_label("I am back").is_none());
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Save").is_none());
    assert_eq!(sent(&mut h), []);

    let mut old = window([1100.0, 800.0], false);
    told(&mut old, None, &[]);
    press(&mut old, "Status: Available");
    old.get_by_label("Save");
    assert!(old.query_by_label("Out of office...").is_none());
}

#[test]
fn on_a_phone_the_dialog_and_the_notice_fit() {
    let mut h = window([390.0, 700.0], true);
    told(&mut h, None, &[BO]);
    press(&mut h, &format!("{BO}, offline, out of office"));
    let (notice, message) = (h.get_by_label_contains("is out of office").rect(), h.get_by_label("Message").rect());
    assert!(notice.left() >= 0.0 && notice.right() <= 390.0 && notice.bottom() <= message.top(), "{notice} {message}");
    h.key_press(Key::BrowserBack);
    h.run();
    press(&mut h, "Account");
    press(&mut h, "Status: Available");
    press(&mut h, "Out of office...");
    let field = h.get_by_label("What to tell them, such as who helps meanwhile").rect();
    assert!(field.left() >= 0.0 && field.right() <= 390.0, "{field}");
    for label in ["Save", "Cancel", "Tomorrow at 08:00"] {
        let button = h.get_by_label(label).rect();
        assert!(button.height() >= 44.0 && button.right() <= 390.0 && button.bottom() <= 700.0, "{label} {button}");
    }
}
