//! T485: who has read how far in a room is told to the others in it who show the same of themselves, in rooms of at most
//! twenty people; marking a message unread takes nothing back; and only a client that agreed to it may ask.
#![allow(clippy::unwrap_used)]

use std::fs;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::receipts::{MAX_PEOPLE, Receipts, decode_receipts};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// A room of Ana, Bo and Cy, and one of Ana and Bo.
fn start(name: &str) -> (std::path::PathBuf, DurableServer, String, String) {
    let path = std::env::temp_dir().join(format!("t485-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let all = server.create_room(ANA, "All").unwrap();
    server.add_member(&all, ANA, BO, Role::Member).unwrap();
    server.add_member(&all, ANA, CY, Role::Member).unwrap();
    let two = server.create_room(ANA, "Two").unwrap();
    server.add_member(&two, ANA, BO, Role::Member).unwrap();
    (path, server, all, two)
}

/// How far each of the others has read, for `user`.
#[track_caller]
fn read(server: &mut DurableServer, room: &str, user: &str) -> Vec<(String, u64)> {
    let receipts = server.receipts(room, user, None, T0).unwrap();
    assert!(receipts.on);
    receipts.people
}

fn at(people: &[(&str, u64)]) -> Vec<(String, u64)> {
    people.iter().map(|(person, cursor)| ((*person).to_owned(), *cursor)).collect()
}

#[test]
fn who_has_read_how_far_is_told_and_never_taken_back() {
    let (path, mut server, all, two) = start("rules");
    let first = server.post(&all, ANA, "One", T0).unwrap();
    let second = server.post(&all, ANA, "Two", T0).unwrap();
    server.mark_read(&all, BO, second).unwrap();
    assert_eq!(read(&mut server, &all, ANA), at(&[(BO, second), (CY, 0)]));
    assert_eq!(read(&mut server, &two, ANA), at(&[(BO, 0)]), "it is another room");
    assert!(server.receipts(&two, CY, None, T0).is_err(), "who is not in it is not told");

    // Bo wants to come back to it. He has seen it all the same.
    server.mark_unread(&all, BO, first).unwrap();
    assert_eq!(read(&mut server, &all, ANA), at(&[(BO, second), (CY, 0)]));
    server.mark_read(&all, BO, first).unwrap();
    assert_eq!(read(&mut server, &all, ANA), at(&[(BO, second), (CY, 0)]), "nor by reading the first of the two again");
    // An old client marks more read than there is.
    server.mark_read(&all, CY, u64::MAX).unwrap();
    let third = server.post(&all, ANA, "Three", T0).unwrap();
    assert_eq!(read(&mut server, &all, ANA), at(&[(BO, second), (CY, second)]), "{third}");

    drop(server);
    let mut server = DurableServer::open(&path).unwrap();
    assert_eq!(read(&mut server, &all, ANA), at(&[(BO, second), (CY, second)]), "after a restart");
    drop(server);
    fs::remove_file(path).unwrap();
}

#[test]
fn who_shows_nothing_sees_nothing() {
    let (path, mut server, all, _) = start("choice");
    let first = server.post(&all, ANA, "One", T0).unwrap();
    server.mark_read(&all, BO, first).unwrap();
    server.mark_read(&all, CY, first).unwrap();
    assert!(server.receipts("", BO, None, T0).unwrap().on, "on until somebody turns them off");
    assert_eq!(server.receipts(&all, BO, Some(false), T0).unwrap(), Receipts::default());
    assert_eq!(read(&mut server, &all, ANA), at(&[(CY, first)]));

    // Only a change is recorded.
    let size = fs::metadata(&path).unwrap().len();
    server.receipts("", BO, Some(false), T0).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), size);
    drop(server);
    let mut server = DurableServer::open(&path).unwrap();
    assert_eq!(server.receipts(&all, BO, None, T0).unwrap(), Receipts::default(), "after a restart");
    assert_eq!(server.receipts(&all, BO, Some(true), T0).unwrap(), Receipts { on: true, people: at(&[(ANA, 0), (CY, first)]) });
    assert_eq!(read(&mut server, &all, ANA), at(&[(BO, first), (CY, first)]));
    drop(server);
    fs::remove_file(path).unwrap();
}

#[test]
fn a_large_room_has_none() {
    let (path, mut server, all, _) = start("large");
    for number in 3..MAX_PEOPLE {
        server.add_member(&all, ANA, &format!("p{number}@example.org"), Role::Member).unwrap();
    }
    assert_eq!(read(&mut server, &all, ANA).len(), MAX_PEOPLE - 1);
    server.add_member(&all, ANA, "one-more@example.org", Role::Member).unwrap();
    assert!(read(&mut server, &all, ANA).is_empty());
    drop(server);
    fs::remove_file(path).unwrap();
}

/// The answers to `requests` on one connection of Ana's.
fn answers(connection: &mut Connection, server: &mut DurableServer, requests: &[Request]) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = requests.iter().flat_map(|request| encode(&encode_request(9, request).unwrap()).unwrap()).collect();
    let mut decoder = Decoder::new();
    decoder.push(&connection.receive_durable(server, &bytes, T0).unwrap());
    std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
}

#[test]
fn only_a_client_that_agreed_may_ask() {
    let (path, mut server, all, _) = start("agreed");
    let ask = Request::Receipts { room: all, set: None };
    let mut connection = Connection::with_features(ANA, FEATURE_MORE);
    let refused = answers(&mut connection, &mut server, std::slice::from_ref(&ask));
    assert!(refused.len() == 1 && matches!(decode_response(&refused[0]).unwrap(), (9, Response::Error { .. })), "{refused:?}");

    let told = answers(&mut connection, &mut server, &[Request::MoreFeatures { features: more::RECEIPTS }, ask]);
    assert_eq!(decode_response(&told[1]).unwrap(), (9, Response::Ok { cursor: 0 }));
    assert_eq!(decode_receipts(&told[2]).unwrap(), (9, Receipts { on: true, people: at(&[(BO, 0), (CY, 0)]) }));
    drop(server);
    fs::remove_file(path).unwrap();
}
