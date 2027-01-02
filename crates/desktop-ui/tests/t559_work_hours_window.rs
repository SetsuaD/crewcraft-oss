//! T559 in the window: whoever writes to somebody outside their working hours is told first, Members says when each person
//! works, and the person gives their own hours in a dialog, by keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::presence::{Absence, Choice, Presence, Shown, State};
use crewcraft_client_core::work_hours::{AllHours, Hours};
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::members::{Changes, MemberRole, Members};
use crewcraft_ui_model::Command;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
/// Friday 2027-01-15, 08:00 in UTC and 10:00 in the clock's time zone.
const NOW: u64 = 1_800_000_000_000;
const DAY: u64 = 86_400_000;
/// Works here and now.
const WEEK: Hours = Hours { days: 0b1_1111, from: 8 * 60, to: 17 * 60, offset: 120 };
/// It is 02:00 where they are; they begin at 14:00 in UTC, 16:00 here.
const FAR: Hours = Hours { offset: -360, ..WEEK };

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_clock(Clock { now_ms: || NOW, offset_seconds: |_| 7200 });
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: ["general", "dm-bo", "dm-cy"].map(str::to_owned).to_vec() });
    let labels = BTreeMap::from([("dm-bo".to_owned(), BO.to_owned()), ("dm-cy".to_owned(), CY.to_owned())]);
    h.state_mut().apply(Update::Directs { offered: true, labels });
    h.state_mut().apply(Update::PresenceOffered(true));
    h.state_mut().apply(Update::WorkHoursOffered(true));
    present(&mut h, &[]);
    h
}

fn present(h: &mut Harnessed, absent: &[&str]) {
    let own = Shown { state: State::Available, text: String::new(), until_ms: 0 };
    let trip = Absence { from_ms: NOW - DAY, until_ms: NOW + DAY, text: String::new() };
    let absent = absent.iter().map(|person| ((*person).to_owned(), trip.clone())).collect();
    h.state_mut().apply(Update::Presence(Some(Presence { choice: Choice::Automatic, own, people: Vec::new(), absence: None, absent })));
    h.run();
}

fn told(h: &mut Harnessed, own: Option<Hours>, people: &[(&str, Hours)]) {
    let people = people.iter().map(|(person, hours)| ((*person).to_owned(), *hours)).collect();
    h.state_mut().apply(Update::WorkHours(AllHours { own, people }));
    h.run();
}

fn sent(h: &mut Harnessed) -> Vec<Option<Hours>> {
    let actions = h.state_mut().take_actions();
    actions.into_iter().filter_map(|action| if let Action::Room(Command::SetWorkHours { hours }) = action { Some(hours) } else { None }).collect()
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

fn enter(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

#[test]
fn whoever_writes_to_them_outside_their_hours_is_told_first() {
    let mut h = window([1100.0, 800.0]);
    let notice = format!("{BO} is outside their working hours until 16:00.");
    told(&mut h, Some(FAR), &[(BO, FAR), (CY, WEEK)]);
    press(&mut h, &format!("{BO}, offline"));
    let line = h.get_by_label(&notice).rect();
    assert!(line.bottom() <= h.get_by_label("Message").rect().top());
    press(&mut h, &format!("{CY}, offline"));
    assert!(h.query_by_label_contains("outside their working hours").is_none(), "Cy works now");

    // In a room only of those the message mentions.
    press(&mut h, "general");
    assert!(h.query_by_label_contains("outside their working hours").is_none());
    write(&mut h, "Message", "@cy and @bo look");
    h.get_by_label(&notice);

    h.state_mut().apply(Update::MembersOffered(true));
    h.run();
    press(&mut h, "Members");
    let people = [ME, BO, CY].map(|person| (person.to_owned(), MemberRole::Member)).to_vec();
    h.state_mut()
        .apply(Update::Members { room: "general".into(), members: Members { people, more: false, mine: MemberRole::Member, changes: Changes::Any } });
    h.run();
    h.get_by_label_contains("member. Offline. Works Monday to Friday, 08:00 to 17:00 (it is 02:00 there)");
    let cy = h.get_by_label_contains("cy@example.org, member");
    let said = cy.accesskit_node().label().or_else(|| cy.accesskit_node().value()).unwrap();
    assert!(said.ends_with("Works Monday to Friday, 08:00 to 17:00"), "{said}");

    // Away for days says more than away for the night.
    present(&mut h, &[BO]);
    assert!(h.query_by_label(&notice).is_none());
    h.get_by_label_contains(&format!("{BO} is out of office until"));
    present(&mut h, &[]);
    h.get_by_label(&notice);
    told(&mut h, None, &[]);
    assert!(h.query_by_label_contains("outside their working hours").is_none());
}

#[test]
fn many_who_are_mentioned_do_not_fill_the_window() {
    let mut h = window([1100.0, 800.0]);
    let people: Vec<String> = (1..=5).map(|number| format!("p{number}@example.org")).collect();
    told(&mut h, None, &people.iter().map(|person| (person.as_str(), FAR)).collect::<Vec<_>>());
    press(&mut h, "general");
    write(&mut h, "Message", "@p1 @p2 @p3 @p4 @p5 ");
    let notice = h.get_by_label_contains("p3@example.org is outside");
    let said = notice.accesskit_node().label().or_else(|| notice.accesskit_node().value()).unwrap();
    assert!(said.ends_with("2 more are outside their working hours.") && !said.contains("p4@"), "{said}");
}

#[test]
fn they_are_given_changed_and_taken_back_by_keyboard() {
    let mut h = window([1100.0, 800.0]);
    told(&mut h, None, &[]);
    press(&mut h, "Status: Available");
    enter(&mut h, "Working hours...");
    assert!(h.query_by_label("Your status").is_none());
    assert!(h.get_by_label("Monday").accesskit_node().is_focused());
    assert!(h.query_by_label("Show none").is_none(), "there are none");

    // Monday to Friday, 08:00 to 17:00, unless they say something else.
    h.key_press(Key::Space);
    h.run();
    press(&mut h, "Saturday");
    enter(&mut h, "Until");
    let given = Hours { days: 0b11_1110, ..WEEK };
    assert_eq!(sent(&mut h), [Some(given)]);
    enter(&mut h, "Until");
    press(&mut h, "Save");
    assert_eq!(sent(&mut h), [], "one is on its way");
    h.state_mut().apply(Update::WorkHoursSet(Err("The server does not take these hours.".into())));
    h.run();
    h.get_by_label("The server does not take these hours.");
    for (from, says) in [("eight", "Write a time like this: 08:00"), ("17:00", "The end must be another time than the start.")] {
        write(&mut h, "From", from);
        press(&mut h, "Save");
        h.get_by_label(says);
    }
    for day in ["Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"] {
        press(&mut h, day);
    }
    press(&mut h, "Save");
    h.get_by_label("Choose at least one day.");
    assert_eq!(sent(&mut h), []);
    press(&mut h, "Sunday");
    write(&mut h, "From", "22:00");
    write(&mut h, "Until", "6:00");
    press(&mut h, "Save");
    let nights = Hours { days: 1 << 6, from: 22 * 60, to: 6 * 60, offset: 120 };
    assert_eq!(sent(&mut h), [Some(nights)]);
    told(&mut h, Some(nights), &[]);
    h.state_mut().apply(Update::WorkHoursSet(Ok(())));
    h.run();
    h.run();
    h.get_by_label("Your working hours are set: Sunday, 22:00 to 06:00.");
    assert!(h.get_by_label("Status: Available").accesskit_node().is_focused());

    press(&mut h, "Status: Available");
    press(&mut h, "Working hours...");
    press(&mut h, "Save");
    assert_eq!(sent(&mut h), [Some(nights)], "they stand there as they were given");
    h.state_mut().apply(Update::WorkHoursSet(Err(String::new())));
    h.run();
    press(&mut h, "Show none");
    assert_eq!(sent(&mut h), [None]);
    told(&mut h, None, &[]);
    h.state_mut().apply(Update::WorkHoursSet(Ok(())));
    h.run();
    h.get_by_label("Others do not see working hours of yours any more.");
    assert!(h.query_by_label("Save").is_none());
}

#[test]
fn escape_changes_nothing_and_an_older_server_offers_nothing() {
    let mut h = window([1100.0, 800.0]);
    told(&mut h, None, &[]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("working hours");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    h.run();
    press(&mut h, "Monday");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Save").is_none());
    assert_eq!(sent(&mut h), []);

    // The connection comes back, to a server that does not keep them.
    told(&mut h, Some(WEEK), &[(BO, FAR)]);
    press(&mut h, &format!("{BO}, offline"));
    h.get_by_label_contains("outside their working hours");
    h.state_mut().apply(Update::WorkHoursOffered(false));
    h.run();
    assert!(h.query_by_label_contains("outside their working hours").is_none());
    press(&mut h, "Status: Available");
    h.get_by_label("Save");
    assert!(h.query_by_label("Working hours...").is_none());
}

#[test]
fn on_a_phone_the_dialog_and_the_notice_fit() {
    let mut h = window([390.0, 700.0]);
    told(&mut h, Some(WEEK), &[(BO, FAR)]);
    press(&mut h, &format!("{BO}, offline"));
    let (notice, message) = (h.get_by_label_contains("outside their working hours").rect(), h.get_by_label("Message").rect());
    assert!(notice.left() >= 0.0 && notice.right() <= 390.0 && notice.bottom() <= message.top(), "{notice} {message}");
    h.key_press(Key::BrowserBack);
    h.run();
    press(&mut h, "Account");
    press(&mut h, "Status: Available");
    let button = h.get_by_label("Working hours...").rect();
    assert!(button.height() >= 44.0 && button.right() <= 390.0, "{button}");
    press(&mut h, "Working hours...");
    for label in ["Monday", "Wednesday", "Sunday", "From", "Until", "Save", "Show none", "Cancel"] {
        let control = h.get_by_label(label).rect();
        assert!(control.height() >= 44.0 && control.left() >= 0.0 && control.right() <= 390.0 && control.bottom() <= 700.0, "{label} {control}");
    }
}
