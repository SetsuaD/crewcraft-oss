//! T646: a series of meetings goes on differently from one of them on: some stay, some are cancelled and there are new ones, all
//! or none; what the room is told, who the new ones are called by, and that a restart keeps it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::later::{Every, MAX_AHEAD_MS};
use crewcraft_proto::meeting::MeetingState;
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::series::{About, MAX_OCCURRENCES, Moved, Occurrence, SeriesAct, decode_series};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::MeetingError;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;
/// Owns the room.
const ANA: &str = "ana@example.org";
/// Calls the meetings.
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
/// Not in the room.
const EVE: &str = "eve@example.org";

struct Office {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t646-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for (person, role) in [(BO, Role::Member), (CY, Role::Member)] {
            server.add_member(&room, ANA, person, role).unwrap();
        }
        Self { path, server, room }
    }

    fn make(&mut self, who: &str, starts: &[u64]) -> Result<Vec<Occurrence>, MeetingError> {
        self.server.schedule_series(&self.room, who, (Every::Day, &about("Round", "News")), starts, T0)
    }

    /// Bo's four, one a day from tomorrow on.
    fn four(&mut self) -> Vec<Occurrence> {
        self.make(BO, &[1, 2, 3, 4].map(|day| T0 + day * DAY)).unwrap()
    }

    fn heads(&self) -> u64 {
        self.server.server().room(&self.room).unwrap().head()
    }

    /// Start, title, version and whether it is cancelled, of each meeting in the eight days after `T0`.
    fn all(&self) -> Vec<(u64, String, u64, bool)> {
        let page = self.server.meetings_between(CY, T0, T0 + 8 * DAY).unwrap();
        page.meetings.into_iter().map(|one| (one.start_ms, one.title, one.version, one.state == MeetingState::Cancelled)).collect()
    }

    fn reopen(&mut self) {
        self.server = DurableServer::open(&self.path).unwrap();
    }
}

impl Drop for Office {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn about(title: &str, agenda: &str) -> About {
    About { duration: 30, title: title.into(), agenda: agenda.into() }
}

fn seen(meetings: &[Occurrence]) -> Vec<(u64, u64)> {
    meetings.iter().map(|one| (one.meeting, one.version)).collect()
}

fn an_hour_later(meetings: &[Occurrence]) -> Vec<Moved> {
    meetings.iter().map(|one| Moved { meeting: one.meeting, version: one.version, start_ms: one.start_ms + 60 * MINUTE }).collect()
}

/// Those that `stay` begin an hour later; `gone` are cancelled, and there are new ones at `starts`.
fn plan(office: &mut Office, who: &str, stay: &[Occurrence], gone: &[Occurrence], starts: &[u64]) -> Result<Vec<Occurrence>, MeetingError> {
    office.server.plan_series(who, (Every::TwoWeeks, &about("Late round", "More")), &an_hour_later(stay), &seen(gone), starts, T0)
}

#[test]
fn some_stay_some_are_cancelled_and_new_ones_belong_to_the_same_series() {
    let mut o = Office::new("plan");
    let made = o.four();
    // Another series in between, so that the numbers of the first do not follow each other.
    let other = o.make(CY, &[T0 + 5 * DAY, T0 + 6 * DAY]).unwrap();
    let before = o.heads();
    let hour = 60 * MINUTE;
    let (stay, gone) = ([made[1], made[3]], [made[2]]);
    // By an admin of the room, not by whoever calls the meetings.
    let now = plan(&mut o, ANA, &stay, &gone, &[T0 + 3 * DAY, T0 + 7 * DAY]).unwrap();
    assert_eq!(o.heads(), before + 1, "one line for all of it");
    let starts: Vec<_> = now.iter().map(|one| (one.start_ms, one.version, one.every)).collect();
    let every = Every::TwoWeeks;
    assert_eq!(starts, [(T0 + 2 * DAY + hour, 2, every), (T0 + 3 * DAY, 1, every), (T0 + 4 * DAY + hour, 2, every), (T0 + 7 * DAY, 1, every)]);
    let new = now[1].meeting;
    assert!(new > other[1].meeting);
    assert_eq!(o.server.meeting(new).unwrap().owner, BO, "who called the others");
    assert_eq!(&*o.server.meeting(new).unwrap().agenda, "More");
    let said = |o: &Office| {
        let all = o.server.series_between(CY, T0, T0 + 8 * DAY).unwrap();
        (o.all(), all)
    };
    let (all, repeat) = said(&o);
    assert!(all.contains(&(T0 + 3 * DAY, "Round".to_owned(), 2, true)), "the one that is not any more: {all:?}");
    assert!(all.contains(&(T0 + DAY, "Round".to_owned(), 1, false)), "the one before stays as it was: {all:?}");
    assert_eq!(repeat.iter().filter(|one| one.every == every).count(), 4);
    o.reopen();
    assert_eq!(said(&o), (all, repeat));
    // What follows one of them is what comes after it, whatever their numbers are.
    assert_eq!(o.server.series_from(CY, new).unwrap(), now[1..]);
    assert_eq!(o.server.series_from(CY, made[0].meeting).unwrap().len(), 5);
    assert_eq!(o.server.series_from(CY, other[0].meeting).unwrap(), other);
    // They are of one series: they can be cancelled together.
    o.server.cancel_series(BO, &seen(&now), T0).unwrap();
    // The next meeting gets a number of its own.
    assert!(o.make(BO, &[T0 + 5 * DAY, T0 + 6 * DAY]).unwrap()[0].meeting > now[3].meeting);
}

#[test]
fn nothing_is_done_unless_all_of_it_can_be() {
    let mut o = Office::new("all");
    let made = o.four();
    let other = o.make(BO, &[T0 + 5 * DAY, T0 + 6 * DAY]).unwrap();
    let (all, head) = (o.all(), o.heads());
    let later = [T0 + 7 * DAY];
    let stale = Occurrence { version: 2, ..made[3] };
    assert!(matches!(plan(&mut o, CY, &made[..2], &made[2..], &later), Err(MeetingError::NotAllowed)));
    assert!(matches!(plan(&mut o, EVE, &made[..2], &made[2..], &later), Err(MeetingError::NoSuchMeeting)));
    assert!(matches!(plan(&mut o, BO, &made[..2], &[stale], &later), Err(MeetingError::Conflict)));
    for (stay, gone, starts) in [
        (&made[..0], &made[..2], vec![]),
        (&made[..2], &made[1..3], vec![]),
        (&made[..2], &other[..1], vec![]),
        (&made[..2], &made[2..], vec![T0 + 7 * DAY, T0 + 6 * DAY]),
        (&made[..2], &made[2..], vec![T0 - DAY]),
        (&made[..2], &made[2..], vec![T0 + MAX_AHEAD_MS + 1]),
        (&made[..2], &made[2..], (0..MAX_OCCURRENCES as u64 - 1).map(|n| T0 + 7 * DAY + n).collect()),
    ] {
        assert!(matches!(plan(&mut o, BO, stay, gone, &starts), Err(MeetingError::BadField)), "{stay:?} {gone:?} {}", starts.len());
    }
    assert_eq!((o.all(), o.heads()), (all, head));
    // It can also be only the words that change, or only the end.
    assert_eq!(plan(&mut o, BO, &made, &[], &[]).unwrap().len(), 4);
}

#[test]
fn only_an_app_that_was_told_of_it_can_ask() {
    let mut o = Office::new("wire");
    let made = o.four();
    let act = SeriesAct::Plan {
        every: Every::Week,
        about: about("Round", ""),
        meetings: an_hour_later(&made[..1]),
        cancelled: seen(&made[1..]),
        starts: vec![T0 + 8 * DAY],
    };
    let mut told = |more: u64| {
        let mut connection = Connection::with_features(BO, FEATURE_MEETINGS | FEATURE_MORE);
        let mut ask =
            |request: &Request| connection.receive_durable(&mut o.server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        ask(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&ask(&Request::MeetingSeries(act.clone())));
        match decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 {
            Response::Error { code, .. } => Err(code),
            Response::Ok { .. } => Ok(decode_series(&decoder.next_frame().unwrap().unwrap()).unwrap().1),
        }
    };
    assert_eq!(told(more::MEETING_SERIES), Err(E_NOT_ALLOWED));
    let now = told(more::MEETING_SERIES | more::SERIES_PLANS).unwrap();
    assert_eq!(now.iter().map(|one| one.start_ms).collect::<Vec<_>>(), [T0 + DAY + 60 * MINUTE, T0 + 8 * DAY]);
    assert_eq!(told(more::MEETING_SERIES | more::SERIES_PLANS), Err(E_CONFLICT), "it was seen before");
}
