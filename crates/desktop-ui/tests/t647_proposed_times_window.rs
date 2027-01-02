//! T647: another time for a meeting, in the window: the week says that somebody proposes one, the page of the answers takes
//! proposals, and whoever called the meeting moves it there. By keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::answers::{Answer, AnswerAct, Answered, Proposal, Tally};
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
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
    h.state_mut().apply(Update::AnswersOffered(true));
    h.state_mut().apply(Update::ProposedTimesOffered(true));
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

fn told(h: &mut Harness<'static, Window>, act: AnswerAct, answer: Result<Answered, String>) {
    h.state_mut().apply(Update::Answers { act, answer });
    h.run();
}

/// This week's calendar with Round, which Bo calls, and Budget, which I call, and what is proposed for both.
fn with_both(mine: Option<u64>) -> Harness<'static, Window> {
    let mut h = calendar(vec![listed(7, "Round", BO), listed(3, "Budget", ME)]);
    let (from_ms, to_ms) = (MONDAY, MONDAY + 5 * DAY);
    let tally = |meeting, mine| Tally { meeting, mine, yes: 1, maybe: 0, no: 0 };
    told(&mut h, AnswerAct::Between { from_ms, to_ms }, Ok(Answered::Tallies(vec![tally(7, None), tally(3, Some(Answer::Yes))])));
    let mine = mine.map(|start_ms| (7, ME, start_ms));
    told(&mut h, AnswerAct::ProposedBetween { from_ms, to_ms }, proposals([(3, BO, FRIDAY), (3, CY, FRIDAY)].into_iter().chain(mine)));
    h
}

/// Friday at 10:30.
const FRIDAY: u64 = MONDAY + 4 * DAY + 10 * 60 * 60 * 1000 + 30 * 60 * 1000;
const FIELD: &str = "Propose another start (your time, YYYY-MM-DD HH:MM)";

fn proposals(all: impl IntoIterator<Item = (u64, &'static str, u64)>) -> Result<Answered, String> {
    let one = |(meeting, person, start_ms): (u64, &str, u64)| Proposal { meeting, person: person.to_owned(), start_ms };
    Ok(Answered::Proposals { all: all.into_iter().map(one).collect(), more: false })
}

fn propose(start_ms: Option<u64>) -> AnswerAct {
    AnswerAct::Propose { meeting: 7, start_ms }
}

/// Open the answers of `title` and give them.
fn open(h: &mut Harness<'static, Window>, title: &str, meeting: u64) {
    press(h, Role::Button, &format!("Answers for {title}"), Key::Enter);
    assert!(asked(h).contains(&Command::Answers { act: AnswerAct::Proposed { meeting } }), "they are read again");
    let people = [(ME, None), (BO, Some(Answer::Yes)), (CY, None)].map(|(person, answer)| (person.to_owned(), answer)).into();
    told(h, AnswerAct::Of { meeting }, Ok(Answered::People { meeting, people, more: false }));
}

fn typed(h: &mut Harness<'static, Window>, text: &str) {
    h.get_by_label(FIELD).focus();
    h.run();
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    h.get_by_label(FIELD).type_text(text);
    h.run();
}

#[test]
fn somebody_proposes_another_time_and_takes_it_back() {
    let mut h = with_both(None);
    h.get_by_label("You have not answered. 1 yes.");
    open(&mut h, "Round", 7);
    assert!(h.query_by_label("Proposed times").is_none() && h.query_by_label("Take back what you proposed").is_none());
    typed(&mut h, "Friday");
    h.key_press(Key::Enter);
    h.run();
    h.get_by_label("Write the start as YYYY-MM-DD HH:MM.");
    assert_eq!(asked(&mut h), []);
    assert!(h.get_by_label(FIELD).is_focused());

    typed(&mut h, "2026-11-27 10:30");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(asked(&mut h), [Command::Answers { act: propose(Some(FRIDAY)) }]);
    assert!(h.query_by_label_contains("Write the start").is_none());
    told(&mut h, propose(Some(FRIDAY)), proposals([(7, ME, FRIDAY), (7, CY, FRIDAY), (7, BO, START + DAY)]));
    assert_eq!(h.state().announcement(), Some("You proposed 2026-11-27 10:30 for Round."));
    assert!(h.get_by_label(FIELD).is_focused());
    h.get_by_label("2026-11-27 10:30: ana@example.org, cy@example.org");
    h.get_by_label("2026-11-27 15:00: bo@example.org");
    assert!(h.query_by_label_contains("Move it to").is_none(), "only who called the meeting moves it from here");

    press(&mut h, Role::Button, "Take back what you proposed", Key::Enter);
    assert_eq!(asked(&mut h), [Command::Answers { act: propose(None) }]);
    told(&mut h, propose(None), proposals([(7, CY, FRIDAY)]));
    assert_eq!(h.state().announcement(), Some("You propose no other time for Round any more."));
    assert!(h.get_by_label(FIELD).is_focused(), "its button is gone");
    h.key_press(Key::Escape);
    h.run();
    h.get_by_label("You have not answered. 1 yes. 1 person proposes another time.");
    h.get_by_label("You come. 1 yes. 2 people propose another time.");
}

#[test]
fn a_refused_time_is_said() {
    let mut h = with_both(Some(FRIDAY));
    open(&mut h, "Round", 7);
    typed(&mut h, "2026-11-20 10:30");
    press(&mut h, Role::Button, "Propose", Key::Enter);
    let Some(Command::Answers { act }) = asked(&mut h).pop() else { panic!("nothing was asked") };
    told(&mut h, act, Err("Propose a time that is still to come.".into()));
    h.get_by_label("Propose a time that is still to come.");
    h.get_by_label("2026-11-27 10:30: ana@example.org");
}

#[test]
fn whoever_called_the_meeting_moves_it_to_a_proposed_time() {
    let mut h = with_both(None);
    h.get_by_label("You come. 1 yes. 2 people propose another time.");
    open(&mut h, "Budget", 3);
    assert!(h.query_by_label(FIELD).is_none(), "they can just move it");
    h.get_by_label("2026-11-27 10:30: bo@example.org, cy@example.org");
    press(&mut h, Role::Button, "Move it to 2026-11-27 10:30", Key::Enter);
    h.get_by_label("Edit the meeting");
    assert_eq!(asked(&mut h), [], "nothing changes before it is saved");
    press(&mut h, Role::Button, "Discard changes", Key::Enter);
    assert!(h.get_by_role_and_label(Role::Button, "Answers for Budget").is_focused());
    open(&mut h, "Budget", 3);
    press(&mut h, Role::Button, "Move it to 2026-11-27 10:30", Key::Enter);
    press(&mut h, Role::Button, "Save", Key::Enter);
    let saved = asked(&mut h);
    assert!(matches!(&saved[..], [Command::SaveMeeting { meeting: 3, start_ms: FRIDAY, .. }]), "{saved:?}");
}

#[test]
fn an_older_server_takes_none() {
    let mut h = calendar(vec![listed(7, "Round", BO)]);
    h.state_mut().apply(Update::ProposedTimesOffered(false));
    press(&mut h, Role::Button, "Answers for Round", Key::Enter);
    assert_eq!(asked(&mut h), [Command::Answers { act: AnswerAct::Of { meeting: 7 } }]);
    told(&mut h, AnswerAct::Of { meeting: 7 }, Ok(Answered::People { meeting: 7, people: vec![(ME.into(), None)], more: false }));
    h.get_by_label("Do you come?");
    assert!(h.query_by_label(FIELD).is_none());
}
