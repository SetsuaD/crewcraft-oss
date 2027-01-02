//! T563: a message is sent at each of its times by the server alone, also after a restart; one time that was missed is made up
//! for once; and its author changes, hurries or ends it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::later::{Act, Again, Draft, Every, MAX_AHEAD_MS, MIN_APART_MS, Repeat, Stopped, Waiting, decode_waiting};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::new_room::{Nobody, People};
use crewcraft_server_core::room::Role;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const DAY: u64 = 24 * 3_600_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn open(dir: &Path) -> DurableServer {
    DurableServer::open(&dir.join("rooms.journal")).unwrap().with_files(FileStore::open(&dir.join("files")).unwrap()).unwrap()
}

/// A room of Ana and Bo.
fn start(name: &str) -> (PathBuf, DurableServer, String) {
    let dir = std::env::temp_dir().join(format!("t563-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut server = open(&dir);
    let room = server.create_room(ANA, "Plans").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    (dir, server, room)
}

fn upload(server: &mut DurableServer, room: &str, name: &str) -> [u8; 16] {
    let sha: [u8; 32] = Sha256::digest(name.as_bytes()).into();
    let upload = server.begin_upload(BO, room, name, name.len() as u64, sha, T0).unwrap();
    server.upload_chunk(BO, &upload, 0, name.as_bytes(), T0).unwrap();
    server.finish_upload(BO, &upload, T0).unwrap()
}

fn draft(room: &str, at_ms: u64, text: &str) -> Draft {
    Draft { room: room.into(), at_ms, importance: None, quoted: None, text: text.into(), files: Vec::new() }
}

/// What the server program does again and again, with everybody allowed to use the server.
fn tick(server: &mut DurableServer, now_ms: u64) {
    for (number, _) in server.due(now_ms) {
        server.send_due(number, true, now_ms).unwrap();
    }
}

fn mine(server: &mut DurableServer) -> Vec<Waiting> {
    server.waiting(BO, None, T0).unwrap()
}

/// What the room says, oldest first.
fn said(server: &DurableServer, room: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("too much was said") };
    events.into_iter().map(|(_, event)| event.html).filter(|html| !html.is_empty()).collect()
}

/// Every day, `times` times after the first, which is a day after `T0`.
fn daily(times: u64) -> Repeat {
    Repeat { every: Every::Day, times: (2..2 + times).map(|day| T0 + day * DAY).collect() }
}

fn again(times: u16, last_day: u64) -> Option<Again> {
    Some(Again { every: Every::Day, times, last_ms: T0 + last_day * DAY })
}

fn waits(server: &mut DurableServer) -> Vec<(u64, Option<Again>)> {
    mine(server).into_iter().map(|one| (one.at_ms, one.again)).collect()
}

#[test]
fn it_is_sent_at_each_of_its_times_and_then_no_more() {
    let (dir, mut server, room) = start("each");
    let before = said(&server, &room).len();
    let number = server.send_repeatedly(BO, &draft(&room, T0 + DAY, "Stand-up"), &daily(3), T0).unwrap();
    assert_eq!(waits(&mut server), [(T0 + DAY, again(3, 4))]);
    let sent = |server: &DurableServer| said(server, &room).len() - before;
    tick(&mut server, T0 + DAY - 1);
    assert_eq!(sent(&server), 0);
    tick(&mut server, T0 + DAY);
    tick(&mut server, T0 + DAY + 1);
    assert_eq!((sent(&server), waits(&mut server)), (1, vec![(T0 + 2 * DAY, again(2, 4))]));

    // A restart changes nothing: not what was sent, nor when it is sent next.
    drop(server);
    let mut server = open(&dir);
    assert_eq!((sent(&server), waits(&mut server)), (1, vec![(T0 + 2 * DAY, again(2, 4))]));
    assert_eq!(mine(&mut server)[0].number, number);

    // The server did not run at two of the times: the room gets the message once.
    tick(&mut server, T0 + 3 * DAY + 5);
    assert_eq!((sent(&server), waits(&mut server)), (2, vec![(T0 + 4 * DAY, None)]));
    drop(server);
    let mut server = open(&dir);
    assert_eq!((sent(&server), waits(&mut server)), (2, vec![(T0 + 4 * DAY, None)]));
    tick(&mut server, T0 + 4 * DAY);
    assert!(mine(&mut server).is_empty() && server.due(u64::MAX).is_empty());
    assert_eq!(said(&server, &room)[before..], ["Stand-up"; 3]);
    drop(server);
    assert!(mine(&mut open(&dir)).is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn its_author_changes_hurries_and_ends_it() {
    let (dir, mut server, room) = start("author");
    let before = said(&server, &room).len();
    let number = server.send_repeatedly(BO, &draft(&room, T0 + DAY, "Old"), &daily(5), T0).unwrap();
    // The new words are for every time to come; the new time is for the next one only.
    let change = |at_ms, text: &str| Act::Change { number, at_ms, text: text.into() };
    server.waiting(BO, Some(&change(T0 + DAY + 9, "New")), T0).unwrap();
    assert_eq!(waits(&mut server), [(T0 + DAY + 9, again(5, 6))]);
    tick(&mut server, T0 + DAY + 9);
    assert_eq!(waits(&mut server), [(T0 + 2 * DAY, again(4, 6))]);
    // Put off past two of its times, it takes their place.
    server.waiting(BO, Some(&change(T0 + 3 * DAY + 9, "New")), T0 + 2 * DAY - 1).unwrap();
    assert_eq!(waits(&mut server), [(T0 + 3 * DAY + 9, again(3, 6))]);
    // Sent now instead of then.
    server.waiting(BO, Some(&change(0, "New")), T0 + 2 * DAY).unwrap();
    tick(&mut server, T0 + 2 * DAY);
    assert_eq!(waits(&mut server), [(T0 + 4 * DAY, again(2, 6))]);
    assert_eq!(said(&server, &room)[before..], ["New", "New"]);

    // One that could not be sent stops, says why, and goes on once its author says so.
    server.remove_member(&room, ANA, BO).unwrap();
    tick(&mut server, T0 + 4 * DAY);
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    tick(&mut server, T0 + 5 * DAY);
    let stopped = &mine(&mut server)[0];
    assert_eq!((stopped.stopped, stopped.again), (Some(Stopped::Room), again(2, 6)));
    server.waiting(BO, Some(&change(T0 + 5 * DAY + 1, "New")), T0 + 5 * DAY).unwrap();
    tick(&mut server, T0 + 5 * DAY + 1);
    assert_eq!(waits(&mut server), [(T0 + 6 * DAY, None)]);
    server.waiting(BO, Some(&Act::Remove(number)), T0 + 5 * DAY + 2).unwrap();
    drop(server);
    assert!(mine(&mut open(&dir)).is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn what_cannot_repeat_is_refused() {
    let (dir, mut server, room) = start("refused");
    let asked = server.post(&room, ANA, "Who comes?", T0).unwrap();
    let plan = upload(&mut server, &room, "plan.txt");
    let plain = draft(&room, T0 + DAY, "Again");
    let times = |times: &[u64]| Repeat { every: Every::Day, times: times.to_vec() };
    let after = |ms: u64| T0 + DAY + ms;
    for (what, draft, repeat) in [
        ("a quote", Draft { quoted: Some(asked), ..plain.clone() }, daily(1)),
        ("a file", Draft { files: vec![plan], ..plain.clone() }, daily(1)),
        ("before the first", plain.clone(), times(&[T0 + 1])),
        ("too soon after the first", plain.clone(), times(&[after(MIN_APART_MS - 1)])),
        ("too soon after another", plain.clone(), times(&[after(DAY), after(DAY)])),
        ("more than a year ahead", plain.clone(), times(&[after(DAY), T0 + MAX_AHEAD_MS + 1])),
        ("no times", plain.clone(), times(&[])),
    ] {
        assert!(server.send_repeatedly(BO, &draft, &repeat, T0).is_err(), "{what}");
    }
    server.send_repeatedly(BO, &plain, &times(&[after(MIN_APART_MS), T0 + MAX_AHEAD_MS]), T0).unwrap();
    assert_eq!(mine(&mut server).len(), 1);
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
fn an_older_app_reads_it_as_a_message_that_waits() {
    let (dir, mut server, room) = start("older");
    let ask = Request::Repeat { draft: draft(&room, T0 + DAY, "Again"), repeat: daily(2) };
    let list = Request::Waiting { act: None };
    let told = |server: &mut DurableServer, features: u64| {
        let mut connection = Connection::with_features(BO, FEATURE_MORE);
        let told = answers(&Nobody, &mut connection, server, &[Request::MoreFeatures { features }, ask.clone(), list.clone()]);
        let kept = matches!(decode_response(&told[1]).unwrap().1, Response::Ok { .. });
        (kept, told.last().and_then(|last| decode_waiting(last).ok()).map(|(_, waiting)| waiting))
    };
    assert!(!told(&mut server, more::REPEATS).0, "it cannot list what waits");
    let (kept, waiting) = told(&mut server, more::LATER | more::REPEATS);
    assert_eq!((kept, waiting.unwrap()[0].again), (true, again(2, 3)));
    let (kept, waiting) = told(&mut server, more::LATER);
    let waiting = waiting.unwrap();
    assert_eq!((kept, waiting.len(), waiting[0].again), (false, 1, None));
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}
