//! T570: whether people come to a meeting. Who is asked and may answer, what counts, answers about several at once, and that a
//! restart keeps them.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::answers::{Answer, AnswerAct, Answered, Tally, decode_answers};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::later::Every;
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::series::About;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::{Draft, MeetingError};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const HOUR: u64 = 60 * 60_000;
const DAY: u64 = 24 * HOUR;
/// Owns the room.
const ANA: &str = "ana@example.org";
/// Calls the meetings.
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const GUEST: &str = "guest@example.org";
/// Not in the room.
const EVE: &str = "eve@example.org";

const YES: Option<Answer> = Some(Answer::Yes);
const MAYBE: Option<Answer> = Some(Answer::Maybe);
const NO: Option<Answer> = Some(Answer::No);

struct Office {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t570-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for (person, role) in [(BO, Role::Member), (CY, Role::Member), (GUEST, Role::Guest)] {
            server.add_member(&room, ANA, person, role).unwrap();
        }
        Self { path, server, room }
    }

    fn meet(&mut self, start_ms: u64) -> u64 {
        self.server.schedule_meeting(&self.room, BO, &draft(start_ms), T0).unwrap()
    }

    fn say(&mut self, who: &str, meeting: u64, answer: Option<Answer>) -> Tally {
        self.server.give_answer(who, &[meeting], answer, T0).unwrap()[0]
    }

    /// What everybody in the room said, as `who` reads it.
    fn said(&self, who: &str, meeting: u64) -> Vec<(String, Option<Answer>)> {
        let Answered::People { people, more: false, .. } = self.server.answers_of(who, meeting).unwrap() else { panic!("everybody") };
        people
    }

    /// Mine, and how many said yes, maybe and no.
    fn stand(&self, who: &str, meeting: u64) -> (Option<Answer>, [u16; 3]) {
        let all = self.server.answers_between(who, T0, T0 + 8 * DAY).unwrap();
        let one = all.into_iter().find(|one| one.meeting == meeting).unwrap();
        (one.mine, [one.yes, one.maybe, one.no])
    }

    fn journal(&self) -> u64 {
        fs::metadata(&self.path).unwrap().len()
    }
}

impl Drop for Office {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn draft(start_ms: u64) -> Draft<'static> {
    Draft { title: "Round", start_ms, duration: 30, agenda: "" }
}

fn all_of(said: [(&str, Option<Answer>); 4]) -> Vec<(String, Option<Answer>)> {
    said.map(|(person, answer)| (person.to_owned(), answer)).into()
}

#[test]
fn everybody_in_the_room_is_asked_and_can_change_their_mind() {
    let mut o = Office::new("ask");
    let head = |o: &Office| o.server.server().room(&o.room).unwrap().head();
    let meeting = o.meet(T0 + DAY);
    let quiet = head(&o);
    assert_eq!(o.said(CY, meeting), all_of([(ANA, None), (BO, YES), (CY, None), (GUEST, None)]), "whoever calls it comes");
    assert_eq!(o.say(CY, meeting, MAYBE), Tally { meeting, mine: MAYBE, yes: 1, maybe: 1, no: 0 });
    o.say(GUEST, meeting, YES);
    o.say(ANA, meeting, NO);
    o.say(BO, meeting, NO);
    assert_eq!(o.stand(CY, meeting), (MAYBE, [1, 1, 2]));
    assert_eq!(o.said(ANA, meeting), all_of([(ANA, NO), (BO, NO), (CY, MAYBE), (GUEST, YES)]));
    o.say(CY, meeting, NO);
    o.say(ANA, meeting, None);
    o.say(BO, meeting, None);
    let kept = all_of([(ANA, None), (BO, YES), (CY, NO), (GUEST, YES)]);
    assert_eq!(o.said(BO, meeting), kept);
    assert_eq!(head(&o), quiet, "the conversation does not fill with answers");
    // The same answer again is not kept again.
    let long = o.journal();
    o.say(CY, meeting, NO);
    o.say(ANA, meeting, None);
    assert_eq!(o.journal(), long);
    o.server = DurableServer::open(&o.path).unwrap();
    assert_eq!(o.said(BO, meeting), kept);
    // Whoever is not in the room any more does not count.
    o.server.remove_member(&o.room, ANA, GUEST).unwrap();
    o.server.remove_member(&o.room, ANA, BO).unwrap();
    assert_eq!(o.stand(ANA, meeting), (None, [0, 0, 1]));
}

#[test]
fn an_answer_is_about_the_start_it_was_given_for() {
    let mut o = Office::new("moved");
    let meeting = o.meet(T0 + DAY);
    o.say(CY, meeting, YES);
    o.say(BO, meeting, MAYBE);
    let room = o.room.clone();
    let title = Draft { title: "Longer round", duration: 60, ..draft(T0 + DAY) };
    let version = o.server.edit_meeting(&room, BO, meeting, 1, &title, T0).unwrap();
    assert_eq!(o.stand(CY, meeting), (YES, [1, 1, 0]), "still at the same time");
    o.server.edit_meeting(&room, BO, meeting, version, &draft(T0 + 2 * DAY), T0).unwrap();
    assert_eq!(o.stand(CY, meeting), (None, [1, 0, 0]), "everybody is asked again");
    o.say(CY, meeting, YES);
    assert_eq!(o.stand(CY, meeting), (YES, [2, 0, 0]));
    o.server = DurableServer::open(&o.path).unwrap();
    assert_eq!(o.stand(CY, meeting), (YES, [2, 0, 0]));
}

#[test]
fn only_what_is_still_to_come_in_an_own_room_can_be_answered_all_or_none() {
    let mut o = Office::new("refused");
    let room = o.room.clone();
    let [first, second, cancelled] = [1, 2, 3].map(|day| o.meet(T0 + day * DAY));
    o.server.cancel_meeting(&room, BO, cancelled, 1, T0).unwrap();
    let other = o.server.create_room(CY, "Other").unwrap();
    let elsewhere = o.server.schedule_meeting(&other, CY, &draft(T0 + DAY), T0).unwrap();
    let mut refused = |who: &str, meetings: &[u64], now_ms: u64| o.server.give_answer(who, meetings, YES, now_ms).unwrap_err();
    assert!(matches!(refused(EVE, &[first], T0), MeetingError::NoSuchMeeting));
    assert!(matches!(refused(CY, &[], T0), MeetingError::BadField));
    assert!(matches!(refused(CY, &[first, elsewhere], T0), MeetingError::BadField));
    assert!(matches!(refused(CY, &[first, cancelled], T0), MeetingError::NotAllowed));
    assert!(matches!(refused(CY, &[first, second], T0 + DAY + 30 * 60_000), MeetingError::NotAllowed), "the first is over");
    assert!(matches!(o.server.answers_of(EVE, first), Err(MeetingError::NoSuchMeeting)));
    assert_eq!(o.stand(CY, first).0, None);
    // It has begun: somebody can still say that they come.
    o.server.give_answer(CY, &[first], YES, T0 + DAY + 60_000).unwrap();
    o.server.describe_room(ANA, &room, Detail::Archived, ARCHIVED, T0).unwrap();
    assert!(matches!(o.server.give_answer(CY, &[second], YES, T0), Err(MeetingError::NotAllowed)));
}

#[test]
fn an_app_answers_for_all_that_follow_over_the_wire() {
    let mut o = Office::new("wire");
    let about = About { duration: 30, title: "Round".into(), agenda: String::new() };
    let starts: Vec<u64> = (1..=9).map(|day| T0 + day * DAY).collect();
    let made = o.server.schedule_series(&o.room, BO, (Every::Day, &about), &starts, T0).unwrap();
    let meetings: Vec<u64> = made.iter().map(|one| one.meeting).skip(1).collect();
    let mut told = |who: &str, more: u64, act: AnswerAct| {
        let mut connection = Connection::with_features(who, FEATURE_MEETINGS | FEATURE_MORE);
        let mut ask =
            |request: &Request| connection.receive_durable(&mut o.server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        ask(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&ask(&Request::MeetingAnswers(act)));
        match decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 {
            Response::Error { code, .. } => Err(code),
            Response::Ok { .. } => Ok(decode_answers(&decoder.next_frame().unwrap().unwrap()).unwrap().1),
        }
    };
    let give = AnswerAct::Give { meetings: meetings.clone(), answer: NO };
    assert_eq!(told(CY, 0, give.clone()), Err(E_NOT_ALLOWED), "an app that did not ask for them");
    let no = |meeting: &u64| Tally { meeting: *meeting, mine: NO, yes: 1, maybe: 0, no: 1 };
    assert_eq!(told(CY, more::MEETING_ANSWERS, give), Ok(Answered::Tallies(meetings.iter().map(no).collect())));
    // Of a time of three days, as somebody else.
    let between = AnswerAct::Between { from_ms: T0, to_ms: T0 + 3 * DAY };
    let first = Tally { meeting: made[0].meeting, mine: None, yes: 1, maybe: 0, no: 0 };
    let second = Tally { mine: None, ..no(&meetings[0]) };
    assert_eq!(told(ANA, more::MEETING_ANSWERS, between), Ok(Answered::Tallies(vec![first, second])));
    let Ok(Answered::People { meeting, people, .. }) = told(ANA, more::MEETING_ANSWERS, AnswerAct::Of { meeting: meetings[7] }) else {
        panic!("who said what")
    };
    assert_eq!((meeting, people), (meetings[7], all_of([(ANA, None), (BO, YES), (CY, NO), (GUEST, None)])));
}
