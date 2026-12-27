//! T481: what others see of a person: there, away or gone by what their devices say, in a call while they are in one, or
//! what they chose, with its line and its end; only for people who share a room; the choice outlasts a restart.
#![allow(clippy::unwrap_used)]

use std::fs;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::presence::{Choice, NOT_HERE, State, decode_presence};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// What Ana sees of Bo at `now`, without being there herself.
fn bo(server: &mut DurableServer, now: u64) -> (State, String) {
    let people = server.here(ANA, NOT_HERE, now).people;
    people.into_iter().find(|(person, _)| person == BO).map_or((State::Offline, String::new()), |(_, shown)| (shown.state, shown.text))
}

fn state(server: &mut DurableServer, now: u64) -> State {
    bo(server, now).0
}

fn start(name: &str) -> (std::path::PathBuf, DurableServer, String) {
    let path = std::env::temp_dir().join(format!("t481-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    (path, server, room)
}

#[test]
fn what_a_person_does_says_whether_they_are_there() {
    let (path, mut server, room) = start("automatic");
    assert_eq!(server.here(ANA, NOT_HERE, T0).own.state, State::Offline);
    assert_eq!(server.here(ANA, NOT_HERE, T0).own.state, State::Offline, "asking is not being there");
    assert_eq!(state(&mut server, T0), State::Offline);
    server.here(BO, 0, T0);
    assert_eq!(state(&mut server, T0 + MINUTE), State::Available);
    assert_eq!(state(&mut server, T0 + 2 * MINUTE), State::Offline, "no device said so for that long");

    // One device lies unused while the person uses another; then neither is used.
    server.here(BO, 3_600, T0 + 3 * MINUTE);
    server.here(BO, 10, T0 + 3 * MINUTE);
    server.here(BO, 3_600, T0 + 3 * MINUTE);
    assert_eq!(state(&mut server, T0 + 3 * MINUTE), State::Available);
    server.here(BO, 400, T0 + 9 * MINUTE);
    assert_eq!(state(&mut server, T0 + 9 * MINUTE), State::Away);

    let call = server.call_start(&room, BO, false, T0 + 9 * MINUTE).unwrap();
    assert_eq!(state(&mut server, T0 + 9 * MINUTE), State::InCall);
    server.set_status(BO, Choice::DoNotDisturb, "", 0, T0 + 9 * MINUTE).unwrap();
    assert_eq!(state(&mut server, T0 + 9 * MINUTE), State::DoNotDisturb, "nobody should ring them");
    server.set_status(BO, Choice::Available, "", 0, T0 + 9 * MINUTE).unwrap();
    assert_eq!(state(&mut server, T0 + 9 * MINUTE), State::InCall);
    server.call_leave(&room, BO, call, T0 + 9 * MINUTE).unwrap();
    assert_eq!(state(&mut server, T0 + 9 * MINUTE), State::Available, "what they chose, used or not");
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_choice_and_its_line_hold_until_their_end_and_after_a_restart() {
    let (path, mut server, _) = start("chosen");
    server.set_status(BO, Choice::Busy, "In the workshop", 60, T0).unwrap();
    assert_eq!(bo(&mut server, T0), (State::Offline, "In the workshop".into()), "not there, but what they wrote is");
    let written = fs::metadata(&path).unwrap().len();
    server.set_status(BO, Choice::Busy, "In the workshop", 60, T0).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), written, "the same again is no record");
    drop(server);

    let mut server = DurableServer::open(&path).unwrap();
    let own = server.here(BO, 0, T0 + 59 * MINUTE);
    assert_eq!((own.choice, own.own.state, own.own.until_ms), (Choice::Busy, State::Busy, T0 + 60 * MINUTE));
    server.here(BO, 0, T0 + 60 * MINUTE);
    assert_eq!(bo(&mut server, T0 + 60 * MINUTE), (State::Available, String::new()));
    assert_eq!(server.here(BO, 0, T0 + 60 * MINUTE).choice, Choice::Automatic);

    server.set_status(BO, Choice::Offline, "", 0, T0 + 61 * MINUTE).unwrap();
    assert_eq!(state(&mut server, T0 + 61 * MINUTE), State::Offline);
    let own = server.here(BO, 0, T0 + 61 * MINUTE);
    assert_eq!((own.choice, own.own.state), (Choice::Offline, State::Offline));
    let refused = (0..60).filter(|minutes| server.set_status(BO, Choice::Busy, "", minutes + 1, T0 + 61 * MINUTE).is_err()).count();
    assert!(refused > 0, "a client cannot fill the journal");
    fs::remove_file(&path).unwrap();
}

#[test]
fn only_people_in_a_shared_room_are_told_and_only_of_changes() {
    let (path, mut server, room) = start("told");
    server.create_room(CY, "Elsewhere").unwrap();
    server.here(CY, 0, T0);
    server.here(BO, 0, T0);

    let ask = |server: &mut DurableServer, connection: &mut Connection, request: &Request, now| {
        let out = connection.receive_durable(server, &encode(&encode_request(1, request).unwrap()).unwrap(), now).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_presence(&frame).unwrap().1))
    };
    let here = |known| Request::Here { idle_s: 0, known };
    let mut ana = Connection::with_features(ANA, FEATURE_MORE);
    assert!(matches!(ask(&mut server, &mut ana, &here(0), T0).0, Response::Error { .. }));
    ask(&mut server, &mut ana, &Request::MoreFeatures { features: more::ALL }, T0);
    let (Response::Ok { cursor }, Some(told)) = ask(&mut server, &mut ana, &here(0), T0) else { panic!() };
    assert_eq!(told.people.iter().map(|(person, _)| person.as_str()).collect::<Vec<_>>(), [BO], "not Cy, nor Ana herself");
    assert_eq!(ask(&mut server, &mut ana, &here(cursor), T0 + 1), (Response::Ok { cursor }, None));
    server.set_status(BO, Choice::Busy, "", 0, T0 + 2).unwrap();
    assert!(ask(&mut server, &mut ana, &here(cursor), T0 + 2).1.is_some());
    let set = Request::SetStatus { choice: Choice::Away, text: "Lunch".into(), minutes: 30 };
    assert_eq!(ask(&mut server, &mut ana, &set, T0 + 3), (Response::Ok { cursor: 0 }, None));
    assert_eq!(server.here(BO, 0, T0 + 3).people[0].1.text, "Lunch");
    server.remove_member(&room, ANA, BO).unwrap();
    assert_eq!(server.here(BO, 0, T0 + 4).people, []);
    fs::remove_file(&path).unwrap();
}
