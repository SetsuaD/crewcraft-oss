//! T439: every message says when the server took it, whatever kind of message it is, also after a restart; a client
//! hears the time only when it agreed to message times; and a deleted message's time goes with it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_client_core::inbox::Inbox;
use crewcraft_client_core::notify::Settings;
use crewcraft_proto::current::{CurrentRecord, decode_page};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::push::{Push, decode_push};
use crewcraft_proto::request::{FEATURE_GAP_REPLAY, FEATURE_MESSAGE_TIMES, FEATURE_OLDER_MESSAGES, Request, WindowFrom, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::{DurableServer, StoredFile};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t439-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        server.add_member(&room, ANA, BO, Role::Member).unwrap();
        Self { path, server, room }
    }

    /// What `BO`'s client, which agreed to `features`, is sent after `request`, without the answer itself.
    fn ask(&mut self, features: u32, request: &Request) -> Vec<Vec<u8>> {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = Connection::with_features(BO, features).receive_durable(&mut self.server, &bytes, T0 + 900_000).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        let mut frames = Vec::new();
        while let Some(frame) = decoder.next_frame().unwrap() {
            frames.push(frame);
        }
        frames.remove(0);
        frames
    }

    fn pushes(&mut self, features: u32) -> Vec<Push> {
        let request = Request::Sync { room: self.room.clone(), cursor: 0 };
        self.ask(features, &request).iter().map(|frame| decode_push(frame).unwrap()).collect()
    }

    /// The time of each message in the room's current page and in a window of older messages, which must agree.
    fn paged(&mut self, features: u32) -> Vec<(u64, Option<u64>)> {
        let room = self.room.clone();
        let window = Request::Window { room: room.clone(), after: 0, before: 1000, from: WindowFrom::Newest };
        let [current, window] = [Request::Current { room }, window].map(|request| {
            let frames = self.ask(features | FEATURE_GAP_REPLAY | FEATURE_OLDER_MESSAGES, &request);
            let records = frames.iter().flat_map(|frame| decode_page(frame).unwrap().1.records);
            records
                .filter_map(|record| match record {
                    CurrentRecord::Message { cursor, sent_ms, .. } => Some((cursor, sent_ms)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(current, window);
        current
    }
}

#[test]
fn every_kind_of_message_keeps_its_time_over_a_restart() {
    let mut fixture = Fixture::new("kinds");
    let room = fixture.room.clone();
    let server = &mut fixture.server;
    let plain = server.post(&room, ANA, "the plan", T0).unwrap();
    let reply = server.reply(&room, ANA, plain, "a detail", T0 + 60_000).unwrap();
    let quote = server.quote(&room, ANA, plain, "about this", &[], T0 + 120_000).unwrap();
    let stored = StoredFile { room: room.clone(), uploader: ANA.into(), sha256: [1; 32], size: 3, name: "plan.txt".into(), image: None };
    server.record_file([9; 16], stored).unwrap();
    let file = server.post_files(&room, ANA, "", &[[9; 16]], T0 + 180_000).unwrap();
    // An edit does not change when the message was sent.
    server.edit(&room, ANA, plain, "the new plan", T0 + 240_000).unwrap();
    let expected = vec![(plain, Some(T0)), (reply, Some(T0 + 60_000)), (quote, Some(T0 + 120_000)), (file, Some(T0 + 180_000))];
    assert_eq!(fixture.paged(FEATURE_MESSAGE_TIMES), expected);

    fixture.server = DurableServer::open(&fixture.path).unwrap();
    assert_eq!(fixture.paged(FEATURE_MESSAGE_TIMES), expected);
}

#[test]
fn a_client_hears_times_only_when_it_agreed_to_them() {
    let mut fixture = Fixture::new("agreed");
    let room = fixture.room.clone();
    let first = fixture.server.post(&room, ANA, "first", T0).unwrap();
    let second = fixture.server.post(&room, ANA, "second", T0 + 60_000).unwrap();

    // Each time follows its own message, and the client's view keeps it.
    let pushes = fixture.pushes(FEATURE_MESSAGE_TIMES);
    for (cursor, sent_ms) in [(first, T0), (second, T0 + 60_000)] {
        let at = pushes.iter().position(|push| matches!(push, Push::Posted { cursor: at, .. } if *at == cursor)).unwrap();
        assert_eq!(pushes[at + 1], Push::Sent { room: room.clone(), cursor, sent_ms });
    }
    let mut inbox = Inbox::new(BO, Settings::new(BO));
    inbox.follow(&room, false);
    for push in pushes {
        inbox.on_push(push, T0, 0);
    }
    let times = inbox.view(&room).unwrap().sent_times();
    assert_eq!(times.iter().map(|(cursor, ms)| (*cursor, *ms)).collect::<Vec<_>>(), [(first, T0), (second, T0 + 60_000)]);

    // An older client gets the same messages without them.
    let old = fixture.pushes(0);
    assert!(old.iter().any(|push| matches!(push, Push::Posted { .. })) && !old.iter().any(|push| matches!(push, Push::Sent { .. })));
    assert_eq!(fixture.paged(0), [(first, None), (second, None)]);
}

#[test]
fn a_deleted_message_has_no_time() {
    let mut fixture = Fixture::new("deleted");
    let room = fixture.room.clone();
    let kept = fixture.server.post(&room, ANA, "kept", T0).unwrap();
    let gone = fixture.server.post(&room, ANA, "a mistake", T0 + 60_000).unwrap();
    fixture.server.delete(&room, ANA, gone).unwrap();
    assert_eq!(fixture.server.server().room(&room).unwrap().sent_ms(gone), None, "nothing of it is kept");
    let sent: Vec<u64> = fixture
        .pushes(FEATURE_MESSAGE_TIMES)
        .iter()
        .filter_map(|push| if let Push::Sent { cursor, .. } = push { Some(*cursor) } else { None })
        .collect();
    assert_eq!(sent, [kept]);
}
