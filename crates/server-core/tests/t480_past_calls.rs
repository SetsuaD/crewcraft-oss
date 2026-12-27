//! T480: which calls a person is shown: those they were in, those that go on in their rooms and those they missed, only
//! in rooms they are in, the same after a restart; and not to a client that did not agree to them.
#![allow(clippy::unwrap_used)]

use std::fs;

use crewcraft_proto::call_history::PastCall;
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";

fn ids(server: &DurableServer, user: &str, missed: bool) -> Vec<u64> {
    server.past_calls(user, missed, 0).0.into_iter().map(|call| call.call).collect()
}

#[test]
fn a_person_sees_their_calls_and_those_of_their_rooms_since_they_came() {
    let path = std::env::temp_dir().join(format!("t480-calls-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    server.add_member(&room, ANA, CY, Role::Member).unwrap();
    let first = server.call_start(&room, ANA, true, T0).unwrap();
    server.call_join(&room, BO, first, T0 + 1_000).unwrap();
    server.add_member(&room, ANA, DEE, Role::Member).unwrap();
    server.call_leave(&room, BO, first, T0 + 2_000).unwrap();
    server.call_leave(&room, ANA, first, T0 + 3_000).unwrap();
    let second = server.call_start(&room, BO, false, T0 + 4_000).unwrap();

    for _ in 0..2 {
        for (who, all, missed) in [(ANA, vec![second, first], vec![]), (CY, vec![second, first], vec![first]), (DEE, vec![second], vec![])] {
            assert_eq!((ids(&server, who, false), ids(&server, who, true)), (all, missed), "{who}");
        }
        assert_eq!(server.past_calls("stranger@example.org", false, 0), (vec![], false));
        let (calls, more) = server.past_calls(BO, false, second);
        let seen = PastCall {
            call: first,
            room: room.clone(),
            started_by: ANA.into(),
            video: true,
            joined: true,
            missed: false,
            started_ms: T0,
            ended_ms: Some(T0 + 3_000),
            people: 2,
        };
        assert_eq!((calls, more), (vec![seen], false));
        assert_eq!(server.past_calls(BO, false, 0).0[0].ended_ms, None, "it goes on");
        drop(server);
        server = DurableServer::open(&path).unwrap();
    }
    server.remove_member(&room, ANA, BO).unwrap();
    assert_eq!(ids(&server, BO, false), [0; 0], "out of the room, out of its calls");

    // Only a client that agreed to the feature may ask.
    let mut ask = |connection: &mut Connection, request: &Request| {
        let out = connection.receive_durable(&mut server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0 + 5_000).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1
    };
    let list = Request::ListCalls { missed: false, before: 0 };
    let mut ana = Connection::with_features(ANA, FEATURE_CALLS | FEATURE_MORE);
    assert!(matches!(ask(&mut ana, &list), Response::Error { .. }));
    ask(&mut ana, &Request::MoreFeatures { features: more::ALL });
    assert_eq!(ask(&mut ana, &list), Response::Ok { cursor: 2 });
    fs::remove_file(&path).unwrap();
}
