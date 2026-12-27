//! T495: a moderator lists the server's rooms and reads one they are not in, page after page; every page is told for the audit
//! log; nobody's own notes are there; and nobody else gets anything.
#![allow(clippy::unwrap_used)]

use std::fs;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::look_into::{Ask, MAX_LOOK, MAX_LOOK_TEXT, Page, SomeMessage, SomeRoom, decode_page};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::look_into::Looked;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// Everybody is known, and Cy moderates.
struct Everybody;

impl People for Everybody {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn moderates(&self, person: &str) -> bool {
        person == CY
    }

    fn anyone_moderates(&self) -> bool {
        true
    }
}

/// A room "Plans" of Ana and Bo.
fn start(name: &str) -> (std::path::PathBuf, DurableServer, String) {
    let path = std::env::temp_dir().join(format!("t495-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let plans = server.create_room(ANA, "Plans").unwrap();
    server.add_member(&plans, ANA, BO, Role::Member).unwrap();
    (path, server, plans)
}

fn rooms(server: &mut DurableServer, words: &str) -> Vec<SomeRoom> {
    let (page, more) = server.look_into(&Ask::Rooms { words: words.into(), after: None }).unwrap();
    assert!(!more);
    let Page::Rooms(rooms) = page else { return Vec::new() };
    rooms
}

fn read(server: &mut DurableServer, room: &str, before: u64) -> (Vec<SomeMessage>, bool) {
    match server.look_into(&Ask::Messages { room: room.into(), before }).unwrap() {
        (Page::Messages(messages), more) => (messages, more),
        (Page::Rooms(_), _) => (Vec::new(), false),
    }
}

#[test]
fn every_room_but_somebodys_notes_is_listed() {
    let (path, mut server, plans) = start("rooms");
    let quiet = server.create_room(BO, "Quiet").unwrap();
    let notes = server.open_direct(ANA, ANA, &Everybody, T0).unwrap();
    server.post(&notes, ANA, "For me only", T0 + 9).unwrap();
    let direct = server.open_direct(ANA, BO, &Everybody, T0).unwrap();
    server.post(&plans, ANA, "First", T0 + 1).unwrap();
    server.post(&direct, BO, "Between us", T0 + 2).unwrap();

    let listed = rooms(&mut server, "");
    let slugs: Vec<&str> = listed.iter().map(|room| room.place.room.as_str()).collect();
    assert_eq!(slugs, [&direct, &plans, &quiet], "the newest message first");
    assert_eq!((listed[0].name.as_str(), &listed[0].people, listed[0].place.last_ms), ("", &vec![ANA.to_owned(), BO.to_owned()], T0 + 2));
    assert_eq!((listed[1].name.as_str(), listed[1].people.len(), listed[1].members, listed[1].archive), ("Plans", 0, 2, false));
    assert_eq!(listed[2].place.last_ms, 0);
    let named = |server: &mut DurableServer, words: &str| rooms(server, words).into_iter().map(|room| room.place.room).collect::<Vec<_>>();
    assert_eq!(named(&mut server, " pLAN "), std::slice::from_ref(&plans));
    assert_eq!(named(&mut server, "ana@"), [direct, plans], "by the people in it");
    server.take_looked();

    // Asked for by its name it is as a room there is not, and nothing was read.
    for room in [notes.as_str(), "no-such-room"] {
        assert!(server.look_into(&Ask::Messages { room: room.into(), before: 0 }).is_err());
    }
    assert!(server.take_looked().is_empty());
    fs::remove_file(path).unwrap();
}

#[test]
fn the_list_goes_on_where_it_ended() {
    let (path, mut server, _) = start("more");
    for n in 0..MAX_LOOK {
        server.create_room(ANA, &format!("Room {n}")).unwrap();
    }
    let ask = |server: &mut DurableServer, after| match server.look_into(&Ask::Rooms { words: String::new(), after }).unwrap() {
        (Page::Rooms(rooms), more) => (rooms, more),
        (Page::Messages(_), _) => (Vec::new(), false),
    };
    let (first, more) = ask(&mut server, None);
    assert_eq!((first.len(), more), (MAX_LOOK, true));
    let (rest, more) = ask(&mut server, first.last().map(|room| room.place.clone()));
    assert_eq!((rest.len(), more), (1, false));
    assert!(!first.contains(&rest[0]));
    fs::remove_file(path).unwrap();
}

#[test]
fn a_room_is_read_back_to_its_first_message() {
    let (path, mut server, plans) = start("read");
    assert_eq!(read(&mut server, &plans, 0), (Vec::new(), false));
    let first = server.post(&plans, ANA, "**One** <b>", T0).unwrap();
    let gone = server.post(&plans, BO, "Gone", T0).unwrap();
    server.delete(&plans, BO, gone).unwrap();
    let mut last = first;
    for n in 0..MAX_LOOK as u64 {
        last = server.post(&plans, ANA, &format!("Message {n}"), T0 + n * 60_000).unwrap();
    }
    server.edit(&plans, ANA, last, "Changed", T0 + 9_000_000).unwrap();
    server.take_looked();

    let (newest, more) = read(&mut server, &plans, 0);
    assert_eq!((newest.len(), more), (MAX_LOOK, true));
    assert_eq!((newest[0].cursor, newest[0].author.as_str(), newest[0].text.as_str()), (last, ANA, "Changed"));
    let oldest = newest.last().unwrap().cursor;
    let (rest, more) = read(&mut server, &plans, oldest);
    assert_eq!(rest, [SomeMessage { cursor: first, sent_ms: T0, author: ANA.into(), text: "One <b>".into() }], "and not the deleted one");
    assert!(!more);
    let told = |cursors| Looked::Into { room: plans.clone(), called: "Plans".into(), cursors: Some(cursors) };
    assert_eq!(server.take_looked(), [told((oldest, last)), told((first, first))]);
    fs::remove_file(path).unwrap();
}

#[test]
fn long_messages_make_a_shorter_page() {
    let (path, mut server, plans) = start("long");
    let long = "x".repeat(4_000);
    for n in 0..MAX_LOOK as u64 {
        server.post(&plans, ANA, &long, T0 + n * 60_000).unwrap();
    }
    assert!(read(&mut server, &plans, 0).1, "they are too long for one page");
    let (mut read_all, mut before) = (0, 0);
    loop {
        let (page, more) = read(&mut server, &plans, before);
        assert!(!page.is_empty() && page.iter().map(|message| message.text.len()).sum::<usize>() <= MAX_LOOK_TEXT);
        (read_all, before) = (read_all + page.len(), page.last().unwrap().cursor);
        if !more {
            break;
        }
    }
    assert_eq!(read_all, MAX_LOOK);
    fs::remove_file(path).unwrap();
}

/// What the server answers `request` of `user`, over the wire.
fn asked(server: &mut DurableServer, user: &str, on: u64, request: &Request) -> (Response, Option<Page>) {
    let mut connection = Connection::with_features(user, FEATURE_MORE);
    let mut decoder = Decoder::new();
    for (id, request) in [(1, &Request::MoreFeatures { features: on }), (2, request)] {
        let bytes = encode(&encode_request(id, request).unwrap()).unwrap();
        decoder.push(&connection.receive_durable_with(server, &Everybody, &bytes, T0).unwrap());
    }
    decoder.next_frame().unwrap().unwrap();
    let (_, response) = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap();
    (response, decoder.next_frame().unwrap().map(|frame| decode_page(&frame).unwrap().2))
}

#[test]
fn only_a_moderator_is_answered() {
    let (path, mut server, plans) = start("who");
    server.post(&plans, ANA, "Hello", T0).unwrap();
    let asks = [Ask::Rooms { words: "a\tb".into(), after: None }, Ask::Messages { room: plans, before: 0 }].map(Request::LookInto);
    for ask in &asks {
        // Not a person of the room, and not a moderator who did not turn it on.
        for (user, on) in [(ANA, more::LOOK_INTO), (CY, 0)] {
            let (response, page) = asked(&mut server, user, on, ask);
            assert!(matches!(response, Response::Error { code: 3, .. }) && page.is_none(), "{response:?}");
        }
    }
    assert!(server.take_looked().is_empty());
    let (response, page) = asked(&mut server, CY, more::LOOK_INTO, &asks[1]);
    assert_eq!((response, page.unwrap().len()), (Response::Ok { cursor: 1 }, 1));
    asked(&mut server, CY, more::LOOK_INTO, &asks[0]);
    let told = server.take_looked();
    assert_eq!(told[1], Looked::AtRooms { words: "a b".into() }, "what the audit log can take");
    fs::remove_file(path).unwrap();
}
