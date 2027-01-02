//! T577: messages older than they are kept go from everywhere, with their files, and nothing else does: not what a case holds,
//! nor what is pinned, reported or somebody's own notes. All of it is the same after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::activity::ActivityFilter;
use crewcraft_proto::library::{Change, TOP};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::polls::NewPoll;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::export::{Asked, Span};
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::import::{Bundle, BundleFile, BundleMessage, BundleRoom, RoomKind};
use crewcraft_server_core::keeping::{Held, KeepError, LOOK_MS, MAX_AT_ONCE, Period, WAIT_MS};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::EventKind;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const BILLING: &str = "service:billing";

struct Everybody;

impl People for Everybody {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("t577-{name}-{}", std::process::id()));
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
        self.files().contains(&Sha256::digest(bytes).into())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn room(server: &mut DurableServer, name: &str) -> String {
    let room = server.create_room(ANA, name).unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    room
}

fn upload(server: &mut DurableServer, room: &str, bytes: &str, now: u64) -> [u8; 16] {
    let id = server.begin_upload(ANA, room, "a.txt", bytes.len() as u64, Sha256::digest(bytes).into(), now).unwrap();
    server.upload_chunk(ANA, &id, 0, bytes.as_bytes(), now).unwrap();
    server.finish_upload(ANA, &id, now).unwrap()
}

/// The messages there are in `room`, as HTML.
fn texts(server: &DurableServer, room: &str) -> Vec<String> {
    let about = server.rooms_to_export(Asked::Room(room)).remove(0);
    let found = server.export_room(about, Asked::Room(room), Span::ALL).unwrap();
    found.messages.into_iter().map(|message| message.html).collect()
}

/// What the server program does again and again.
fn sweep(server: &mut DurableServer, now: u64) -> usize {
    let old = server.look_for_old(now);
    server.remove_old(&old).unwrap();
    old.iter().map(|old| old.messages.len()).sum()
}

#[test]
fn an_old_message_is_gone_from_everywhere() {
    let scratch = Scratch::new("gone");
    let mut server = scratch.open();
    let room = room(&mut server, "Plans");
    server.add_member(&room, ANA, BILLING, Role::Member).unwrap();
    server.let_service_read(&room, ANA, BILLING, true, T0).unwrap();
    let file = upload(&mut server, &room, "only here", T0);
    let shared = upload(&mut server, &room, "here and in a new one", T0);
    let old = server.post_files(&room, ANA, "secret plan @bo@example.org", &[file, shared], T0).unwrap();
    server.edit(&room, ANA, old, "secret plan, better @bo@example.org", T0 + 1000).unwrap();
    let poll = NewPoll { question: "secret lunch?".into(), choices: vec!["yes".into(), "no".into()], several: false, named: true };
    let asked = server.post_poll(&room, ANA, &poll, T0 + 2000).unwrap();
    let new = T0 + 40 * DAY;
    let again = upload(&mut server, &room, "here and in a new one", new);
    let kept = server.post_files(&room, ANA, "the new plan", &[again], new).unwrap();
    server.reply(&room, BO, old, "an answer", new).unwrap();
    let used = server.storage_used(ANA);
    let before = server.server().room(&room).unwrap().head();
    let seen = server.service_read(&room, BILLING, 0).unwrap().0;

    assert!(server.keep_for(None, Some(Period::Days(30)), new).unwrap());
    assert_eq!(sweep(&mut server, new + WAIT_MS - 1), 0, "a slip can be put right for a day");
    assert_eq!(sweep(&mut server, new + WAIT_MS), 2);
    assert_eq!(sweep(&mut server, new + WAIT_MS + LOOK_MS), 0);
    let removed = |server: &DurableServer| {
        assert_eq!(texts(server, &room).len(), 2);
        assert!(server.search(BO, "secret", 10).is_empty());
        assert_eq!(server.search(BO, "plan", 10).iter().map(|hit| hit.cursor).collect::<Vec<_>>(), [kept]);
        assert!(server.activity(BO, ActivityFilter::All).items.is_empty());
        assert!(server.polls(&room, BO, 0, 0).unwrap().polls.unwrap().polls.is_empty());
        assert!(server.storage_used(ANA) < used);
        assert!(server.download(BO, &file, 0, 9).is_err());
        // An app that is there hears of it, and nothing of what was said is in the room's log.
        let Since::Events(events) = server.server().room(&room).unwrap().sync(BO, 0).unwrap() else { panic!("a gap") };
        let deleted = events
            .iter()
            .filter(|(at, event)| *at > before && matches!(event.kind, EventKind::Deleted { target } if target == old || target == asked));
        assert_eq!(deleted.count(), 2);
        assert!(events.iter().all(|(_, event)| !event.html.contains("secret")));
        // So does a service that read it.
        let rows = server.service_read(&room, BILLING, seen).unwrap().1.rows;
        assert_eq!(rows.iter().map(|row| (row.message, row.deleted, row.text.as_str())).collect::<Vec<_>>(), [(old, true, ""), (asked, true, "")]);
    };
    removed(&server);
    assert!(!scratch.has("only here") && scratch.has("here and in a new one"));
    drop(server);
    removed(&scratch.open());
    assert!(scratch.has("here and in a new one"));
}

#[test]
fn what_is_held_pinned_reported_or_private_stays() {
    let scratch = Scratch::new("stays");
    let mut server = scratch.open();
    let [busy, case] = ["Busy", "Case"].map(|name| room(&mut server, name));
    let mut now = T0;
    let mut next = || {
        now += 1000;
        now
    };
    let direct = server.open_direct(BO, ANA, &Everybody, next()).unwrap();
    let notes = server.open_direct(ANA, ANA, &Everybody, next()).unwrap();
    for room in [&busy, &case, &direct] {
        server.post(room, ANA, "of ana", next()).unwrap();
        server.post(room, BO, "of bo", next()).unwrap();
    }
    server.post(&notes, ANA, "of ana", next()).unwrap();
    let pinned = server.post(&busy, ANA, "pinned", next()).unwrap();
    server.pin(&busy, ANA, pinned, true, next()).unwrap();
    let reported = server.post(&busy, ANA, "reported", next()).unwrap();
    server.report(&busy, BO, reported, "rude", next()).unwrap();
    let count = |server: &DurableServer| [&busy, &case, &direct].map(|room| texts(server, room).len());
    assert_eq!(count(&server), [4, 2, 2]);

    server.keep_for(None, Some(Period::Days(1)), next()).unwrap();
    assert!(server.hold("2026-7", Some(Held::Person(BO.into())), next()).unwrap());
    assert!(server.hold("2026-7", Some(Held::Room(case.clone())), next()).unwrap());
    assert!(!server.hold("2026-7", Some(Held::Room(case.clone())), next()).unwrap(), "held already");
    server.hold("2026-9", Some(Held::Person(BO.into())), next()).unwrap();
    let mut late = T0 + 10 * DAY;
    // Only what Ana wrote in the busy room.
    assert_eq!(sweep(&mut server, late), 1);
    assert_eq!(count(&server), [3, 2, 2]);
    drop(server);
    let mut server = scratch.open();
    assert_eq!(count(&server), [3, 2, 2]);

    // The other case still holds Bo.
    server.hold("2026-7", None, late).unwrap();
    late += WAIT_MS;
    assert_eq!(sweep(&mut server, late), 1);
    assert_eq!(count(&server), [3, 1, 2]);
    server.hold("2026-9", None, late).unwrap();
    server.hold("all", Some(Held::Everything), late).unwrap();
    late += WAIT_MS;
    assert_eq!(sweep(&mut server, late), 0);
    server.hold("all", None, late).unwrap();
    late += WAIT_MS;
    assert_eq!(sweep(&mut server, late), 4);
    assert_eq!(count(&server), [2, 0, 0], "the pin and the report");
    assert_eq!(server.search(ANA, "ana", 10).len(), 1, "her own notes");
}

#[test]
fn a_room_can_have_a_period_of_its_own() {
    let scratch = Scratch::new("rooms");
    let mut server = scratch.open();
    let [forever, short, other] = ["Forever", "Short", "Other"].map(|name| room(&mut server, name));
    for (n, room) in [&forever, &short, &other].into_iter().enumerate() {
        server.post(room, ANA, "words", T0 + n as u64 * 1000).unwrap();
    }
    server.keep_for(Some(&forever), Some(Period::Forever), T0).unwrap();
    server.keep_for(Some(&short), Some(Period::Days(5)), T0).unwrap();
    assert_eq!(server.keep_for(Some("no-such-room"), Some(Period::Days(5)), T0), Err(KeepError::NoSuchRoom));
    let notes = server.open_direct(ANA, ANA, &Everybody, T0).unwrap();
    assert_eq!(server.keep_for(Some(&notes), Some(Period::Days(5)), T0), Err(KeepError::NoSuchRoom), "nobody may know of them");
    assert_eq!(server.keep_for(None, Some(Period::Days(0)), T0), Err(KeepError::BadPeriod));
    let count = |server: &DurableServer| [&forever, &short, &other].map(|room| texts(server, room).len());

    assert_eq!(sweep(&mut server, T0 + 6 * DAY), 1);
    assert_eq!(count(&server), [1, 0, 1], "the server keeps everything");
    server.keep_for(None, Some(Period::Days(10)), T0 + 6 * DAY).unwrap();
    assert_eq!(sweep(&mut server, T0 + 9 * DAY), 0);
    assert_eq!(sweep(&mut server, T0 + 20 * DAY), 1);
    assert_eq!(count(&server), [1, 0, 0]);
    assert!(server.keep_for(Some(&forever), None, T0 + 20 * DAY).unwrap());
    drop(server);
    let mut server = scratch.open();
    assert_eq!((server.keeping().server(), server.keeping().rooms().len()), (Period::Days(10), 1));
    assert_eq!(sweep(&mut server, T0 + 30 * DAY), 1);
    assert_eq!(count(&server), [0, 0, 0]);
}

#[test]
fn many_go_one_part_after_the_other() {
    let scratch = Scratch::new("many");
    let mut server = scratch.open();
    let room = room(&mut server, "Busy");
    let many = MAX_AT_ONCE + 5;
    let messages = (0..many).map(|n| BundleMessage {
        room: "old".into(),
        key: format!("m{n}"),
        author: ANA.into(),
        sent_ms: T0 + n as u64,
        text: "words".into(),
        ..BundleMessage::default()
    });
    let rooms = vec![BundleRoom { key: "old".into(), kind: RoomKind::Group, name: "Old talk".into(), members: vec![ANA.into()] }];
    let bundle = Bundle { source: "test".into(), rooms, messages: messages.collect() };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    server.post(&room, ANA, "new", T0 + 50 * DAY).unwrap();
    server.keep_for(None, Some(Period::Days(30)), T0).unwrap();
    let now = T0 + 50 * DAY;
    assert_eq!([sweep(&mut server, now), sweep(&mut server, now + 1), sweep(&mut server, now + 2)], [MAX_AT_ONCE, 5, 0]);
    assert_eq!(texts(&server, &room).len(), 1);
}

#[test]
fn an_import_does_not_bring_back_what_went() {
    let scratch = Scratch::new("import");
    let mut server = scratch.open();
    let captured = scratch.0.join("old.txt");
    fs::write(&captured, "imported").unwrap();
    let file = BundleFile { name: "old.txt".into(), size: 8, captured: true, source: Some(captured), sha256: None };
    let message = |key: &str, sent_ms: u64| BundleMessage {
        room: "old".into(),
        key: key.into(),
        author: CY.into(),
        sent_ms,
        text: "words".into(),
        files: vec![file.clone()],
        ..BundleMessage::default()
    };
    let messages = vec![message("new", T0 + 40 * DAY)];
    let rooms = vec![BundleRoom { key: "old".into(), kind: RoomKind::Group, name: "Old talk".into(), members: vec![ANA.into()] }];
    let mut bundle = Bundle { source: "test".into(), rooms, messages };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    // Older ones can come later.
    bundle.messages.push(message("old", T0));
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    server.keep_for(None, Some(Period::Days(30)), T0).unwrap();
    assert_eq!(sweep(&mut server, T0 + 41 * DAY), 1);
    let archive = server.rooms_to_export(Asked::Person(CY)).remove(0).slug;
    assert!(scratch.has("imported"), "the newer one has the same file");
    assert_eq!(sweep(&mut server, T0 + 80 * DAY), 1);
    assert!(!scratch.has("imported"));
    for _ in 0..2 {
        bundle.messages[1].text = "changed since".into();
        assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
        assert!(texts(&server, &archive).is_empty());
        drop(server);
        server = scratch.open();
    }
}

#[test]
fn the_bin_of_a_held_library_is_not_emptied() {
    let scratch = Scratch::new("bins");
    let mut server = scratch.open();
    let [of_bo, of_ana] = ["Of Bo", "Of Ana"].map(|name| room(&mut server, name));
    for (n, (person, room)) in [(BO, &of_bo), (ANA, &of_ana)].into_iter().enumerate() {
        let now = T0 + n as u64 * 10_000;
        let id = server.begin_upload(person, room, "a.txt", 5, Sha256::digest("words").into(), now).unwrap();
        server.upload_chunk(person, &id, 0, b"words", now).unwrap();
        let file = server.finish_upload(person, &id, now).unwrap();
        let entry = server.change_library(person, room, &Change::NewDocument { folder: TOP, name: "a.txt".into(), file }, now).unwrap();
        server.change_library(person, room, &Change::Delete { entry }, now).unwrap();
    }
    server.hold("2026-7", Some(Held::Person(BO.into())), T0).unwrap();
    assert_eq!(server.empty_bins(T0 + 100 * DAY).unwrap(), 1);
    server.hold("2026-7", None, T0 + 100 * DAY).unwrap();
    assert_eq!(server.empty_bins(T0 + 100 * DAY).unwrap(), 1);
}
