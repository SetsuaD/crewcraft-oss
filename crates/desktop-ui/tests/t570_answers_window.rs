//! T570: whether people come to a meeting, in the window: in the week, and on a page where the person answers for one meeting
//! or for those after it too. By keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::answers::{Answer, AnswerAct, Answered, Tally};
use crewcraft_client_core::later::Every;
use crewcraft_client_core::series::{Occurrence, SeriesAct};
use crewcraft_desktop_ui::{Action, Clock, Update, Window, fonts};
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_ui_model::Command;
use egui::{Key, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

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
    h.state_mut().apply(Update::SeriesOffered(true));
    h.state_mut().apply(Update::AnswersOffered(true));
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

/// This week's calendar with Round, which Bo calls every week, Budget, which I call, and one that is over.
fn with_round() -> Harness<'static, Window> {
    let over = Meeting { start_ms: MONDAY, ..listed(4, "Start of the week", ME) };
    let mut h = calendar(vec![over, listed(7, "Round", BO), listed(3, "Budget", ME)]);
    let weekly = |n: u64| Occurrence { meeting: 7 + n, version: 1, start_ms: START + n * 7 * DAY, every: Every::Week };
    let between = SeriesAct::Between { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY };
    h.state_mut().apply(Update::Series { act: between, answer: Ok(vec![weekly(0)]) });
    let tally = |meeting, mine, yes| Tally { meeting, mine, yes, maybe: 0, no: 1 };
    let tallies = vec![tally(4, None, 1), tally(7, None, 1), Tally { no: 0, ..tally(3, Some(Answer::Yes), 1) }];
    told(&mut h, AnswerAct::Between { from_ms: MONDAY, to_ms: MONDAY + 5 * DAY }, Ok(Answered::Tallies(tallies)));
    h
}

fn weekly() -> Vec<Occurrence> {
    (0..3).map(|n| Occurrence { meeting: 7 + n, version: 1, start_ms: START + n * 7 * DAY, every: Every::Week }).collect()
}

fn people(mine: Option<Answer>) -> Answered {
    let people = [(ME, mine), (BO, Some(Answer::Yes)), (CY, None)].map(|(person, answer)| (person.to_owned(), answer)).into();
    Answered::People { meeting: 7, people, more: false }
}

const OF: Command = Command::Answers { act: AnswerAct::Of { meeting: 7 } };

fn radio(h: &Harness<'static, Window>, label: &str) -> bool {
    h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

#[test]
fn a_meeting_is_answered_and_those_after_it_too() {
    let mut h = with_round();
    h.get_by_label("You have not answered. 1 yes, 1 no.");
    h.get_by_label("You come. 1 yes.");
    assert!(h.query_by_label("Answers for Start of the week").is_none(), "it is over");
    press(&mut h, Role::Button, "Answers for Round", Key::Enter);
    let from = SeriesAct::From { meeting: 7 };
    assert_eq!(asked(&mut h), [Command::Series { act: from.clone() }, OF]);
    assert!(h.get_by_role_and_label(Role::Button, "Back to the calendar").is_focused());
    h.state_mut().apply(Update::Series { act: from, answer: Ok(weekly()) });
    // Of another meeting, asked for before.
    told(&mut h, AnswerAct::Of { meeting: 3 }, Ok(Answered::People { meeting: 3, people: vec![], more: false }));
    assert!(h.query_by_label("Do you come?").is_none());
    told(&mut h, AnswerAct::Of { meeting: 7 }, Ok(people(None)));
    h.get_by_label("1 yes, 0 maybe, 0 no, 2 no answer.");
    h.get_by_label("bo@example.org, who called the meeting");
    assert!(radio(&h, "No answer") && h.query_by_label_contains("Say the same").is_none());

    press(&mut h, Role::RadioButton, "Maybe", Key::Space);
    let give = |meetings: &[u64]| AnswerAct::Give { meetings: meetings.to_vec(), answer: Some(Answer::Maybe) };
    assert_eq!(asked(&mut h), [Command::Answers { act: give(&[7]) }]);
    assert!(radio(&h, "No answer"), "only what the server knows is shown as said");
    let stands = |meeting| Tally { meeting, mine: Some(Answer::Maybe), yes: 1, maybe: 1, no: 0 };
    told(&mut h, give(&[7]), Ok(Answered::Tallies(vec![stands(7)])));
    assert_eq!(h.state().announcement(), Some("You may come: Round."));
    assert_eq!(asked(&mut h), [OF]);
    told(&mut h, AnswerAct::Of { meeting: 7 }, Ok(people(Some(Answer::Maybe))));
    assert!(radio(&h, "Maybe") && h.get_by_role_and_label(Role::RadioButton, "Maybe").is_focused());
    press(&mut h, Role::RadioButton, "Maybe", Key::Space);
    assert_eq!(asked(&mut h), [], "nothing new was said");

    press(&mut h, Role::Button, "Say the same for the 2 after it", Key::Enter);
    assert_eq!(asked(&mut h), [Command::Answers { act: give(&[8, 9]) }]);
    told(&mut h, give(&[8, 9]), Ok(Answered::Tallies(vec![stands(8), stands(9)])));
    assert_eq!(h.state().announcement(), Some("You may come: 2 meetings."));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.get_by_role_and_label(Role::Button, "Answers for Round").is_focused());
    h.get_by_label("You may come. 1 yes, 1 maybe.");
}

#[test]
fn a_refusal_is_said_and_who_called_the_meeting_has_nothing_to_take_back() {
    let mut h = with_round();
    press(&mut h, Role::Button, "Answers for Round", Key::Enter);
    told(&mut h, AnswerAct::Of { meeting: 7 }, Ok(people(Some(Answer::Yes))));
    press(&mut h, Role::RadioButton, "No answer", Key::Space);
    let give = AnswerAct::Give { meetings: vec![7], answer: None };
    assert!(asked(&mut h).contains(&Command::Answers { act: give.clone() }));
    told(&mut h, give, Err("It is over.".into()));
    h.get_by_label("It is over.");
    assert!(radio(&h, "Yes"));
    press(&mut h, Role::Button, "Read again", Key::Enter);
    assert_eq!(asked(&mut h), [OF]);
    press(&mut h, Role::Button, "Back to the calendar", Key::Enter);
    press(&mut h, Role::Button, "Answers for Budget", Key::Enter);
    let mine = Answered::People { meeting: 3, people: vec![(ME.into(), Some(Answer::Yes))], more: true };
    told(&mut h, AnswerAct::Of { meeting: 3 }, Ok(mine));
    h.get_by_label("ana@example.org (you), who called the meeting");
    h.get_by_label("The room has more people than can be listed here.");
    assert!(radio(&h, "Yes") && h.query_by_role_and_label(Role::RadioButton, "No answer").is_none());
}

#[test]
fn an_older_server_asks_nobody() {
    let mut h = calendar(vec![listed(7, "Round", BO)]);
    h.state_mut().apply(Update::AnswersOffered(false));
    h.run();
    assert!(h.query_by_label("Answers for Round").is_none() && h.query_by_label_contains("answered").is_none());
}
