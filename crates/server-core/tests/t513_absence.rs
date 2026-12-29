//! T513: a person is out of office from one time until another. Whoever shares a room with them is told while it lasts, they
//! themself before it too; it holds after a restart, cannot be set to end in the past, and an app that does not know it gets
//! the frame it always got.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::presence::{Absence, Choice, MAX_ABSENCE_MS, NOT_HERE, State, decode_presence};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_BAD_TEXT;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const DAY: u64 = 86_400_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

fn start(name: &str) -> (std::path::PathBuf, DurableServer, String) {
    let path = std::env::temp_dir().join(format!("t513-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    (path, server, room)
}

fn absence(from: u64, until: u64, text: &str) -> Absence {
    Absence { from_ms: T0 + from * DAY, until_ms: T0 + until * DAY, text: text.into() }
}

#[test]
fn others_are_told_while_it_lasts_and_after_a_restart() {
    let (path, mut server, room) = start("lasts");
    server.create_room(CY, "Elsewhere").unwrap();
    let trip = absence(2, 5, "Ask Cy about orders");
    assert!(server.set_absence(BO, Some(trip.clone()), T0).unwrap());
    let written = fs::metadata(&path).unwrap().len();
    assert!(server.set_absence(BO, Some(trip.clone()), T0).unwrap());
    assert_eq!(fs::metadata(&path).unwrap().len(), written, "the same again is no record");
    drop(server);

    let mut server = DurableServer::open(&path).unwrap();
    let told = |server: &mut DurableServer, who: &str, now: u64| server.here(who, NOT_HERE, now).absent;
    assert_eq!(told(&mut server, ANA, T0 + 2 * DAY - 1), [], "not yet");
    assert_eq!(told(&mut server, ANA, T0 + 2 * DAY), [(BO.to_owned(), trip.clone())]);
    assert_eq!(told(&mut server, ANA, T0 + 5 * DAY), [], "it is over");
    assert_eq!(told(&mut server, CY, T0 + 3 * DAY), [], "no room is shared");
    assert_eq!(told(&mut server, BO, T0 + 3 * DAY), [], "that is not somebody else");

    let own = |server: &mut DurableServer, now| server.here(BO, 0, now).absence;
    assert_eq!(own(&mut server, T0), Some(trip.clone()), "they see it before it begins");
    assert_eq!(own(&mut server, T0 + 5 * DAY), None);
    let now = T0 + 3 * DAY;
    server.set_status(BO, Choice::Busy, "", 0, now).unwrap();
    server.here(BO, 0, now);
    assert_eq!(server.here(ANA, 0, now).people[0].1.state, State::Busy, "what they do and chose is said as before");

    assert!(server.set_absence(BO, None, now).unwrap());
    assert_eq!(told(&mut server, ANA, now), []);
    drop(server);
    let mut server = DurableServer::open(&path).unwrap();
    assert_eq!(server.here(ANA, 0, now).absent, []);
    assert!(server.set_absence(BO, Some(trip), now).unwrap());
    server.remove_member(&room, ANA, BO).unwrap();
    assert_eq!(server.here(ANA, 0, now).absent, []);
    fs::remove_file(&path).unwrap();
}

#[test]
fn what_cannot_be_is_refused_and_an_older_app_gets_what_it_knows() {
    let (path, mut server, _) = start("refused");
    let ask = |server: &mut DurableServer, connection: &mut Connection, request: &Request| {
        let out = connection.receive_durable(server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_presence(&frame).unwrap().1))
    };
    let agreed = |server: &mut DurableServer, who: &str, features| {
        let mut connection = Connection::with_features(who, FEATURE_MORE);
        ask(server, &mut connection, &Request::MoreFeatures { features });
        connection
    };
    let mut bo = agreed(&mut server, BO, more::ALL);
    let set = |absence| Request::SetAbsence { absence: Some(absence) };
    let too_far = Absence { until_ms: T0 + MAX_ABSENCE_MS + 1, ..absence(0, 1, "") };
    let past = Absence { from_ms: T0 - 2, until_ms: T0, text: String::new() };
    for wrong in [past, too_far] {
        let (answer, _) = ask(&mut server, &mut bo, &set(wrong));
        assert!(matches!(answer, Response::Error { code: E_BAD_TEXT, .. }), "{answer:?}");
    }
    assert_eq!(ask(&mut server, &mut bo, &set(absence(0, 1, "Back tomorrow"))), (Response::Ok { cursor: 0 }, None));

    let here = Request::Here { idle_s: 0, known: 0 };
    let mut old = agreed(&mut server, ANA, more::ALL & !more::ABSENCE);
    let (before, Some(told)) = ask(&mut server, &mut old, &here) else { panic!() };
    assert_eq!((told.absence, told.absent), (None, Vec::new()));
    assert!(matches!(ask(&mut server, &mut old, &set(absence(0, 1, ""))).0, Response::Error { .. }));
    let mut ana = agreed(&mut server, ANA, more::ALL);
    let (now, Some(told)) = ask(&mut server, &mut ana, &here) else { panic!() };
    assert_eq!(told.absent, [(BO.to_owned(), absence(0, 1, "Back tomorrow"))]);
    assert_ne!(before, now, "a change is noticed by the cursor");
    let refused = (0..60).filter(|day| server.set_absence(BO, Some(absence(1, day + 2, "")), T0).is_err()).count();
    assert!(refused > 0, "a client cannot fill the journal");
    fs::remove_file(&path).unwrap();
}
