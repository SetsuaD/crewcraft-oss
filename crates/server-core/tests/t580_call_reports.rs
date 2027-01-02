//! T580: what the apps say of the sound of their calls is counted for the day the call started: which reports are taken,
//! what they count as, and that the counts are the same after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::call_report::{CallReport, Reached, Worked};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::call_reports::{Counts, PATIENCE_MS};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_NO_SUCH_CALL, E_NOT_ALLOWED, E_RATE_LIMITED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const DAY: u64 = 86_400_000;
/// 2027-01-15, 00:00 UTC.
const MIDNIGHT: u64 = 1_799_971_200_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const GOOD: CallReport =
    CallReport { reached: Reached::Connected, waited_ms: 800, connected_s: 600, poor_s: 30, cuts: 0, microphone: Worked::Yes, speaker: Worked::Yes };

struct Journal(PathBuf);

impl Journal {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t580-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    fn open(&self) -> DurableServer {
        DurableServer::open(&self.0).unwrap()
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Somebody's app, and the time it is.
struct App {
    connection: Connection,
    now: u64,
}

impl App {
    fn new(who: &str, features: u64, server: &mut DurableServer, now: u64) -> Self {
        let mut app = Self { connection: Connection::with_features(who, FEATURE_MORE | FEATURE_CALLS), now };
        app.ask(server, &Request::MoreFeatures { features });
        app
    }

    fn ask(&mut self, server: &mut DurableServer, request: &Request) -> Response {
        self.now += 500;
        let bytes = encode(&encode_request(7, request).unwrap()).unwrap();
        let out = self.connection.receive_durable(server, &bytes, self.now).unwrap();
        let mut answer = Decoder::new();
        answer.push(&out);
        decode_response(&answer.next_frame().unwrap().unwrap()).unwrap().1
    }

    fn says(&mut self, server: &mut DurableServer, call: u64, report: CallReport) -> Result<u64, u16> {
        match self.ask(server, &Request::CallReport { call, report }) {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(code),
        }
    }
}

#[test]
fn reports_count_for_the_day_the_call_started() {
    let journal = Journal::new("days");
    let mut server = journal.open();
    let room = server.create_room(ANA, "Site north").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    // It began just before midnight; everybody was out of it after that.
    let call = server.call_start(&room, ANA, false, MIDNIGHT - 1).unwrap();
    server.call_join(&room, BO, call, MIDNIGHT).unwrap();
    server.call_leave(&room, ANA, call, MIDNIGHT + 1).unwrap();
    server.call_leave(&room, BO, call, MIDNIGHT + 1).unwrap();
    let later = server.call_start(&room, ANA, false, MIDNIGHT + 1).unwrap();

    let (mut ana, mut bo) = (App::new(ANA, more::ALL, &mut server, MIDNIGHT), App::new(BO, more::ALL, &mut server, MIDNIGHT));
    let never = CallReport { waited_ms: PATIENCE_MS, connected_s: 0, poor_s: 0, ..GOOD };
    for report in [
        GOOD,
        CallReport { waited_ms: 1_600, poor_s: 60, cuts: 3, ..GOOD },
        CallReport { reached: Reached::Nothing, ..never },
        CallReport { reached: Reached::Answer, microphone: Worked::Denied, speaker: Worked::No, ..never },
        // Out again before there could be any sound.
        CallReport { reached: Reached::Answer, waited_ms: PATIENCE_MS - 1, ..never },
    ] {
        assert_eq!(ana.says(&mut server, call, report), Ok(0));
    }
    assert_eq!(bo.says(&mut server, call, GOOD), Ok(0));
    assert_eq!(ana.says(&mut server, later, GOOD), Ok(0));

    let first = Counts { reports: 6, no_server: 1, no_way: 1, cut: 1, poor: 1, no_microphone: 1, no_speaker: 1, connected: 3, waited_ms: 3_200 };
    let second = Counts { reports: 1, connected: 1, waited_ms: 800, ..Counts::default() };
    let check = |server: &DurableServer| {
        let (each, all) = server.call_quality(MIDNIGHT + DAY - 1, 3);
        let days: Vec<_> = each.iter().map(|(day, counts)| (day.to_string(), *counts)).collect();
        let day = |day: &str, counts| (day.to_owned(), counts);
        assert_eq!(days, [day("2027-01-13", Counts::default()), day("2027-01-14", first), day("2027-01-15", second)]);
        assert_eq!((all.reports, all.no_way, all.cut, all.wait_ms()), (7, 1, 1, Some(1_000)));
        assert_eq!(server.call_quality(MIDNIGHT, 1).1, second, "only the days asked for");
        assert_eq!(Counts::default().wait_ms(), None);
    };
    check(&server);
    drop(server);
    check(&journal.open());
}

#[test]
fn only_who_was_in_the_call_is_heard_and_not_without_end() {
    let journal = Journal::new("who");
    let mut server = journal.open();
    let room = server.create_room(ANA, "Site north").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    let call = server.call_start(&room, ANA, false, MIDNIGHT).unwrap();

    let mut bo = App::new(BO, more::ALL, &mut server, MIDNIGHT);
    assert_eq!(bo.says(&mut server, call, GOOD), Err(E_NO_SUCH_CALL), "he was not in it");
    let mut ana = App::new(ANA, more::ALL, &mut server, MIDNIGHT);
    assert_eq!(ana.says(&mut server, call + 1, GOOD), Err(E_NO_SUCH_CALL));
    let mut old = App::new(ANA, more::ALL & !more::CALL_REPORTS, &mut server, MIDNIGHT);
    assert_eq!(old.says(&mut server, call, GOOD), Err(E_NOT_ALLOWED));
    assert_eq!(server.call_quality(MIDNIGHT, 1).1, Counts::default());

    let answers: Vec<_> = (0..200)
        .map(|_| {
            ana.now = MIDNIGHT;
            ana.says(&mut server, call, GOOD)
        })
        .collect();
    let taken = answers.iter().filter(|answer| answer.is_ok()).count();
    assert!(taken > 0 && answers.last() == Some(&Err(E_RATE_LIMITED)), "{taken}");
    assert_eq!(server.call_quality(MIDNIGHT, 1).1.reports, taken);
}
