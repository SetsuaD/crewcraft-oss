//! T530: a file nobody posted goes after a week, with its bytes and what it counted; a file that any message carries, also
//! one that waits to be sent or was imported, stays.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::later::{Act, Draft};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::import::{Bundle, BundleFile, BundleMessage, BundleRoom, RoomKind};
use crewcraft_server_core::unposted::{KEPT_MS, LOOK_MS};
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("t530-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn open(&self) -> DurableServer {
        DurableServer::open(&self.0.join("journal")).unwrap().with_files(self.files()).unwrap()
    }

    fn files(&self) -> FileStore {
        FileStore::open(&self.0.join("files")).unwrap()
    }

    fn has(&self, bytes: &str) -> bool {
        self.files().contains(&hash(bytes))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hash(bytes: &str) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn upload(server: &mut DurableServer, room: &str, bytes: &str) -> [u8; 16] {
    let id = server.begin_upload(ANA, room, "a.txt", bytes.len() as u64, hash(bytes), T0).unwrap();
    server.upload_chunk(ANA, &id, 0, bytes.as_bytes(), T0).unwrap();
    server.finish_upload(ANA, &id, T0).unwrap()
}

#[test]
fn only_what_no_message_carries_goes() {
    let scratch = Scratch::new("which");
    let mut server = scratch.open();
    let room = server.create_room(ANA, "Plans").unwrap();
    let posted = upload(&mut server, &room, "posted");
    server.post_files(&room, ANA, "here", &[posted], T0).unwrap();
    let deleted = upload(&mut server, &room, "deleted");
    let message = server.post_files(&room, ANA, "gone", &[deleted], T0).unwrap();
    server.delete(&room, ANA, message).unwrap();
    let waiting = upload(&mut server, &room, "waiting");
    let later = Draft { room: room.clone(), at_ms: T0 + 2 * KEPT_MS, importance: None, quoted: None, text: String::new(), files: vec![waiting] };
    let later = server.send_later(ANA, &later, T0).unwrap();
    let captured = scratch.0.join("old.txt");
    fs::write(&captured, "imported").unwrap();
    let file = BundleFile { name: "old.txt".into(), size: 8, captured: true, source: Some(captured), sha256: None };
    let old = BundleMessage {
        room: "old".into(),
        key: "m".into(),
        author: ANA.into(),
        sent_ms: T0,
        text: "files".into(),
        files: vec![file],
        ..BundleMessage::default()
    };
    let rooms = vec![BundleRoom { key: "old".into(), kind: RoomKind::Group, name: "Old talk".into(), members: vec![ANA.into()] }];
    assert!(server.import(&Bundle { source: "test".into(), rooms, messages: vec![old] }, &|_| true, false).unwrap().ok());
    let used = server.storage_used(ANA);
    let left = upload(&mut server, &room, "left");
    // The same bytes as a file that stays.
    let twin = upload(&mut server, &room, "posted");

    assert_eq!(server.drop_unposted(T0).unwrap(), 0);
    assert_eq!(server.drop_unposted(T0 + KEPT_MS - 1).unwrap(), 0, "somebody may still be writing the message");
    assert!(scratch.has("left") && server.storage_used(ANA) > used);
    assert_eq!(server.drop_unposted(T0 + KEPT_MS - 1 + LOOK_MS).unwrap(), 2);
    for _ in 0..2 {
        assert!(!scratch.has("left"));
        assert_eq!(server.storage_used(ANA), used);
        for bytes in ["posted", "waiting", "imported"] {
            assert!(scratch.has(bytes), "{bytes}");
        }
        assert_eq!(server.download(ANA, &posted, 0, 100).unwrap(), b"posted");
        assert!(server.post_files(&room, ANA, "too late", &[left], T0).is_err() && server.post_files(&room, ANA, "too late", &[twin], T0).is_err());
        drop(server);
        server = scratch.open();
    }
    server.send_due(later, true, T0 + 2 * KEPT_MS).unwrap();
    assert_eq!(server.download(ANA, &waiting, 0, 100).unwrap(), b"waiting", "it was sent with its file");
}

#[test]
fn a_file_has_its_whole_week_from_when_it_was_left() {
    let scratch = Scratch::new("when");
    let mut server = scratch.open();
    let room = server.create_room(ANA, "Plans").unwrap();
    let file = upload(&mut server, &room, "plan");
    assert_eq!(server.drop_unposted(T0).unwrap(), 0);
    let later = Draft { room: room.clone(), at_ms: T0 + 9 * KEPT_MS, importance: None, quoted: None, text: String::new(), files: vec![file] };
    let later = server.send_later(ANA, &later, T0).unwrap();
    // It was left behind before it waited to be sent, and is again after: only the last counts.
    for at_ms in [T0 + KEPT_MS, T0 + 2 * KEPT_MS] {
        assert_eq!(server.drop_unposted(at_ms).unwrap(), 0);
    }
    server.waiting(ANA, Some(&Act::Remove(later)), T0 + 2 * KEPT_MS).unwrap();
    let seen = T0 + 2 * KEPT_MS + LOOK_MS;
    assert_eq!(server.drop_unposted(seen).unwrap(), 0);
    assert_eq!(server.drop_unposted(seen + KEPT_MS - LOOK_MS).unwrap(), 0);
    let late = upload(&mut server, &room, "plan");
    assert_eq!(server.drop_unposted(seen + KEPT_MS).unwrap(), 1);
    assert!(scratch.has("plan"), "the second upload of the same bytes needs them");
    assert_eq!(server.download(ANA, &late, 0, 100).unwrap(), b"plan");
}
