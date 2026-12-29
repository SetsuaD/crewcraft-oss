//! T522: how much the server is used, day by day: what is counted, on which day, and what is left out.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::new_room::FoundPeople;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::import::{Bundle, BundleMessage, BundleRoom, RoomKind};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::usage::{Counts, MAX_DAYS};
use sha2::{Digest, Sha256};

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
/// 2027-01-15, 00:00 UTC.
const MIDNIGHT: u64 = 1_799_971_200_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Everyone;

impl People for Everyone {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople { people: Vec::new(), more: false }
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t522-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> DurableServer {
        DurableServer::open(&self.0.join("rooms.journal")).unwrap().with_files(FileStore::open(&self.0.join("files")).unwrap()).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every day but those on which nothing happened, by its date.
fn busy(server: &DurableServer, now: u64, days: u16) -> Vec<(String, Counts)> {
    let (each, _) = server.usage(now, days);
    each.into_iter().filter(|(_, counts)| *counts != Counts::default()).map(|(day, counts)| (day.to_string(), counts)).collect()
}

#[test]
fn each_day_has_its_own_and_people_count_once() {
    let folder = Folder::new("days");
    let mut server = folder.open();
    let room = server.create_room(ANA, "Site north").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    server.add_member(&room, ANA, "service:board", Role::Member).unwrap();
    // The last moment of one day and the first of the next.
    let first = server.post(&room, ANA, "good night", MIDNIGHT - 1).unwrap();
    server.post(&room, ANA, "good morning", MIDNIGHT).unwrap();
    server.reply(&room, BO, first, "you too", MIDNIGHT + HOUR).unwrap();
    server.post(&room, "service:board", "a ticket", MIDNIGHT + HOUR).unwrap();
    let direct = server.open_direct(ANA, BO, &Everyone, MIDNIGHT).unwrap();
    server.post(&direct, BO, "just us", MIDNIGHT + 2 * HOUR).unwrap();

    let expected = vec![
        ("2027-01-14".to_owned(), Counts { people: 1, messages: 1, ..Counts::default() }),
        ("2027-01-15".to_owned(), Counts { people: 2, messages: 3, by_services: 1, ..Counts::default() }),
    ];
    let now = MIDNIGHT + DAY - 1;
    assert_eq!(busy(&server, now, 7), expected);
    let (each, all) = server.usage(now, 7);
    assert_eq!(each.len(), 7, "quiet days too");
    assert!(each.is_sorted_by_key(|(day, _)| *day) && each.last().unwrap().0.to_string() == "2027-01-15");
    assert_eq!(all, Counts { people: 2, messages: 4, by_services: 1, ..Counts::default() });

    // Only the days asked for, in the sum too.
    assert_eq!(server.usage(now, 1).1, expected[1].1);
    assert_eq!(server.usage(now + 1, 1).1, Counts::default());
    assert_eq!((server.usage(now, 0).0.len(), server.usage(now, u16::MAX).0.len()), (1, usize::from(MAX_DAYS)));

    drop(server);
    assert_eq!(busy(&folder.open(), now, 7), expected, "after a restart");
}

#[test]
fn what_is_gone_and_what_nobody_may_know_of_is_not_counted() {
    let folder = Folder::new("left-out");
    let mut server = folder.open();
    let room = server.create_room(ANA, "Site north").unwrap();
    let gone = server.post(&room, ANA, "a slip", MIDNIGHT).unwrap();
    server.delete(&room, ANA, gone).unwrap();
    let notes = server.open_direct(ANA, ANA, &Everyone, MIDNIGHT).unwrap();
    server.post(&notes, ANA, "remember the keys", MIDNIGHT).unwrap();
    let message = BundleMessage {
        room: "team".into(),
        key: "m1".into(),
        author: ANA.into(),
        sent_ms: MIDNIGHT,
        text: "long ago".into(),
        ..BundleMessage::default()
    };
    let team = BundleRoom { key: "team".into(), kind: RoomKind::Group, name: "Team".into(), members: vec![ANA.into()] };
    let imported = server.import(&Bundle { source: "test".into(), rooms: vec![team], messages: vec![message] }, &|_| true, false).unwrap();
    assert!(imported.ok() && server.found(ANA, "long ago").len() == 1);
    assert_eq!(server.usage(MIDNIGHT, 30).1, Counts::default());
}

#[test]
fn files_count_for_the_day_of_their_message() {
    let folder = Folder::new("files");
    let mut server = folder.open();
    let room = server.create_room(ANA, "Site north").unwrap();
    let bytes = b"a plan";
    let upload = server.begin_upload(ANA, &room, "plan.txt", bytes.len() as u64, Sha256::digest(bytes).into(), MIDNIGHT - HOUR).unwrap();
    server.upload_chunk(ANA, &upload, 0, bytes, MIDNIGHT - HOUR).unwrap();
    let file = server.finish_upload(ANA, &upload, MIDNIGHT - HOUR).unwrap();
    assert_eq!(server.usage(MIDNIGHT, 30).1, Counts::default(), "stored and not sent");
    server.post_files(&room, ANA, "the plan", &[file], MIDNIGHT).unwrap();
    assert_eq!(busy(&server, MIDNIGHT, 30), [("2027-01-15".to_owned(), Counts { people: 1, messages: 1, files: 1, ..Counts::default() })]);
}

#[test]
fn a_call_counts_for_the_day_it_started() {
    let folder = Folder::new("calls");
    let mut server = folder.open();
    let room = server.create_room(ANA, "Site north").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    let start = MIDNIGHT - 60_000;
    let call = server.call_start(&room, ANA, false, start).unwrap();
    // It goes on: so far one minute, and nobody can say yet that nobody comes.
    let day = |counts| vec![("2027-01-14".to_owned(), counts)];
    assert_eq!(busy(&server, MIDNIGHT, 2), day(Counts { people: 1, calls: 1, call_ms: 60_000, ..Counts::default() }));
    server.call_join(&room, BO, call, start + 1_000).unwrap();
    server.call_leave(&room, BO, call, start + 50_000).unwrap();
    server.call_leave(&room, ANA, call, MIDNIGHT + 30_000).unwrap();
    let answered = Counts { people: 2, calls: 1, call_ms: 90_000, ..Counts::default() };
    assert_eq!(busy(&server, MIDNIGHT + HOUR, 2), day(answered.clone()));

    let alone = server.call_start(&room, BO, true, MIDNIGHT + HOUR).unwrap();
    server.call_leave(&room, BO, alone, MIDNIGHT + HOUR + 5_000).unwrap();
    let (each, all) = server.usage(MIDNIGHT + 2 * HOUR, 2);
    assert_eq!(each[0].1, answered);
    assert_eq!(each[1].1, Counts { people: 1, calls: 1, unanswered: 1, call_ms: 5_000, ..Counts::default() });
    assert_eq!(all, Counts { people: 2, calls: 2, unanswered: 1, call_ms: 95_000, ..Counts::default() });
}
