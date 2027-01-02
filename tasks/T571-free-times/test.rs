//! T571: when the people of a room are taken, to find a time for a meeting. What takes somebody, what is not told, and who may
//! ask.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::answers::Answer;
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::free_times::{Everybody, MAX_TAKEN, Taken, TimesAsk, decode_free_times};
use crewcraft_proto::more;
use crewcraft_proto::presence::Absence;
use crewcraft_proto::request::{FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::work_hours::Hours;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::{Draft, MeetingError};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const DAY: u64 = 24 * HOUR;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const GUEST: &str = "guest@example.org";
/// Not in Ana's room.
const EVE: &str = "eve@example.org";

struct Office {
    path: PathBuf,
    server: DurableServer,
    /// Of Ana, with Bo, Cy and a guest.
    room: String,
    /// Of Eve, with Bo.
    other: String,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t571-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for (person, role) in [(BO, Role::Member), (CY, Role::Member), (GUEST, Role::Guest)] {
            server.add_member(&room, ANA, person, role).unwrap();
        }
        let other = server.create_room(EVE, "Other").unwrap();
        server.add_member(&other, EVE, BO, Role::Member).unwrap();
        Self { path, server, room, other }
    }

    /// A meeting of an hour in Eve's room, `hours` from now.
    fn elsewhere(&mut self, hours: u64) -> u64 {
        let draft = Draft { title: "Secret", start_ms: T0 + hours * HOUR, duration: 60, agenda: "" };
        self.server.schedule_meeting(&self.other, EVE, &draft, T0).unwrap()
    }

    fn all(&self, who: &str, besides: u64) -> Everybody {
        self.server.free_times(who, &ask(&self.room, besides), T0).unwrap()
    }

    /// When `person` is taken, in hours from now, and whether that is certain.
    fn taken(&self, person: &str, besides: u64) -> Vec<(u64, u64, bool)> {
        let all = self.all(ANA, besides);
        let one = all.people.into_iter().find(|one| one.person == person).unwrap();
        one.taken.iter().map(|Taken { from_ms, until_ms, perhaps }| ((from_ms - T0) / HOUR, (until_ms - T0) / HOUR, !perhaps)).collect()
    }
}

impl Drop for Office {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The two days from now on.
fn ask(room: &str, besides: u64) -> TimesAsk {
    TimesAsk { room: room.to_owned(), besides, from_ms: T0, to_ms: T0 + 2 * DAY }
}

#[test]
fn what_somebody_said_yes_to_takes_them_and_what_they_did_not_perhaps() {
    let mut o = Office::new("taken");
    let [first, second, third] = [2, 5, 8].map(|hours| o.elsewhere(hours));
    assert_eq!(o.taken(BO, 0), [(2, 3, false), (5, 6, false), (8, 9, false)], "not answered");
    o.server.give_answer(BO, &[first], Some(Answer::Yes), T0).unwrap();
    o.server.give_answer(BO, &[second], Some(Answer::No), T0).unwrap();
    o.server.give_answer(BO, &[third], Some(Answer::Maybe), T0).unwrap();
    assert_eq!(o.taken(BO, 0), [(2, 3, true), (8, 9, false)]);
    assert_eq!((o.taken(ANA, 0), o.taken(CY, 0)), (vec![], vec![]), "they are not in that room");
    // The meeting that is to be moved does not stand in its own way.
    let draft = Draft { title: "Round", start_ms: T0 + 12 * HOUR, duration: 120, agenda: "" };
    let round = o.server.schedule_meeting(&o.room.clone(), ANA, &draft, T0).unwrap();
    assert_eq!((o.taken(ANA, 0), o.taken(ANA, round)), (vec![(12, 14, true)], vec![]));
    // What is cancelled, or in a room that was archived, takes nobody.
    o.server.cancel_meeting(&o.room.clone(), ANA, round, 1, T0).unwrap();
    assert_eq!(o.taken(ANA, 0), []);
    o.server.describe_room(EVE, &o.other.clone(), Detail::Archived, ARCHIVED, T0).unwrap();
    assert_eq!(o.taken(BO, 0), []);
}

#[test]
fn only_that_somebody_is_busy_is_told_and_only_in_the_time_asked_for() {
    let mut o = Office::new("told");
    // Three in a row look like one, and one at the same time adds nothing.
    let mut row: Vec<u64> = [3, 4, 5, 4].map(|hours| o.elsewhere(hours)).into();
    row.push(o.elsewhere(46));
    row.push(o.elsewhere(49));
    o.server.give_answer(BO, &row, Some(Answer::Yes), T0).unwrap();
    assert_eq!(o.taken(BO, 0), [(3, 6, true), (46, 47, true)]);
    // Out of office from tomorrow until after what is asked for: others are not told yet that it is that.
    let absence = Absence { from_ms: T0 + DAY, until_ms: T0 + 5 * DAY, text: "At the sea".into() };
    assert!(o.server.set_absence(CY, Some(absence), T0).unwrap());
    assert_eq!(o.taken(CY, 0), [(24, 48, true)]);
    let hours = Hours { days: 0b1_1111, from: 480, to: 1020, offset: 60 };
    assert!(o.server.give_work_hours(CY, Some(hours), T0).unwrap());
    let all = o.all(BO, 0);
    let people: Vec<_> = all.people.iter().map(|one| (one.person.as_str(), one.hours)).collect();
    assert_eq!(people, [(BO, None), (ANA, None), (CY, Some(hours)), (GUEST, None)], "whoever asks is first");
    assert!(!all.more);
}

#[test]
fn a_person_with_very_many_short_meetings_is_taken_until_the_last_of_them() {
    let mut o = Office::new("many");
    let each: Vec<u64> = (0..MAX_TAKEN as u64 + 5)
        .map(|n| {
            let draft = Draft { title: "Short", start_ms: T0 + 5 * n * MIN, duration: 1, agenda: "" };
            // Not faster than the server lets one person do it.
            o.server.schedule_meeting(&o.other, EVE, &draft, T0 + n * 500).unwrap()
        })
        .collect();
    o.server.give_answer(BO, &each, Some(Answer::Yes), T0).unwrap();
    let bo = &o.all(BO, 0).people[0];
    assert_eq!((bo.taken.len(), bo.taken.last().unwrap().until_ms), (MAX_TAKEN, T0 + (5 * (MAX_TAKEN as u64 + 4) + 1) * MIN));
}

#[test]
fn only_who_may_schedule_in_the_room_can_ask_and_for_eight_days() {
    let mut o = Office::new("refused");
    let refused = |o: &Office, who: &str, ask: TimesAsk| o.server.free_times(who, &ask, T0).unwrap_err();
    assert!(matches!(refused(&o, EVE, ask(&o.room, 0)), MeetingError::NoSuchRoom));
    assert!(matches!(refused(&o, GUEST, ask(&o.room, 0)), MeetingError::NotAllowed));
    for to_ms in [T0, T0 + 8 * DAY + 1] {
        assert!(matches!(refused(&o, ANA, TimesAsk { to_ms, ..ask(&o.room, 0) }), MeetingError::BadField));
    }
    let meeting = o.elsewhere(1);
    let wanted = o.all(BO, 0);
    let mut told = |more: u64| {
        let mut connection = Connection::with_features(BO, FEATURE_MEETINGS | FEATURE_MORE);
        let request = Request::FreeTimes(ask(&o.room, 0));
        let mut send =
            |request: &Request| connection.receive_durable(&mut o.server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        send(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&send(&request));
        match decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 {
            Response::Error { code, .. } => Err(code),
            Response::Ok { .. } => Ok(decode_free_times(&decoder.next_frame().unwrap().unwrap()).unwrap().1),
        }
    };
    assert_eq!(told(0), Err(E_NOT_ALLOWED), "an app that did not ask for them");
    assert_eq!(told(more::FREE_TIMES), Ok(wanted));
    assert_ne!(meeting, 0);
}
