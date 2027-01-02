//! T559: a person gives the days and hours they work. Whoever shares a room with them learns them, also after a restart, and
//! nobody else; hours nobody can have are refused, and an app that did not say it knows them cannot ask.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::work_hours::{AllHours, Hours, HoursAsk, decode_work_hours};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const WEEK: Hours = Hours { days: 0b1_1111, from: 8 * 60, to: 17 * 60, offset: -360 };
const NIGHTS: Hours = Hours { days: 0b110_0000, from: 22 * 60, to: 6 * 60, offset: 60 };

fn start(name: &str) -> (std::path::PathBuf, DurableServer, String) {
    let path = std::env::temp_dir().join(format!("t559-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    (path, server, room)
}

#[test]
fn whoever_shares_a_room_learns_them_also_after_a_restart() {
    let (path, mut server, room) = start("told");
    let again = server.create_room(BO, "Another with both").unwrap();
    server.add_member(&again, BO, ANA, Role::Member).unwrap();
    server.create_room(CY, "Elsewhere").unwrap();
    assert!(server.give_work_hours(BO, Some(WEEK), T0).unwrap());
    assert!(server.give_work_hours(CY, Some(NIGHTS), T0).unwrap());
    let written = fs::metadata(&path).unwrap().len();
    assert!(server.give_work_hours(BO, Some(WEEK), T0).unwrap());
    assert_eq!(fs::metadata(&path).unwrap().len(), written, "the same again is no record");
    drop(server);

    let mut server = DurableServer::open(&path).unwrap();
    assert_eq!(server.work_hours(ANA), AllHours { own: None, people: vec![(BO.to_owned(), WEEK)] });
    assert_eq!(server.work_hours(BO), AllHours { own: Some(WEEK), people: Vec::new() });
    server.add_member(&room, ANA, CY, Role::Member).unwrap();
    assert_eq!(server.work_hours(ANA).people, [(BO.to_owned(), WEEK), (CY.to_owned(), NIGHTS)]);

    assert!(server.give_work_hours(CY, None, T0).unwrap());
    drop(server);
    let mut server = DurableServer::open(&path).unwrap();
    assert_eq!(server.work_hours(ANA).people, [(BO.to_owned(), WEEK)]);
    for room in [&room, &again] {
        server.remove_member(room, if *room == again { BO } else { ANA }, if *room == again { ANA } else { BO }).unwrap();
    }
    assert_eq!(server.work_hours(ANA).people, [], "they share no room any more");
    fs::remove_file(&path).unwrap();
}

#[test]
fn an_app_asks_with_what_it_knows_and_one_that_does_not_know_them_cannot() {
    let (path, mut server, _) = start("asked");
    let ask = |server: &mut DurableServer, connection: &mut Connection, request: Request| {
        let out = connection.receive_durable(server, &encode(&encode_request(7, &request).unwrap()).unwrap(), T0).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_work_hours(&frame).unwrap()))
    };
    let agreed = |server: &mut DurableServer, who: &str, features| {
        let mut connection = Connection::with_features(who, FEATURE_MORE);
        ask(server, &mut connection, Request::MoreFeatures { features });
        connection
    };
    let read = |known| Request::WorkHours(HoursAsk::Read { known });
    let give = |hours| Request::WorkHours(HoursAsk::Give { hours });
    let mut ana = agreed(&mut server, ANA, more::ALL);
    let mut bo = agreed(&mut server, BO, more::ALL);
    let (Response::Ok { cursor: none }, Some(all)) = ask(&mut server, &mut ana, read(0)) else { panic!() };
    assert_eq!(all, (7, AllHours::default()));
    assert_eq!(ask(&mut server, &mut bo, give(Some(WEEK))), (Response::Ok { cursor: 0 }, None));
    let (Response::Ok { cursor }, Some(all)) = ask(&mut server, &mut ana, read(none)) else { panic!() };
    assert_eq!(all, (7, AllHours { own: None, people: vec![(BO.to_owned(), WEEK)] }));
    assert_eq!(ask(&mut server, &mut ana, read(cursor)), (Response::Ok { cursor }, None), "nothing is new");
    assert!(!server.give_work_hours(BO, Some(Hours { to: WEEK.from, ..WEEK }), T0).unwrap());

    let mut old = agreed(&mut server, ANA, more::ALL & !more::WORK_HOURS);
    for request in [read(0), give(Some(WEEK))] {
        assert!(matches!(ask(&mut server, &mut old, request), (Response::Error { .. }, None)));
    }
    assert_eq!(server.work_hours(ANA).own, None);
    let refused = (0..60).filter(|minute| server.give_work_hours(BO, Some(Hours { from: *minute, ..WEEK }), T0).is_err()).count();
    assert!(refused > 0, "a client cannot fill the journal");
    fs::remove_file(&path).unwrap();
}
