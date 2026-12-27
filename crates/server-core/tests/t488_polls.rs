//! T488: who may ask, choose in, read and close a poll; that each person counts once per choice, as they last chose; that who
//! chose what is told only where the poll says so; and that all of it is there after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::polls::{MAX_POLLS, NewPoll, Poll, Polls, decode_polls};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_POLL_CLOSED, E_TOO_MANY_POLLS};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::{Nobody, People};
use crewcraft_server_core::polls::{MAX_OPEN_POLLS, PollError};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DI: &str = "di@example.org";
const EVE: &str = "eve@example.org";

fn open(dir: &Path) -> DurableServer {
    DurableServer::open(&dir.join("rooms.journal")).unwrap()
}

/// A room of Ana, who owns it, Bo and Cy. Di is in none.
fn start(name: &str) -> (PathBuf, DurableServer, String) {
    let dir = std::env::temp_dir().join(format!("t488-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut server = open(&dir);
    let room = server.create_room(ANA, "Plans").unwrap();
    for person in [BO, CY] {
        server.add_member(&room, ANA, person, Role::Member).unwrap();
    }
    (dir, server, room)
}

fn poll(question: &str, several: bool, named: bool) -> NewPoll {
    NewPoll { question: question.into(), choices: ["Monday", "Tuesday", "Friday"].map(String::from).into(), several, named }
}

fn read(server: &DurableServer, room: &str, user: &str, names: u64) -> Polls {
    server.polls(room, user, 0, names).unwrap().polls.unwrap()
}

fn one(server: &DurableServer, room: &str, user: &str, cursor: u64) -> Poll {
    read(server, room, user, 0).polls.into_iter().find(|poll| poll.cursor == cursor).unwrap()
}

fn votes(poll: &Poll) -> Vec<u32> {
    poll.choices.iter().map(|(_, votes)| *votes).collect()
}

#[test]
fn each_person_counts_as_they_last_chose() {
    let (dir, mut server, room) = start("count");
    let day = server.post_poll(&room, BO, &poll("Which day?", false, true), T0).unwrap();
    let days = server.post_poll(&room, ANA, &poll("Which days?", true, false), T0).unwrap();
    let Since::Events(events) = server.server().room(&room).unwrap().sync(CY, day - 1).unwrap() else { panic!("the room has it") };
    let html = &events[0].1.html;
    assert!(html.contains("Which day?") && html.contains("Friday"), "an app from before polls shows the question: {html}");

    for (person, cursor, choices) in
        [(ANA, day, 0b001), (BO, day, 0b100), (ANA, day, 0b100), (CY, day, 0b010), (CY, day, 0), (CY, days, 0b111), (BO, days, 0b101)]
    {
        server.vote(&room, person, cursor, choices, T0).unwrap();
    }
    // A guest reads it, as they read the room.
    server.add_member(&room, ANA, EVE, Role::Guest).unwrap();
    assert_eq!(one(&server, &room, EVE, day).people, 2);
    for refused in [
        server.vote(&room, EVE, day, 1, T0),
        server.vote(&room, CY, day, 0b011, T0),
        server.vote(&room, CY, days, 0b1000, T0),
        server.vote(&room, DI, day, 1, T0),
    ] {
        assert!(refused.is_err());
    }
    assert_eq!(server.vote(&room, CY, day + 100, 1, T0), Err(PollError::NoSuchPoll));

    let check = |server: &DurableServer| {
        let (first, second) = (one(server, &room, ANA, day), one(server, &room, ANA, days));
        assert_eq!((votes(&first), first.people, first.mine), (vec![0, 0, 2], 2, 0b100));
        assert_eq!((votes(&second), second.people, second.mine), (vec![2, 1, 2], 2, 0));
        assert_eq!(one(server, &room, CY, days).mine, 0b111);
        assert_eq!(read(server, &room, CY, day).names, [(2, ANA.to_owned()), (2, BO.to_owned())]);
        assert!(read(server, &room, ANA, days).names.is_empty(), "the poll says that nobody sees it");
        assert!(server.polls(&room, DI, 0, 0).is_err());
    };
    check(&server);
    drop(server);
    check(&open(&dir));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn it_ends_when_its_author_or_an_admin_says_so() {
    let (dir, mut server, room) = start("close");
    let [bos, anas] = [BO, ANA].map(|author| server.post_poll(&room, author, &poll("Which day?", false, false), T0).unwrap());
    let may = |server: &DurableServer, user| read(server, &room, user, 0).polls.iter().map(|poll| poll.may_close).collect::<Vec<_>>();
    assert_eq!([ANA, BO, CY].map(|user| may(&server, user)), [vec![true, true], vec![true, false], vec![false, false]]);
    assert!(server.close_poll(&room, CY, bos).is_err() && server.close_poll(&room, BO, anas).is_err());
    server.vote(&room, CY, bos, 1, T0).unwrap();
    server.close_poll(&room, BO, bos).unwrap();
    server.close_poll(&room, ANA, anas).unwrap();
    let check = |server: &mut DurableServer| {
        let closed = one(server, &room, CY, bos);
        assert_eq!((closed.closed, closed.may_close, closed.mine, votes(&closed)), (true, false, 1, vec![1, 0, 0]));
        assert_eq!(server.vote(&room, CY, bos, 0, T0), Err(PollError::Closed));
        assert_eq!(server.close_poll(&room, BO, bos), Err(PollError::Closed));
    };
    check(&mut server);
    drop(server);
    let mut server = open(&dir);
    check(&mut server);

    // Nobody can make it ask something else, and a deleted one is gone.
    assert!(server.edit(&room, BO, bos, "Something else", T0).is_err());
    let version = server.polls(&room, CY, 0, 0).unwrap().version;
    server.delete(&room, BO, bos).unwrap();
    let told = server.polls(&room, CY, version, bos).unwrap().polls.unwrap();
    assert!(told.names.is_empty() && told.polls.iter().map(|poll| poll.cursor).eq([anas]));
    assert_eq!(server.vote(&room, CY, bos, 1, T0), Err(PollError::NoSuchPoll));
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn as_many_as_can_be_open_and_told() {
    let (dir, mut server, room) = start("many");
    let mut now = T0;
    let mut ask = |server: &mut DurableServer| {
        now += 60_000;
        server.post_poll(&room, BO, &poll("Which day?", false, false), now)
    };
    let open: Vec<u64> = (0..MAX_OPEN_POLLS).map(|_| ask(&mut server).unwrap()).collect();
    let head = server.server().room(&room).unwrap().head();
    assert_eq!(ask(&mut server), Err(PollError::TooMany));
    assert_eq!(server.server().room(&room).unwrap().head(), head, "and says nothing");
    server.delete(&room, BO, open[1]).unwrap();
    let mut last = ask(&mut server).unwrap();
    // The closed ones make room; the open ones stay in sight, however old.
    for _ in 0..MAX_POLLS {
        server.close_poll(&room, BO, last).unwrap();
        last = ask(&mut server).unwrap();
    }
    let told: Vec<u64> = read(&server, &room, CY, 0).polls.iter().map(|poll| poll.cursor).collect();
    assert!(told.len() == MAX_POLLS && told.contains(&open[0]) && told.contains(&last) && told.is_sorted(), "{told:?}");
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}

/// A post that is refused leaves no poll behind for the next post.
#[test]
fn a_refused_poll_is_none() {
    let (dir, mut server, room) = start("refused");
    while server.post(&room, BO, "Many", T0).is_ok() {}
    assert!(server.post_poll(&room, BO, &poll("Which day?", false, false), T0).is_err());
    assert!(server.post_poll(&room, BO, &poll(" ", false, false), T0 + 60_000).is_err());
    assert!(server.post_poll(&room, DI, &poll("Which day?", false, false), T0).is_err());
    server.post(&room, CY, "Just a message", T0).unwrap();
    assert!(read(&server, &room, BO, 0).polls.is_empty());
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}

/// The answers to `requests` on this connection.
fn answers(people: &dyn People, connection: &mut Connection, server: &mut DurableServer, requests: &[Request]) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = requests.iter().flat_map(|request| encode(&encode_request(9, request).unwrap()).unwrap()).collect();
    let mut decoder = Decoder::new();
    decoder.push(&connection.receive_durable_with(server, people, &bytes, T0).unwrap());
    std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
}

#[test]
fn a_connection_that_agreed_is_told_what_changed() {
    let (dir, mut server, room) = start("wire");
    let agree = Request::MoreFeatures { features: more::POLLS };
    let ask = || Request::PostPoll { room: room.clone(), poll: poll("Which day?", false, true) };
    let look = |version, names| Request::Polls { room: room.clone(), version, names };
    let [mut bo, mut old] = [BO, BO].map(|user| Connection::with_features(user, FEATURE_MORE));
    let answered = |answer: &[u8]| match decode_response(answer).unwrap() {
        (_, Response::Ok { cursor }) => Ok(cursor),
        (_, Response::Error { code, .. }) => Err(code),
    };
    let vote = |cursor| Request::Vote { room: room.clone(), cursor, choices: 0b10 };
    let close = |cursor| Request::ClosePoll { room: room.clone(), cursor };
    let told = answers(&Nobody, &mut old, &mut server, &[ask(), look(0, 0), vote(1), close(1)]);
    assert!(told.len() == 4 && told.iter().all(|answer| answered(answer).is_err()), "it did not agree to these requests");
    let none = answers(&Nobody, &mut bo, &mut server, &[agree, look(0, 0)]);
    let none = decode_polls(&none[2]).unwrap().1;
    assert!(none.polls.is_some_and(|told| told.polls.is_empty()));

    let cursor = answered(&answers(&Nobody, &mut bo, &mut server, &[ask()])[0]).unwrap();
    let told = answers(&Nobody, &mut bo, &mut server, &[vote(cursor), look(none.version, cursor)]);
    let first = decode_polls(&told[2]).unwrap().1;
    let polls = first.polls.unwrap();
    assert_eq!((polls.polls[0].mine, polls.names), (0b10, vec![(1, BO.to_owned())]));
    let told = answers(&Nobody, &mut bo, &mut server, &[look(first.version, 0), close(cursor), look(first.version, 0), vote(cursor)]);
    assert_eq!(decode_polls(&told[1]).unwrap().1.polls, None, "nothing changed");
    assert!(decode_polls(&told[4]).unwrap().1.polls.unwrap().polls[0].closed);
    assert_eq!(answered(&told[5]), Err(E_POLL_CLOSED));

    let mut now = T0;
    for _ in 0..MAX_OPEN_POLLS {
        now += 60_000;
        server.post_poll(&room, CY, &poll("Which day?", false, false), now).unwrap();
    }
    assert_eq!(answered(&answers(&Nobody, &mut bo, &mut server, &[ask()])[0]), Err(E_TOO_MANY_POLLS));
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}
