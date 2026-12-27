//! T492: a search finds every message of a person's rooms page after page, the newest first by when it was sent whatever
//! room it is in, in the rooms that were asked for; and only for a client that agreed to it.
#![allow(clippy::unwrap_used)]

use std::fs;

use crewcraft_proto::find::{Ask, Found, MAX_FOUND, Scope};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MORE, FEATURE_SEARCH, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::{Bundle, BundleMessage, BundleRoom, RoomKind};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn ask(query: &str) -> Ask {
    Ask { query: query.into(), ..Ask::default() }
}

fn texts(server: &DurableServer, user: &str, ask: &Ask) -> Vec<String> {
    server.find(user, ask).0.into_iter().map(|found| found.snippet).collect()
}

/// An archive room of two old messages, for Ana and Bo.
fn old_talk() -> Bundle {
    let message = |key: &str, minute: u64, text: &str| BundleMessage {
        room: "old".into(),
        key: key.into(),
        author: BO.into(),
        sent_ms: T0 - 1_000 * MINUTE + minute * MINUTE,
        text: text.into(),
        ..BundleMessage::default()
    };
    Bundle {
        source: "teams".into(),
        rooms: vec![BundleRoom { key: "old".into(), kind: RoomKind::Channel, name: "Old talk".into(), members: vec![ANA.into(), BO.into()] }],
        messages: vec![message("a", 1, "the first plan"), message("b", 2, "the second plan")],
    }
}

#[test]
fn the_newest_come_first_over_all_rooms_or_those_that_were_asked_for() {
    let path = std::env::temp_dir().join(format!("t492-find-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let busy = server.create_room(ANA, "Busy").unwrap();
    let quiet = server.create_room(ANA, "Quiet").unwrap();
    server.add_member(&busy, ANA, BO, Role::Member).unwrap();
    server.post(&quiet, ANA, "plan one", T0).unwrap();
    for n in 1..4 {
        server.post(&busy, ANA, &format!("nothing {n}"), T0 + n * MINUTE).unwrap();
    }
    server.post(&busy, BO, "plan two", T0 + 5 * MINUTE).unwrap();
    // A low number in its room, but the newest message.
    let newest = server.post(&quiet, ANA, "plan three", T0 + 6 * MINUTE).unwrap();
    server.import(&old_talk(), &|address| [ANA, BO].contains(&address), false).unwrap();

    for _ in 0..2 {
        assert_eq!(texts(&server, ANA, &ask("plan")), ["plan three", "plan two", "plan one", "the second plan", "the first plan"]);
        assert_eq!(texts(&server, ANA, &Ask { scope: Scope::Active, ..ask("plan") }), ["plan three", "plan two", "plan one"]);
        assert_eq!(texts(&server, ANA, &Ask { scope: Scope::Archive, ..ask("plan") }), ["the second plan", "the first plan"]);
        assert_eq!(texts(&server, ANA, &Ask { room: Some(quiet.clone()), ..ask("plan") }), ["plan three", "plan one"]);
        assert_eq!(texts(&server, BO, &ask("plan")), ["plan two", "the second plan", "the first plan"]);
        assert_eq!(server.find(BO, &Ask { room: Some(quiet.clone()), ..ask("plan") }), (vec![], false), "a room he is not in");
        let (first, more) = server.find(ANA, &ask("three"));
        assert_eq!((first[0].place.sent_ms, first[0].place.cursor, first[0].author.as_str(), more), (T0 + 6 * MINUTE, newest, ANA, false));
        drop(server);
        server = DurableServer::open(&path).unwrap();
    }

    // Only a client that agreed to the feature may ask.
    let mut answer = |connection: &mut Connection, request: &Request| {
        let out = connection.receive_durable(&mut server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0 + 9 * MINUTE).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1
    };
    let find = Request::Find(ask("plan"));
    let mut ana = Connection::with_features(ANA, FEATURE_SEARCH | FEATURE_MORE);
    assert!(matches!(answer(&mut ana, &find), Response::Error { .. }));
    answer(&mut ana, &Request::MoreFeatures { features: more::ALL });
    assert_eq!(answer(&mut ana, &find), Response::Ok { cursor: 5 });
    fs::remove_file(&path).unwrap();
}

#[test]
fn pages_follow_one_another_without_a_gap_or_a_message_twice() {
    let path = std::env::temp_dir().join(format!("t492-pages-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let rooms = [server.create_room(ANA, "One").unwrap(), server.create_room(ANA, "Two").unwrap()];
    // Two rooms with messages of the same moments.
    let count = MAX_FOUND as u64 + 5;
    for n in 0..count {
        for room in &rooms {
            server.post(room, ANA, &format!("status {n}"), T0 + n / 2 * MINUTE).unwrap();
        }
    }
    let mut asked = ask("status");
    let mut all: Vec<Found> = Vec::new();
    for _ in 0..5 {
        let (found, more) = server.find(ANA, &asked);
        asked.after = found.last().map(|message| message.place.clone());
        all.extend(found);
        // A new message does not move those that are read.
        server.post(&rooms[0], ANA, "status now", T0 + count * MINUTE).unwrap();
        if !more {
            break;
        }
    }
    assert_eq!(all.len() as u64, count * 2);
    assert!(all.windows(2).all(|pair| pair[0].place.order() < pair[1].place.order()));
    fs::remove_file(&path).unwrap();
}
