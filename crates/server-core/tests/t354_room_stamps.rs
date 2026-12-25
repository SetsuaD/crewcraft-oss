//! T354: one request tells a client which of its person's rooms changed. A row changes when a Sync of that room would
//! bring something new for the asking person, and only then.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_ROOM_STAMPS, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_settings::RoomSetting;
use crewcraft_proto::room_stamps::decode_stamps;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const ANA: &str = "ana@example.org";
const BEN: &str = "ben@example.org";

struct Journal(PathBuf);

impl Drop for Journal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn server() -> (Journal, DurableServer) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!("crewcraft-t354-{}-{}.journal", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let path = std::env::temp_dir().join(name);
    let _ = std::fs::remove_file(&path);
    let server = DurableServer::open(&path).unwrap();
    (Journal(path), server)
}

/// The frames answering one `RoomStamps` request from `user`.
fn answer(server: &mut DurableServer, user: &str, features: u32) -> Vec<Vec<u8>> {
    let bytes = encode(&encode_request(9, &Request::RoomStamps).unwrap()).unwrap();
    let sent = Connection::with_features(user, features).receive_durable(server, &bytes, 0).unwrap();
    let mut decoder = Decoder::new();
    decoder.push(&sent);
    std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
}

/// Each of `user`'s rooms with its head and their stamp.
fn stamps(server: &mut DurableServer, user: &str) -> BTreeMap<String, (u64, u64)> {
    let frames = answer(server, user, FEATURE_ROOM_STAMPS | FEATURE_CALLS);
    let (id, rows) = decode_stamps(&frames[1]).unwrap();
    assert_eq!(decode_response(&frames[0]).unwrap(), (9, Response::Ok { cursor: rows.len() as u64 }), "the answer counts the rows");
    assert_eq!((id, frames.len()), (9, 2));
    rows.into_iter().map(|row| (row.room, (row.head, row.stamp))).collect()
}

#[test]
fn a_row_changes_when_a_sync_would_bring_the_person_something_new_and_only_then() {
    let (_journal, mut server) = server();
    let plans = server.create_room(ANA, "Plans").unwrap();
    let notes = server.create_room(ANA, "Notes").unwrap();
    for room in [&plans, &notes] {
        server.add_member(room, ANA, BEN, Role::Member).unwrap();
    }
    let alone = server.create_room(ANA, "Only Ana").unwrap();
    let first = server.post(&plans, ANA, "hello", 1_000).unwrap();

    let ben = stamps(&mut server, BEN);
    assert_eq!(ben.keys().collect::<Vec<_>>(), [&notes, &plans], "his rooms, and not {alone}");
    assert_eq!(stamps(&mut server, BEN), ben, "asking changes nothing");
    let ana = stamps(&mut server, ANA);
    assert_eq!(ana.len(), 3);

    // His own read position: the head stays, his row changes, nobody else's does.
    assert!(server.mark_read(&plans, BEN, first).unwrap());
    let read = stamps(&mut server, BEN);
    assert_eq!(read[&plans].0, ben[&plans].0);
    assert_ne!(read[&plans].1, ben[&plans].1, "a read position is something a sync brings");
    assert_eq!(read[&notes], ben[&notes]);
    assert_eq!(stamps(&mut server, ANA), ana, "his read position is not hers");

    // His own setting for a room.
    server.set_room_setting(&notes, BEN, RoomSetting::Muted, true).unwrap();
    let muted = stamps(&mut server, BEN);
    assert_eq!(muted[&notes].0, read[&notes].0);
    assert_ne!(muted[&notes].1, read[&notes].1, "a setting is something a sync brings");
    assert_eq!(muted[&plans], read[&plans]);
    assert_eq!(stamps(&mut server, ANA), ana);

    // A message moves the head of its room, for everyone in it.
    server.post(&notes, ANA, "a note", 2_000).unwrap();
    let posted = stamps(&mut server, BEN);
    assert!(posted[&notes].0 > muted[&notes].0);
    assert_eq!(posted[&plans], muted[&plans]);
    let ana_posted = stamps(&mut server, ANA);
    assert!(ana_posted[&notes].0 > ana[&notes].0);

    // The room's call, and who is in it.
    let call = server.call_start(&plans, ANA, false, 3_000).unwrap();
    let started = stamps(&mut server, ANA);
    assert_ne!(started[&plans], ana_posted[&plans]);
    assert_ne!(stamps(&mut server, BEN)[&plans], posted[&plans], "he is told a call started");
    server.call_join(&plans, BEN, call, 3_500).unwrap();
    let joined = stamps(&mut server, ANA);
    assert_ne!(joined[&plans], started[&plans], "she is told he joined");
    assert_eq!(joined[&alone], ana[&alone], "a room nothing happened in never changed");
}

#[test]
fn a_client_that_did_not_agree_to_it_is_refused() {
    let (_journal, mut server) = server();
    server.create_room(ANA, "Plans").unwrap();
    let frames = answer(&mut server, ANA, FEATURE_CALLS);
    assert_eq!(decode_response(&frames[0]).unwrap(), (9, Response::Error { code: E_NOT_ALLOWED, detail: String::new() }));
    assert_eq!(frames.len(), 1, "a refusal carries no rows");
}
