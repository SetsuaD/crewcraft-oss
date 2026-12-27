//! T487: a message handed in is sent once, when its time has come, as its author would send it then, with its files, quote and
//! mark; what cannot be sent stays and says why; and only its author sees and changes it. All of it is there after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::importance::Importance;
use crewcraft_proto::later::{Act, Draft, MAX_AHEAD_MS, MAX_WAITING, Stopped, Waiting, decode_waiting};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_NO_SUCH_MESSAGE, E_TOO_MANY_WAITING};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::importance::MAX_URGENT_AN_HOUR;
use crewcraft_server_core::later::LaterError;
use crewcraft_server_core::new_room::{Nobody, People};
use crewcraft_server_core::room::Role;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn open(dir: &Path) -> DurableServer {
    DurableServer::open(&dir.join("rooms.journal")).unwrap().with_files(FileStore::open(&dir.join("files")).unwrap()).unwrap()
}

/// A room of Ana and Bo.
fn start(name: &str) -> (PathBuf, DurableServer, String) {
    let dir = std::env::temp_dir().join(format!("t487-{name}-{}", std::process::id()));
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

#[test]
fn each_is_sent_once_when_its_time_comes() {
    let (dir, mut server, room) = start("once");
    let asked = server.post(&room, ANA, "Who comes?", T0).unwrap();
    let plan = upload(&mut server, &room, "plan.txt");
    let before = said(&server, &room).len();
    let whole = Draft { importance: Some(Importance::Important), quoted: Some(asked), files: vec![plan], ..draft(&room, T0 + 2 * MINUTE, "I do") };
    server.send_later(BO, &whole, T0).unwrap();
    server.send_later(BO, &draft(&room, T0 + MINUTE, "Soon"), T0).unwrap();
    assert_eq!(mine(&mut server).iter().map(|one| one.text.as_str()).collect::<Vec<_>>(), ["Soon", "I do"], "the first to be sent first");
    assert!(server.due(T0 + MINUTE - 1).is_empty());
    tick(&mut server, T0 + MINUTE - 1);
    assert_eq!(said(&server, &room).len(), before);

    drop(server);
    let mut server = open(&dir);
    assert_eq!(mine(&mut server).len(), 2);
    tick(&mut server, T0 + MINUTE);
    assert_eq!(said(&server, &room)[before..], ["Soon"]);
    tick(&mut server, T0 + 5 * MINUTE);
    let check = |server: &mut DurableServer| {
        assert!(mine(server).is_empty() && server.due(u64::MAX).is_empty());
        assert_eq!(said(server, &room)[before..], ["Soon", "I do"]);
        let cursor = server.server().room(&room).unwrap().head();
        assert_eq!(server.server().room(&room).unwrap().sent_ms(cursor), Some(T0 + 5 * MINUTE), "the time it was sent");
        assert_eq!((server.attachments(&room, cursor)[0].file, server.quote_of(&room, cursor).unwrap().of), (plan, asked));
        assert_eq!(server.importance_of(&room, cursor), Some(Importance::Important));
        assert_eq!(server.search(BO, "soon", 10).len(), 1);
    };
    check(&mut server);
    drop(server);
    let mut server = open(&dir);
    check(&mut server);
    // The number of one that was sent is not used again.
    let next = server.send_later(BO, &draft(&room, T0 + MINUTE, "Next"), T0).unwrap();
    assert_eq!(next, 3);
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn what_cannot_be_sent_stays_and_says_why() {
    let (dir, mut server, room) = start("stopped");
    let asked = server.post(&room, ANA, "Who comes?", T0).unwrap();
    let [plan, map] = ["plan.txt", "map.txt"].map(|name| upload(&mut server, &room, name));
    let with = |file, at_ms| Draft { files: vec![file], ..draft(&room, at_ms, "With a file") };
    let unquoted = server.send_later(BO, &Draft { quoted: Some(asked), ..draft(&room, T0 + 1, "I do") }, T0).unwrap();
    let files = server.send_later(BO, &with(plan, T0 + 1), T0).unwrap();
    let person = server.send_later(BO, &draft(&room, T0 + 1, "Not allowed"), T0).unwrap();
    let left = server.send_later(BO, &with(map, T0 + 2), T0).unwrap();
    assert!(server.send_later(BO, &with(map, T0 + 2), T0).is_err(), "that file waits already");
    server.delete(&room, ANA, asked).unwrap();
    server.post_files(&room, BO, "Sooner", &[plan], T0).unwrap();
    let before = said(&server, &room).len();
    for number in [unquoted, files] {
        server.send_due(number, true, T0 + 1).unwrap();
    }
    server.send_due(person, false, T0 + 1).unwrap();
    server.send_due(left, true, T0 + 1).unwrap();
    assert_eq!(said(&server, &room)[before..], ["I do"], "without the message that is gone");
    server.remove_member(&room, ANA, BO).unwrap();
    tick(&mut server, T0 + 2);

    let stopped = |server: &mut DurableServer| mine(server).iter().map(|one| (one.number, one.stopped)).collect::<Vec<_>>();
    let expected = [(files, Some(Stopped::Files)), (person, Some(Stopped::Person)), (left, Some(Stopped::Room))];
    assert_eq!(stopped(&mut server), expected);
    drop(server);
    let mut server = open(&dir);
    assert_eq!(stopped(&mut server), expected);
    assert!(server.due(u64::MAX).is_empty(), "not tried again by itself");
    // Its author can take it back, or send it once that is possible again.
    let again = Act::Change { number: person, at_ms: 0, text: "Now".into() };
    assert!(server.waiting(BO, Some(&again), T0).is_err());
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    server.waiting(BO, Some(&again), T0).unwrap();
    server.waiting(BO, Some(&Act::Remove(files)), T0).unwrap();
    tick(&mut server, T0 + 3);
    assert_eq!(said(&server, &room).last().unwrap(), "Now");
    assert_eq!(stopped(&mut server), [(left, Some(Stopped::Room))]);
    drop(server);
    assert_eq!(stopped(&mut open(&dir)), [(left, Some(Stopped::Room))]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn who_sent_too_much_waits_longer() {
    let (dir, mut server, room) = start("limits");
    let urgent = Draft { importance: Some(Importance::Urgent), ..draft(&room, T0, "Urgent") };
    let count = MAX_URGENT_AN_HOUR + 1;
    for _ in 0..count {
        server.send_later(BO, &urgent, T0).unwrap();
    }
    tick(&mut server, T0 + 10 * MINUTE);
    let left = mine(&mut server);
    assert_eq!((left.len(), left[0].stopped), (1, None), "as when they are sent by hand");
    tick(&mut server, T0 + 80 * MINUTE);
    assert!(mine(&mut server).is_empty());

    let now = T0 + 90 * MINUTE;
    server.send_later(BO, &draft(&room, now, "After the others"), now).unwrap();
    while server.post(&room, BO, "Many", now + 1).is_ok() {}
    tick(&mut server, now + 1);
    assert_eq!(mine(&mut server)[0].stopped, None);
    tick(&mut server, now + MINUTE);
    assert_eq!(said(&server, &room).last().unwrap(), "After the others");

    // As many as can wait, and as far ahead.
    let mut now = now;
    for number in 0..=MAX_WAITING {
        now += MINUTE;
        let kept = server.send_later(BO, &draft(&room, now + MAX_AHEAD_MS, "Far ahead"), now);
        assert_eq!(kept.err(), (number == MAX_WAITING).then_some(LaterError::TooMany), "{number}");
    }
    assert!(server.send_later(ANA, &draft(&room, now + MAX_AHEAD_MS + 1, "Too far"), now).is_err());
    server.send_later(ANA, &draft(&room, now + MAX_AHEAD_MS, "Another person"), now).unwrap();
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
fn only_its_author_reads_and_changes_it() {
    let (dir, mut server, room) = start("author");
    let agree = Request::MoreFeatures { features: more::LATER };
    let later = |room: &str, text: &str| Request::Later { draft: draft(room, T0 + MINUTE, text) };
    let act = |act| Request::Waiting { act };
    let [mut ana, mut bo, mut old] = [ANA, BO, BO].map(|user| Connection::with_features(user, FEATURE_MORE));
    let answered = |answer: &[u8]| match decode_response(answer).unwrap() {
        (9, Response::Ok { cursor }) => Ok(cursor),
        (_, Response::Error { code, .. }) => Err(code),
        other => Ok(other.0.into()),
    };
    let told = answers(&Nobody, &mut old, &mut server, &[later(&room, "Old"), act(None)]);
    assert!(told.len() == 2 && told.iter().all(|answer| answered(answer).is_err()), "it did not agree to these requests");
    let told = answers(&Nobody, &mut bo, &mut server, &[agree.clone(), later(&room, "Mine"), later(&room, " "), later("nowhere", "Mine"), act(None)]);
    assert!(answered(&told[1]) == Ok(1) && answered(&told[2]).is_err() && answered(&told[3]).is_err());
    assert_eq!(decode_waiting(&told[5]).unwrap().1[0].text, "Mine");

    let change = Act::Change { number: 1, at_ms: T0, text: "Hers".into() };
    let told = answers(&Nobody, &mut ana, &mut server, &[agree, act(None), act(Some(change)), act(Some(Act::Remove(1)))]);
    assert!(decode_waiting(&told[2]).unwrap().1.is_empty());
    assert_eq!([answered(&told[3]), answered(&told[4])], [Err(E_NO_SUCH_MESSAGE); 2]);
    assert_eq!(mine(&mut server)[0].text, "Mine");

    let mut now = T0;
    for _ in 1..MAX_WAITING {
        now += MINUTE;
        server.send_later(BO, &draft(&room, T0, "More"), now).unwrap();
    }
    assert_eq!(answered(&answers(&Nobody, &mut bo, &mut server, &[later(&room, "Too many")])[0]), Err(E_TOO_MANY_WAITING));
    drop(server);
    fs::remove_dir_all(dir).unwrap();
}
