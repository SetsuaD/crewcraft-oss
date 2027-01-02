//! T647: another time for a meeting, proposed by people who are in its room: who may, which counts, what the room is told, and
//! that a restart keeps it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::answers::{AnswerAct, Answered, Proposal, decode_answers};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::later::MAX_AHEAD_MS;
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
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

struct Office {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t647-{name}-{}", std::process::id()));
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

    fn propose(&mut self, who: &str, meeting: u64, start_ms: Option<u64>) -> Result<Vec<(String, u64)>, MeetingError> {
        self.server.propose_time(who, meeting, start_ms, T0).map(starts)
    }

    /// Who proposes which start for `meeting`, as `who` reads it at `now_ms`.
    fn proposed(&self, who: &str, meeting: u64, now_ms: u64) -> Vec<(String, u64)> {
        starts(self.server.proposed_for(who, meeting, now_ms).unwrap())
    }

    fn head(&self) -> u64 {
        self.server.server().room(&self.room).unwrap().head()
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

fn starts(told: Answered) -> Vec<(String, u64)> {
    let Answered::Proposals { all, more: false } = told else { panic!("all of them") };
    all.into_iter().map(|one| (one.person, one.start_ms)).collect()
}

fn by(all: &[(&str, u64)]) -> Vec<(String, u64)> {
    all.iter().map(|(person, start_ms)| ((*person).to_owned(), *start_ms)).collect()
}

#[test]
fn people_propose_change_their_mind_and_take_it_back() {
    let mut o = Office::new("propose");
    let meeting = o.meet(T0 + DAY);
    let quiet = o.head();
    assert_eq!(o.propose(CY, meeting, Some(T0 + 2 * DAY)).unwrap(), by(&[(CY, T0 + 2 * DAY)]));
    assert_eq!(o.head(), quiet + 1, "the room is told");
    o.propose(GUEST, meeting, Some(T0 + 2 * DAY)).unwrap();
    o.propose(ANA, meeting, Some(T0 + HOUR)).unwrap();
    let told = o.head();
    o.propose(CY, meeting, Some(T0 + 3 * DAY)).unwrap();
    let all = by(&[(ANA, T0 + HOUR), (CY, T0 + 3 * DAY), (GUEST, T0 + 2 * DAY)]);
    assert_eq!(o.proposed(BO, meeting, T0), all);
    // The same again is not kept again.
    let long = o.journal();
    o.propose(CY, meeting, Some(T0 + 3 * DAY)).unwrap();
    assert_eq!((o.journal(), o.head()), (long, told), "nobody is told of each change of mind");
    o.server = DurableServer::open(&o.path).unwrap();
    assert_eq!((o.proposed(BO, meeting, T0), o.head()), (all, told));
    assert_eq!(o.proposed(BO, meeting, T0 + HOUR), by(&[(CY, T0 + 3 * DAY), (GUEST, T0 + 2 * DAY)]), "what has passed is no proposal");
    // Whoever is not in the room any more does not count.
    o.server.remove_member(&o.room, ANA, GUEST).unwrap();
    assert_eq!(o.propose(ANA, meeting, None).unwrap(), by(&[(CY, T0 + 3 * DAY)]));
    assert_eq!(o.server.meeting(meeting).unwrap().version, 1, "the meeting stays as it is");
}

#[test]
fn a_proposal_is_about_the_start_it_was_made_for() {
    let mut o = Office::new("moved");
    let meeting = o.meet(T0 + DAY);
    o.propose(CY, meeting, Some(T0 + 2 * DAY)).unwrap();
    let room = o.room.clone();
    let title = Draft { title: "Longer round", ..draft(T0 + DAY) };
    o.server.edit_meeting(&room, BO, meeting, 1, &title, T0).unwrap();
    assert_eq!(o.proposed(BO, meeting, T0).len(), 1, "still at the same time");
    o.server.edit_meeting(&room, BO, meeting, 2, &draft(T0 + 2 * DAY), T0).unwrap();
    assert_eq!(o.proposed(BO, meeting, T0), []);
    let told = o.head();
    o.propose(CY, meeting, Some(T0 + DAY)).unwrap();
    assert_eq!(o.head(), told + 1, "it is a new proposal");
    o.server.cancel_meeting(&room, BO, meeting, 3, T0).unwrap();
    assert_eq!(o.proposed(BO, meeting, T0), []);
}

#[test]
fn only_a_time_to_come_for_a_meeting_of_somebody_else_that_has_not_begun() {
    let mut o = Office::new("refused");
    let room = o.room.clone();
    let [first, begun, cancelled] = [1, 2, 3].map(|day| o.meet(T0 + day * DAY));
    o.server.cancel_meeting(&room, BO, cancelled, 1, T0).unwrap();
    o.propose(CY, begun, Some(T0 + DAY)).unwrap();
    let (_, call) = o.server.join_meeting(CY, begun, T0).unwrap();
    assert_eq!(o.proposed(BO, begun, T0), [], "it stays where it is");
    o.server.call_leave(&room, CY, call, T0).unwrap();
    let later = Some(T0 + 5 * DAY);
    assert!(matches!(o.propose(EVE, first, later), Err(MeetingError::NoSuchMeeting)));
    assert!(matches!(o.server.proposed_for(EVE, first, T0), Err(MeetingError::NoSuchMeeting)));
    for (who, meeting) in [(BO, first), (CY, begun), (CY, cancelled)] {
        assert!(matches!(o.propose(who, meeting, later), Err(MeetingError::NotAllowed)), "{who} {meeting}");
    }
    for start_ms in [T0, T0 + DAY, T0 + MAX_AHEAD_MS + 1] {
        assert!(matches!(o.propose(CY, first, Some(start_ms)), Err(MeetingError::BadField)), "{start_ms}");
    }
    assert!(matches!(o.server.propose_time(CY, first, later, T0 + DAY + HOUR), Err(MeetingError::NotAllowed)), "it is over");
    o.server.describe_room(ANA, &room, Detail::Archived, ARCHIVED, T0).unwrap();
    assert!(matches!(o.propose(CY, first, later), Err(MeetingError::NotAllowed)));
}

#[test]
fn an_app_that_was_told_of_it_proposes_over_the_wire() {
    let mut o = Office::new("wire");
    let (first, second) = (o.meet(T0 + DAY), o.meet(T0 + 3 * DAY));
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
    let both = more::MEETING_ANSWERS | more::PROPOSED_TIMES;
    let propose = |meeting, start_ms| AnswerAct::Propose { meeting, start_ms };
    let between = |to_ms| AnswerAct::ProposedBetween { from_ms: T0, to_ms };
    for act in [propose(first, None), AnswerAct::Proposed { meeting: first }, between(T0 + DAY)] {
        assert_eq!(told(CY, more::MEETING_ANSWERS, act), Err(E_NOT_ALLOWED), "an app that did not ask for them");
    }
    let one = |meeting, person: &str| Proposal { meeting, person: person.to_owned(), start_ms: T0 + 2 * DAY };
    let proposals = |all: Vec<Proposal>| Ok(Answered::Proposals { all, more: false });
    assert_eq!(told(CY, both, propose(first, Some(T0 + 2 * DAY))), proposals(vec![one(first, CY)]));
    assert_eq!(told(ANA, both, propose(second, Some(T0 + 2 * DAY))), proposals(vec![one(second, ANA)]));
    assert_eq!(told(BO, both, AnswerAct::Proposed { meeting: second }), proposals(vec![one(second, ANA)]));
    assert_eq!(told(BO, both, between(T0 + 2 * DAY)), proposals(vec![one(first, CY)]));
    assert_eq!(told(BO, both, between(T0 + 4 * DAY)), proposals(vec![one(first, CY), one(second, ANA)]));
}
