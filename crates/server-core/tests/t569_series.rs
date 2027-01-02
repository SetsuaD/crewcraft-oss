//! T569: meetings that repeat: made together, each a meeting like any other, and several of them changed or cancelled at once,
//! all or none; what the room is told, and that a restart keeps it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::later::{Every, MAX_AHEAD_MS};
use crewcraft_proto::meeting::MeetingState;
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::series::{About, Moved, Occurrence, SeriesAct, decode_series};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::{Draft, MeetingError};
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
const GUEST: &str = "guest@example.org";

struct Office {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t569-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for (person, role) in [(BO, Role::Member), (CY, Role::Member), (GUEST, Role::Guest)] {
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

#[test]
fn a_series_is_ordinary_meetings_and_one_line_in_the_room() {
    let mut o = Office::new("make");
    let single = o.server.schedule_meeting(&o.room, BO, &Draft { title: "Once", start_ms: T0 + DAY, duration: 30, agenda: "" }, T0).unwrap();
    let before = o.heads();
    let made = o.four();
    assert_eq!(o.heads(), before + 1);
    assert_eq!(made.iter().map(|one| (one.start_ms, one.version)).collect::<Vec<_>>(), [1, 2, 3, 4].map(|day| (T0 + day * DAY, 1)));
    // Anybody in the room sees which repeat, and which come after one.
    assert_eq!(o.server.series_between(CY, T0, T0 + 8 * DAY).unwrap(), made);
    assert_eq!(o.server.series_from(CY, made[1].meeting).unwrap(), made[1..]);
    assert_eq!(o.server.series_from(CY, single).unwrap(), []);
    assert!(matches!(o.server.series_from(EVE, made[1].meeting), Err(MeetingError::NoSuchMeeting)));
    assert_eq!(o.server.series_between(EVE, T0, T0 + 8 * DAY).unwrap(), []);
    // One of them is changed, one cancelled and one joined, as any meeting.
    let draft = Draft { title: "Long round", start_ms: T0 + DAY, duration: 90, agenda: "" };
    o.server.edit_meeting(&o.room, BO, made[0].meeting, 1, &draft, T0).unwrap();
    o.server.cancel_meeting(&o.room, BO, made[1].meeting, 1, T0).unwrap();
    o.server.join_meeting(CY, made[2].meeting, T0).unwrap();
    assert_eq!(seen(&o.server.series_from(CY, made[0].meeting).unwrap()), [(made[0].meeting, 2), (made[3].meeting, 1)]);
    let (all, repeat) = (o.all(), o.server.series_between(CY, T0, T0 + 8 * DAY).unwrap());
    o.reopen();
    assert_eq!((o.all(), o.server.series_between(CY, T0, T0 + 8 * DAY).unwrap()), (all, repeat));
}

#[test]
fn several_are_changed_or_cancelled_at_once_and_a_restart_keeps_that() {
    let mut o = Office::new("change");
    let made = o.four();
    let before = o.heads();
    let changed = o.server.change_series(BO, &about(" Late round ", ""), &an_hour_later(&made[1..]), T0).unwrap();
    assert_eq!(o.heads(), before + 1);
    assert_eq!(seen(&changed), made[1..].iter().map(|one| (one.meeting, 2)).collect::<Vec<_>>());
    o.server.cancel_series(ANA, &seen(&changed[1..]), T0).unwrap();
    assert_eq!(o.heads(), before + 2);
    let late = |day: u64, version, cancelled| (T0 + day * DAY + 60 * MINUTE, "Late round".to_owned(), version, cancelled);
    let expected = [(T0 + DAY, "Round".to_owned(), 1, false), late(2, 2, false), late(3, 3, true), late(4, 3, true)];
    assert_eq!(o.all(), expected);
    assert_eq!(&*o.server.meeting(made[1].meeting).unwrap().agenda, "");
    o.reopen();
    assert_eq!(o.all(), expected);
    assert_eq!(&*o.server.meeting(made[0].meeting).unwrap().agenda, "News");
    // The next meeting gets a number of its own.
    let next = o.make(BO, &[T0 + 5 * DAY, T0 + 6 * DAY]).unwrap();
    assert!(next[0].meeting > made[3].meeting);
}

#[test]
fn nothing_is_changed_unless_all_can_be() {
    let mut o = Office::new("all");
    let made = o.four();
    let other = o.make(BO, &[T0 + 5 * DAY, T0 + 6 * DAY]).unwrap();
    assert_eq!(o.server.series_from(BO, made[2].meeting).unwrap(), made[2..], "the other series is not of this one");
    let single = o.server.schedule_meeting(&o.room, BO, &Draft { title: "Once", start_ms: T0 + DAY, duration: 30, agenda: "" }, T0).unwrap();
    o.server.join_meeting(CY, made[3].meeting, T0).unwrap();
    let (all, head) = (o.all(), o.heads());
    let mut stale = seen(&made[..3]);
    stale[2].1 += 1;
    let refused = |o: &mut Office, who: &str, meetings: &[(u64, u64)]| {
        let moved: Vec<Moved> =
            meetings.iter().map(|(meeting, version)| Moved { meeting: *meeting, version: *version, start_ms: T0 + DAY }).collect();
        let cancelled = o.server.cancel_series(who, meetings, T0).unwrap_err();
        let changed = o.server.change_series(who, &about("Mine", ""), &moved, T0).unwrap_err();
        assert_eq!(format!("{cancelled:?}"), format!("{changed:?}"));
        cancelled
    };
    assert!(matches!(refused(&mut o, BO, &stale), MeetingError::Conflict));
    assert!(matches!(refused(&mut o, BO, &seen(&made)), MeetingError::NotAllowed), "one was joined");
    assert!(matches!(refused(&mut o, CY, &seen(&made[..3])), MeetingError::NotAllowed));
    assert!(matches!(refused(&mut o, EVE, &seen(&made[..3])), MeetingError::NoSuchMeeting));
    for not_one_series in
        [vec![(made[0].meeting, 1), (made[0].meeting, 1)], vec![(made[0].meeting, 1), (other[0].meeting, 1)], vec![(single, 1)], vec![]]
    {
        assert!(matches!(refused(&mut o, BO, &not_one_series), MeetingError::BadField), "{not_one_series:?}");
    }
    // One that would have ended already, and a title that is none.
    let mut past = an_hour_later(&made[..3]);
    past[1].start_ms = T0 - DAY;
    assert!(matches!(o.server.change_series(BO, &about("Round", ""), &past, T0), Err(MeetingError::BadField)));
    assert!(matches!(o.server.change_series(BO, &about(" ", ""), &an_hour_later(&made[..3]), T0), Err(MeetingError::BadField)));
    assert_eq!((o.all(), o.heads()), (all, head));
}

#[test]
fn a_series_goes_up_ends_within_a_year_and_is_made_by_a_member() {
    let mut o = Office::new("limits");
    let head = o.heads();
    for starts in [
        vec![],
        vec![T0 + DAY],
        vec![T0 + 2 * DAY, T0 + DAY],
        vec![T0 + DAY, T0 + DAY],
        vec![T0 - DAY, T0 + DAY],
        vec![T0 + DAY, T0 + MAX_AHEAD_MS + 1],
    ] {
        assert!(matches!(o.make(BO, &starts), Err(MeetingError::BadField)), "{starts:?}");
    }
    let two = [T0 + DAY, T0 + 2 * DAY];
    assert!(matches!(o.make(GUEST, &two), Err(MeetingError::NotAllowed)));
    assert!(matches!(o.make(EVE, &two), Err(MeetingError::NoSuchRoom)));
    assert_eq!(o.heads(), head);
    o.make(BO, &[T0 + DAY, T0 + MAX_AHEAD_MS]).unwrap();
}

#[test]
fn an_app_makes_and_changes_them_over_the_wire() {
    let mut o = Office::new("wire");
    let room = o.room.clone();
    let mut told = |who: &str, more: u64, act: SeriesAct| {
        let mut connection = Connection::with_features(who, FEATURE_MEETINGS | FEATURE_MORE);
        let mut ask =
            |request: &Request| connection.receive_durable(&mut o.server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        ask(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&ask(&Request::MeetingSeries(act)));
        match decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 {
            Response::Error { code, .. } => Err(code),
            Response::Ok { .. } => Ok(decode_series(&decoder.next_frame().unwrap().unwrap()).unwrap().1),
        }
    };
    let make = SeriesAct::Make { room, every: Every::TwoWeeks, about: about("Round", ""), starts: vec![T0 + DAY, T0 + 15 * DAY] };
    assert_eq!(told(BO, 0, make.clone()), Err(E_NOT_ALLOWED), "an app that did not ask for them");
    let made = told(BO, more::MEETING_SERIES, make).unwrap();
    assert!(made.len() == 2 && made.iter().all(|one| one.every == Every::TwoWeeks));
    let between = SeriesAct::Between { from_ms: T0, to_ms: T0 + 7 * DAY };
    assert_eq!(told(CY, more::MEETING_SERIES, between).unwrap(), made[..1]);
    assert_eq!(told(CY, more::MEETING_SERIES, SeriesAct::From { meeting: made[0].meeting }).unwrap(), made);
    let change = SeriesAct::Change { about: about("Round", ""), meetings: an_hour_later(&made) };
    assert_eq!(told(CY, more::MEETING_SERIES, change.clone()), Err(E_NOT_ALLOWED));
    let changed = told(BO, more::MEETING_SERIES, change).unwrap();
    assert_eq!(told(BO, more::MEETING_SERIES, SeriesAct::Cancel { meetings: seen(&made) }), Err(E_CONFLICT));
    assert_eq!(told(BO, more::MEETING_SERIES, SeriesAct::Cancel { meetings: seen(&changed) }), Ok(vec![]));
}
