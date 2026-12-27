//! T483: who writes a message in a room is known for a few seconds after they last said so, to the others in that room
//! only, until their message is there; and only a client that agreed to it may ask.
#![allow(clippy::unwrap_used)]

use std::fs;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::presence::Choice;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::writing::decode_writing;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::writing::WRITING_MS;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// A room of Ana, Bo and Cy, and one of Ana and Bo.
fn start(name: &str) -> (std::path::PathBuf, DurableServer, String, String) {
    let path = std::env::temp_dir().join(format!("t483-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let all = server.create_room(ANA, "All").unwrap();
    server.add_member(&all, ANA, BO, Role::Member).unwrap();
    server.add_member(&all, ANA, CY, Role::Member).unwrap();
    let two = server.create_room(ANA, "Two").unwrap();
    server.add_member(&two, ANA, BO, Role::Member).unwrap();
    (path, server, all, two)
}

#[test]
fn a_person_writes_until_they_stop_or_send() {
    let (path, mut server, all, two) = start("rules");
    let nobody: [&str; 0] = [];
    assert_eq!(server.writing(&all, ANA, false, T0).unwrap(), nobody);
    assert_eq!(server.writing(&all, BO, true, T0).unwrap(), nobody, "nobody is told of themself");
    assert_eq!(server.writing(&all, ANA, true, T0).unwrap(), [BO]);
    assert_eq!(server.writing(&all, CY, false, T0).unwrap(), [ANA, BO]);
    assert_eq!(server.writing(&two, ANA, false, T0).unwrap(), nobody, "it is another room");
    assert!(server.writing(&two, CY, false, T0).is_err() && server.writing(&two, CY, true, T0).is_err(), "who is not in it is not told");

    // Somebody else's message ends nothing, one's own does; what is written after it counts again.
    server.post(&all, BO, "Here it is", T0 + 1).unwrap();
    assert_eq!(server.writing(&all, CY, false, T0 + 1).unwrap(), [ANA]);
    server.writing(&all, BO, true, T0 + 2).unwrap();
    assert_eq!(server.writing(&all, CY, false, T0 + 2).unwrap(), [ANA, BO]);

    assert_eq!(server.writing(&all, CY, false, T0 + WRITING_MS + 1).unwrap(), [BO], "Ana stopped");
    assert_eq!(server.writing(&all, CY, false, T0 + WRITING_MS + 2).unwrap(), nobody);

    // Appearing offline would be undone by it.
    let later = T0 + 60_000;
    server.set_status(BO, Choice::Offline, "", 0, later).unwrap();
    server.writing(&all, BO, true, later).unwrap();
    assert_eq!(server.writing(&all, CY, false, later).unwrap(), nobody);
    drop(server);
    fs::remove_file(path).unwrap();
}

#[test]
fn who_left_the_room_no_longer_writes_there() {
    let (path, mut server, all, _) = start("left");
    server.writing(&all, BO, true, T0).unwrap();
    server.remove_member(&all, ANA, BO).unwrap();
    assert!(server.writing(&all, ANA, false, T0).unwrap().is_empty());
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
    server.writing(&all, BO, true, T0).unwrap();
    let ask = Request::Writing { room: all, writing: false };
    let mut connection = Connection::with_features(ANA, FEATURE_MORE);
    let refused = answers(&mut connection, &mut server, std::slice::from_ref(&ask));
    assert!(refused.len() == 1 && matches!(decode_response(&refused[0]).unwrap(), (9, Response::Error { .. })), "{refused:?}");

    let told = answers(&mut connection, &mut server, &[Request::MoreFeatures { features: more::WRITING }, ask]);
    assert_eq!(decode_response(&told[1]).unwrap(), (9, Response::Ok { cursor: 0 }));
    assert_eq!(decode_writing(&told[2]).unwrap(), (9, vec![BO.to_owned()]));
    drop(server);
    fs::remove_file(path).unwrap();
}
