//! T493: the files of a person's rooms come page after page, those of the newest message first whatever room it is in: all
//! of them, of one kind, of one room, or those whose name, room or sender has the words.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::file_pages::{Ask, Kind, MAX_PAGE, PagedFile};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_FILES, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::import::{Bundle, BundleFile, BundleMessage, BundleRoom, RoomKind};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("t493-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn open(&self) -> DurableServer {
        DurableServer::open(&self.0.join("journal")).unwrap().with_files(FileStore::open(&self.0.join("files")).unwrap()).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Everyone;

impl People for Everyone {
    fn includes(&self, email: &str) -> bool {
        email.ends_with("@example.org")
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

fn upload(server: &mut DurableServer, user: &str, room: &str, name: &str) -> [u8; 16] {
    let bytes = format!("{name} in {room}").into_bytes();
    let sha256: [u8; 32] = Sha256::digest(&bytes).into();
    let id = server.begin_upload(user, room, name, bytes.len() as u64, sha256, T0).unwrap();
    server.upload_chunk(user, &id, 0, &bytes, T0).unwrap();
    server.finish_upload(user, &id, T0).unwrap()
}

fn names(server: &DurableServer, user: &str, ask: &Ask) -> Vec<String> {
    server.find_files(user, ask).0.into_iter().map(|file| file.name).collect()
}

fn text(text: &str) -> Ask {
    Ask { text: text.into(), ..Ask::default() }
}

#[test]
fn the_newest_come_first_and_can_be_told_apart() {
    let scratch = Scratch::new("which");
    let mut server = scratch.open();
    let busy = server.create_room(ANA, "Busy").unwrap();
    let quiet = server.create_room(ANA, "North gate").unwrap();
    server.add_member(&busy, ANA, BO, Role::Member).unwrap();
    for n in 0..4 {
        server.post(&busy, BO, "nothing", T0 + n).unwrap();
    }
    let two = [upload(&mut server, BO, &busy, "Plan.PDF"), upload(&mut server, BO, &busy, "photo.heic")];
    server.post_files(&busy, BO, "both", &two, T0 + MINUTE).unwrap();
    // A low number in its room, but the newest message.
    let one = upload(&mut server, ANA, &quiet, "list.txt");
    let newest = server.post_files(&quiet, ANA, "", &[one], T0 + 2 * MINUTE).unwrap();
    let gone = upload(&mut server, ANA, &quiet, "gone.txt");
    let deleted = server.post_files(&quiet, ANA, "", &[gone], T0 + 3 * MINUTE).unwrap();
    server.delete(&quiet, ANA, deleted).unwrap();
    upload(&mut server, ANA, &quiet, "never sent.txt");
    let captured = scratch.0.join("export.png");
    fs::write(&captured, b"not really a picture").unwrap();
    let file = |name: &str, source: Option<PathBuf>| BundleFile { name: name.into(), size: 20, captured: source.is_some(), source, sha256: None };
    let old = BundleMessage {
        room: "old".into(),
        key: "m".into(),
        author: CY.into(),
        sent_ms: T0 - MINUTE,
        text: "files".into(),
        files: vec![file("lost.txt", None), file("old.png", Some(captured))],
        ..BundleMessage::default()
    };
    let rooms = vec![BundleRoom { key: "old".into(), kind: RoomKind::Group, name: "Old talk".into(), members: vec![ANA.into()] }];
    assert!(server.import(&Bundle { source: "test".into(), rooms, messages: vec![old] }, &|_| true, false).unwrap().ok());

    for _ in 0..2 {
        assert_eq!(names(&server, ANA, &Ask::default()), ["list.txt", "Plan.PDF", "photo.heic", "old.png"]);
        assert_eq!(names(&server, BO, &Ask::default()), ["Plan.PDF", "photo.heic"]);
        assert_eq!(names(&server, CY, &Ask::default()), [""; 0]);
        assert_eq!(names(&server, ANA, &Ask { kind: Kind::Images, ..Ask::default() }), ["photo.heic", "old.png"]);
        assert_eq!(names(&server, ANA, &Ask { kind: Kind::Documents, ..Ask::default() }), ["list.txt", "Plan.PDF"]);
        assert_eq!(names(&server, ANA, &Ask { room: Some(busy.clone()), ..Ask::default() }), ["Plan.PDF", "photo.heic"]);
        assert_eq!(server.find_files(BO, &Ask { room: Some(quiet.clone()), ..Ask::default() }), (vec![], false), "a room he is not in");
        // The words may be the file's, the room's or the sender's.
        assert_eq!(names(&server, ANA, &text(" plan.p ")), ["Plan.PDF"]);
        assert_eq!(names(&server, ANA, &text("NORTH")), ["list.txt"]);
        assert_eq!(names(&server, ANA, &text("cy@")), ["old.png"]);
        assert_eq!(names(&server, ANA, &text("nowhere")), [""; 0]);
        let (files, _) = server.find_files(ANA, &text("list"));
        let message = &files[0].place.message;
        assert_eq!((message.sent_ms, message.cursor, files[0].sender.as_str(), files[0].file), (T0 + 2 * MINUTE, newest, ANA, one));
        drop(server);
        server = scratch.open();
    }

    // Only a client that agreed to the feature may ask.
    let mut answer = |connection: &mut Connection, request: &Request| {
        let out = connection.receive_durable(&mut server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0 + 9 * MINUTE).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1
    };
    let find = Request::FindFiles(Ask::default());
    let mut ana = Connection::with_features(ANA, FEATURE_FILES | FEATURE_MORE);
    assert!(matches!(answer(&mut ana, &find), Response::Error { .. }));
    answer(&mut ana, &Request::MoreFeatures { features: more::ALL });
    assert_eq!(answer(&mut ana, &find), Response::Ok { cursor: 4 });
}

#[test]
fn a_direct_message_is_found_by_the_other_person() {
    let scratch = Scratch::new("direct");
    let mut server = scratch.open();
    let room = server.open_direct(ANA, BO, &Everyone, T0).unwrap();
    let file = upload(&mut server, ANA, &room, "list.txt");
    server.post_files(&room, ANA, "", &[file], T0).unwrap();
    assert_eq!(names(&server, ANA, &text(BO)), ["list.txt"]);
    assert_eq!(names(&server, BO, &text(BO)), [""; 0], "for him it is Ana's");
}

#[test]
fn pages_follow_one_another_without_a_gap_or_a_file_twice() {
    let scratch = Scratch::new("pages");
    let mut server = scratch.open();
    let room = server.create_room(ANA, "One").unwrap();
    // Messages of three files each, so that a page ends inside a message.
    let count = MAX_PAGE as u64 * 2 / 3 + 3;
    for n in 0..count {
        let files: Vec<[u8; 16]> = (0..3).map(|nth| upload(&mut server, ANA, &room, &format!("{n}-{nth}.txt"))).collect();
        server.post_files(&room, ANA, "", &files, T0 + n * MINUTE).unwrap();
    }
    let mut asked = Ask::default();
    let mut all: Vec<PagedFile> = Vec::new();
    for page in 0..5 {
        let (files, more) = server.find_files(ANA, &asked);
        asked.after = files.last().map(|file| file.place.clone());
        all.extend(files);
        // A new file does not move those that are read.
        let new = upload(&mut server, ANA, &room, &format!("new-{page}.txt"));
        server.post_files(&room, ANA, "", &[new], T0 + (count + page) * MINUTE).unwrap();
        if !more {
            break;
        }
    }
    let expected: Vec<String> = (0..count).rev().flat_map(|n| (0..3).map(move |nth| format!("{n}-{nth}.txt"))).collect();
    assert_eq!(all.into_iter().map(|file| file.name).collect::<Vec<_>>(), expected);
}
