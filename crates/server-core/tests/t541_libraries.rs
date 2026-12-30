//! T541: the library of a room: folders and documents with versions, who reads and who changes them, the bin, and what of
//! it is in the journal.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::encode;
use crewcraft_proto::library::Change::{Delete, Move, NewDocument, NewFolder, NewVersion, Rename, Restore};
use crewcraft_proto::library::{Ask, Change, MAX_DEPTH, MAX_PAGE, MAX_VERSIONS, Page, TOP, Version, Where, decode_page, encode_versions};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::posting::Posting;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, encode_request, encode_response};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::library::{KEPT_MS, LibraryError};
use crewcraft_server_core::members::Asked;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::unposted;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// Ana, Bo and Cy have accounts.
struct Everyone;

impl People for Everyone {
    fn includes(&self, email: &str) -> bool {
        [ANA, BO, CY].contains(&email)
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

fn member(server: &mut DurableServer, room: &str, change: MemberChange) {
    server.change_member(ANA, &Asked { room, person: BO, change, seen: MemberRole::Member }, &Everyone, T0).unwrap();
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("t541-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn open(&self) -> DurableServer {
        self.open_with(u64::MAX)
    }

    fn open_with(&self, quota: u64) -> DurableServer {
        DurableServer::open(&self.0.join("journal")).unwrap().with_files(self.files()).unwrap().with_quota(quota)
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

/// Each change a while after the one before, so nobody is too fast.
struct Shelf {
    server: DurableServer,
    room: String,
    now: u64,
}

impl Shelf {
    /// A room with Ana, who made it, and Bo.
    fn new(scratch: &Scratch) -> Self {
        let mut server = scratch.open();
        let room = server.create_room(ANA, "Plans").unwrap();
        member(&mut server, &room, MemberChange::Add);
        Self { server, room, now: T0 }
    }

    fn upload(&mut self, person: &str, room: &str, bytes: &str) -> [u8; 16] {
        let hash = Sha256::digest(bytes).into();
        let id = self.server.begin_upload(person, room, "upload.txt", bytes.len() as u64, hash, T0).unwrap();
        self.server.upload_chunk(person, &id, 0, bytes.as_bytes(), T0).unwrap();
        self.server.finish_upload(person, &id, T0).unwrap()
    }

    fn change(&mut self, person: &str, change: Change) -> Result<u32, LibraryError> {
        self.now += 10_000;
        self.server.change_library(person, &self.room.clone(), &change, self.now)
    }

    fn folder(&mut self, folder: u32, name: &str) -> u32 {
        self.change(ANA, NewFolder { folder, name: name.into() }).unwrap()
    }

    fn document(&mut self, person: &str, folder: u32, name: &str, bytes: &str) -> u32 {
        let file = self.upload(person, &self.room.clone(), bytes);
        self.change(person, NewDocument { folder, name: name.into(), file }).unwrap()
    }

    fn page(&self, at: Where) -> Page {
        self.server.library_page(BO, &self.room, at, None).unwrap()
    }

    fn names(&self, at: Where) -> Vec<String> {
        self.page(at).entries.into_iter().map(|entry| entry.name).collect()
    }

    fn versions(&self, entry: u32) -> Vec<Version> {
        self.server.document_versions(BO, &self.room, entry).unwrap()
    }

    fn read(&self, person: &str, file: &[u8; 16]) -> String {
        String::from_utf8(self.server.download(person, file, 0, 100).unwrap()).unwrap()
    }
}

#[test]
fn folders_and_documents_are_listed_and_opened_and_are_there_after_a_restart() {
    let scratch = Scratch::new("listed");
    let mut shelf = Shelf::new(&scratch);
    let walls = shelf.folder(TOP, "Walls");
    let beams = shelf.folder(TOP, "beams");
    let north = shelf.folder(walls, "North");
    let plan = shelf.document(BO, north, "Plan.txt", "first");
    shelf.document(ANA, TOP, "a list.txt", "list");
    for _ in 0..2 {
        let top = shelf.page(Where::Folder(TOP));
        assert_eq!(top.entries.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["beams", "Walls", "a list.txt"]);
        assert!(top.path.is_empty() && !top.more && top.entries[0].entry == beams && top.entries[0].document.is_none());
        let inside = shelf.page(Where::Folder(north));
        assert_eq!(inside.path, [(walls, "Walls".to_owned()), (north, "North".to_owned())]);
        let there = &inside.entries[0];
        assert_eq!((there.entry, there.by.as_str(), there.deleted.clone()), (plan, BO, None));
        let document = there.document.unwrap();
        assert_eq!((document.version, document.size, shelf.read(ANA, &document.file).as_str()), (1, 5, "first"));
        shelf.server = scratch.open();
    }
    // Only a name that is free, whatever the case, and one that can name a file.
    for name in ["WALLS", "A LIST.txt"] {
        assert_eq!(shelf.change(ANA, NewFolder { folder: TOP, name: name.into() }), Err(LibraryError::NameTaken));
    }
    for name in ["a/b", "..", "", "a\nb"] {
        assert_eq!(shelf.change(ANA, NewFolder { folder: TOP, name: name.into() }), Err(LibraryError::BadName), "{name}");
        assert_eq!(shelf.change(ANA, Rename { entry: walls, name: name.into() }), Err(LibraryError::BadName), "{name}");
    }
    assert_eq!(shelf.change(ANA, NewFolder { folder: plan, name: "In a document".into() }), Err(LibraryError::NoSuchEntry));
}

#[test]
fn a_new_version_keeps_the_ones_before_it_and_is_not_written_over_one_unseen() {
    let scratch = Scratch::new("versions");
    let mut shelf = Shelf::new(&scratch);
    let room = shelf.room.clone();
    let plan = shelf.document(ANA, TOP, "Plan.txt", "first");
    let second = shelf.upload(BO, &room, "second");
    shelf.change(BO, NewVersion { entry: plan, seen: 1, file: second }).unwrap();
    // Ana still had the first one open.
    let other = shelf.upload(ANA, &room, "other");
    assert_eq!(shelf.change(ANA, NewVersion { entry: plan, seen: 1, file: other }), Err(LibraryError::Changed));
    // An earlier version comes back as a new one.
    let first = shelf.versions(plan)[1].file;
    shelf.change(BO, NewVersion { entry: plan, seen: 2, file: first }).unwrap();
    for _ in 0..2 {
        let versions = shelf.versions(plan);
        let shown: Vec<_> = versions.iter().map(|version| (version.number, version.by.as_str(), shelf.read(ANA, &version.file))).collect();
        assert_eq!(shown, [(3, BO, "first".to_owned()), (2, BO, "second".to_owned()), (1, ANA, "first".to_owned())]);
        assert!(versions[0].at_ms > versions[1].at_ms);
        shelf.server = scratch.open();
    }
    let folder = shelf.folder(TOP, "Folder");
    assert_eq!(shelf.change(ANA, NewVersion { entry: folder, seen: 1, file: other }), Err(LibraryError::NoSuchEntry));
    assert_eq!(shelf.server.document_versions(ANA, &room, folder), Err(LibraryError::NoSuchEntry));

    // Past the most there can be, the oldest goes, and with it bytes that nothing else has.
    for seen in 3..=u16::try_from(MAX_VERSIONS).unwrap() + 1 {
        assert!(scratch.has("second"));
        let file = shelf.upload(ANA, &room, &format!("version {seen}"));
        shelf.change(ANA, NewVersion { entry: plan, seen, file }).unwrap();
    }
    for _ in 0..2 {
        assert_eq!(shelf.versions(plan).len(), MAX_VERSIONS);
        assert!(!scratch.has("second") && scratch.has("first"));
        shelf.server = scratch.open();
    }
}

#[test]
fn a_document_is_made_from_what_the_person_can_read_and_from_nothing_else() {
    let scratch = Scratch::new("sources");
    let mut shelf = Shelf::new(&scratch);
    let room = shelf.room.clone();
    let private = shelf.server.create_room(ANA, "Private").unwrap();
    let put = |file, name: &str| NewDocument { folder: TOP, name: name.into(), file };
    let posted = shelf.upload(ANA, &private, "posted");
    let message = shelf.server.post_files(&private, ANA, "", &[posted], T0).unwrap();
    let before = shelf.server.storage_used(ANA);
    assert_eq!(shelf.change(BO, put(posted, "theirs.txt")), Err(LibraryError::NoSuchFile));
    let kept = shelf.change(ANA, put(posted, "kept.txt")).unwrap();
    // A copy: it stays when the message goes, and counts for who made it.
    assert_eq!(shelf.server.storage_used(ANA), before + 6);
    shelf.server.delete(&private, ANA, message).unwrap();
    assert_eq!(shelf.read(BO, &shelf.versions(kept)[0].file), "posted");
    assert_eq!(shelf.change(ANA, put(posted, "again.txt")), Err(LibraryError::NoSuchFile), "it was deleted");

    // Somebody's upload is theirs until they use it.
    let own = shelf.upload(ANA, &room, "own");
    assert_eq!(shelf.change(BO, put(own, "mine now.txt")), Err(LibraryError::NoSuchFile));
    let elsewhere = shelf.upload(ANA, &private, "elsewhere");
    assert_eq!(shelf.change(ANA, put(elsewhere, "elsewhere.txt")), Err(LibraryError::NoSuchFile));
    let used = shelf.server.storage_used(ANA);
    shelf.change(ANA, put(own, "own.txt")).unwrap();
    assert_eq!(shelf.server.storage_used(ANA), used, "an upload is taken as it is");
    // No message can take it from the library, and it is not one that nothing carries.
    assert!(shelf.server.post_files(&room, ANA, "", &[own], T0).is_err());
    let late = shelf.now + 2 * unposted::KEPT_MS;
    shelf.server.drop_unposted(shelf.now).unwrap();
    shelf.server.drop_unposted(late).unwrap();
    assert_eq!(shelf.read(BO, &own), "own");
    assert!(!scratch.has("elsewhere"));

    let mut full = scratch.open_with(shelf.server.storage_used(ANA));
    assert_eq!(full.change_library(ANA, &room, &put(own, "copy.txt"), late), Err(LibraryError::OverQuota));
}

#[test]
fn an_entry_is_renamed_and_moved_but_no_folder_into_itself_or_too_deep() {
    let scratch = Scratch::new("moved");
    let mut shelf = Shelf::new(&scratch);
    let mut deep = vec![shelf.folder(TOP, "1")];
    for number in 2..=MAX_DEPTH {
        deep.push(shelf.folder(*deep.last().unwrap(), &number.to_string()));
    }
    let last = *deep.last().unwrap();
    assert_eq!(shelf.change(ANA, NewFolder { folder: last, name: "over".into() }), Err(LibraryError::TooDeep));
    let plan = shelf.document(ANA, last, "Plan.txt", "plan");
    for into in [deep[0], deep[1], last] {
        assert_eq!(shelf.change(ANA, Move { entry: deep[0], folder: into }), Err(LibraryError::TooDeep));
    }
    let two = shelf.folder(TOP, "Two");
    let levels = shelf.folder(two, "levels");
    assert_eq!(shelf.change(ANA, Move { entry: two, folder: levels }), Err(LibraryError::TooDeep));
    assert_eq!(shelf.change(ANA, Move { entry: two, folder: deep[MAX_DEPTH - 2] }), Err(LibraryError::TooDeep));
    shelf.change(ANA, Move { entry: two, folder: deep[MAX_DEPTH - 3] }).unwrap();
    assert_eq!(shelf.change(ANA, Move { entry: plan, folder: 9999 }), Err(LibraryError::NoSuchEntry));

    shelf.change(BO, Move { entry: plan, folder: TOP }).unwrap();
    shelf.change(BO, Rename { entry: plan, name: "PLAN.txt".into() }).unwrap();
    shelf.document(ANA, last, "plan.TXT", "another");
    assert_eq!(shelf.change(ANA, Move { entry: plan, folder: last }), Err(LibraryError::NameTaken));
    assert_eq!(shelf.change(ANA, Rename { entry: plan, name: "1".into() }), Err(LibraryError::NameTaken));
    for _ in 0..2 {
        assert_eq!(shelf.names(Where::Folder(TOP)), ["1", "PLAN.txt"]);
        assert_eq!(shelf.names(Where::Folder(last)), ["plan.TXT"]);
        shelf.server = scratch.open();
    }
}

#[test]
fn what_is_deleted_can_be_restored_for_a_month_and_is_then_gone_with_its_bytes() {
    let scratch = Scratch::new("bin");
    let mut shelf = Shelf::new(&scratch);
    let folder = shelf.folder(TOP, "Old");
    let inner = shelf.folder(folder, "Inner");
    let plan = shelf.document(ANA, inner, "Plan.tar.gz", "plan");
    let early = shelf.document(ANA, folder, "Early.txt", "early");
    shelf.change(ANA, Delete { entry: early }).unwrap();
    shelf.change(BO, Delete { entry: folder }).unwrap();
    // Nothing in it is reached any more, and the folder alone is in the bin, with what was deleted before it.
    let room = shelf.room.clone();
    assert!(shelf.names(Where::Folder(TOP)).is_empty());
    assert_eq!(shelf.server.library_page(ANA, &room, Where::Folder(inner), None), Err(LibraryError::NoSuchEntry));
    assert_eq!(shelf.server.document_versions(ANA, &room, plan), Err(LibraryError::NoSuchEntry));
    for change in [Rename { entry: plan, name: "x".into() }, Delete { entry: plan }, Delete { entry: folder }, Restore { entry: plan }] {
        assert_eq!(shelf.change(ANA, change), Err(LibraryError::NoSuchEntry));
    }
    assert_eq!(shelf.names(Where::Bin), ["Old", "Early.txt"]);
    assert_eq!(shelf.page(Where::Bin).entries[0].deleted.as_ref().unwrap().1, BO);

    // Its place is another's by now; what was in a folder that is gone goes to the top.
    shelf.folder(TOP, "old");
    shelf.folder(TOP, "Old (2)");
    shelf.document(ANA, TOP, "early.txt", "newer");
    shelf.change(ANA, Restore { entry: early }).unwrap();
    shelf.change(ANA, Restore { entry: folder }).unwrap();
    for _ in 0..2 {
        assert_eq!(shelf.names(Where::Folder(TOP)), ["old", "Old (2)", "Old (3)", "Early (2).txt", "early.txt"]);
        assert_eq!(shelf.names(Where::Folder(inner)), ["Plan.tar.gz"]);
        assert!(shelf.names(Where::Bin).is_empty());
        shelf.server = scratch.open();
    }

    let used = shelf.server.storage_used(ANA);
    shelf.change(ANA, Delete { entry: early }).unwrap();
    shelf.change(ANA, Delete { entry: folder }).unwrap();
    let deleted = shelf.now;
    assert_eq!(shelf.server.storage_used(ANA), used);
    assert_eq!(shelf.server.empty_bins(deleted + KEPT_MS - 10_001).unwrap(), 0);
    assert_eq!(shelf.server.empty_bins(deleted + KEPT_MS - 10_000).unwrap(), 1, "each a month after it was deleted");
    assert!(scratch.has("plan") && !scratch.has("early"));
    assert_eq!(shelf.server.empty_bins(deleted + KEPT_MS).unwrap(), 1);
    for _ in 0..2 {
        assert!(!scratch.has("plan") && scratch.has("newer"));
        assert!(shelf.names(Where::Bin).is_empty() && shelf.server.storage_used(ANA) == used - 9);
        assert_eq!(shelf.change(ANA, Restore { entry: folder }), Err(LibraryError::NoSuchEntry));
        shelf.server = scratch.open();
    }
    let last = shelf.folder(TOP, "Last");
    shelf.change(ANA, Delete { entry: last }).unwrap();
    assert_eq!(shelf.server.empty_bins(shelf.now + KEPT_MS).unwrap(), 1);
    assert!(shelf.folder(TOP, "New") > last, "a number is never used again");
}

#[test]
fn who_is_in_the_room_reads_and_who_may_post_there_changes() {
    let scratch = Scratch::new("rights");
    let mut shelf = Shelf::new(&scratch);
    let room = shelf.room.clone();
    let plan = shelf.document(ANA, TOP, "Plan.txt", "plan");
    let new = || NewFolder { folder: TOP, name: "New".into() };
    assert_eq!(shelf.server.library_page(CY, &room, Where::Folder(TOP), None), Err(LibraryError::NoSuchRoom));
    assert_eq!(shelf.server.document_versions(CY, &room, plan), Err(LibraryError::NoSuchRoom));
    assert_eq!(shelf.change(CY, new()), Err(LibraryError::NoSuchRoom));
    assert_eq!(shelf.server.library_page(ANA, "nowhere", Where::Folder(TOP), None), Err(LibraryError::NoSuchRoom));

    shelf.server.describe_room(ANA, &room, Detail::Posting, Posting::Admins.text(), T0).unwrap();
    assert_eq!(shelf.change(BO, new()), Err(LibraryError::NotAllowed));
    let folder = shelf.change(ANA, new()).unwrap();
    shelf.server.describe_room(ANA, &room, Detail::Archived, ARCHIVED, T0).unwrap();
    assert_eq!(shelf.change(ANA, Delete { entry: folder }), Err(LibraryError::NotAllowed));
    assert_eq!(shelf.names(Where::Folder(TOP)), ["New", "Plan.txt"]);
    member(&mut shelf.server, &room, MemberChange::Remove);
    assert_eq!(shelf.server.library_page(BO, &room, Where::Folder(TOP), None), Err(LibraryError::NoSuchRoom));

    // A person's own files are in the room with their notes.
    let notes = shelf.server.open_direct(BO, BO, &Everyone, T0).unwrap();
    let now = shelf.now;
    shelf.server.change_library(BO, &notes, &new(), now).unwrap();
    assert_eq!(shelf.server.library_page(ANA, &notes, Where::Folder(TOP), None), Err(LibraryError::NoSuchRoom));
    let mut bare = DurableServer::open(&scratch.0.join("bare")).unwrap();
    let there = bare.create_room(ANA, "Plans").unwrap();
    assert_eq!(bare.library_page(ANA, &there, Where::Folder(TOP), None), Err(LibraryError::NoStorage));
}

#[test]
fn a_large_folder_comes_page_after_page() {
    let scratch = Scratch::new("pages");
    let mut shelf = Shelf::new(&scratch);
    for number in 0..MAX_PAGE {
        shelf.folder(TOP, &format!("Folder {number:03}"));
    }
    assert!(!shelf.page(Where::Folder(TOP)).more);
    shelf.document(ANA, TOP, "A document", "last of all");
    let first = shelf.page(Where::Folder(TOP));
    assert!(first.more && first.entries.len() == MAX_PAGE);
    let place = first.entries.last().unwrap().place();
    // The last one was deleted meanwhile.
    shelf.change(ANA, Delete { entry: place.entry }).unwrap();
    let next = shelf.server.library_page(ANA, &shelf.room, Where::Folder(TOP), Some(&place)).unwrap();
    assert_eq!((next.entries.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), next.more), (vec!["A document"], false));
}

#[test]
fn an_app_reads_and_changes_it_over_its_connection() {
    let scratch = Scratch::new("wire");
    let mut shelf = Shelf::new(&scratch);
    let room = shelf.room.clone();
    let plan = shelf.document(ANA, TOP, "Plan.txt", "plan");
    let framed = |id, request: &Request| encode(&encode_request(id, request).unwrap()).unwrap();
    let answer = |id, response: &Response| encode(&encode_response(id, response).unwrap()).unwrap();
    let refusal = |id, code| answer(id, &Response::Error { code, detail: String::new() });
    let now = shelf.now + 60_000;
    let ask = |connection: &mut Connection, server: &mut DurableServer, id, request: &Request| {
        connection.receive_durable_with(server, &Everyone, &framed(id, request), now).unwrap()
    };
    let connection = |server: &mut DurableServer, person: &str, features| {
        let mut connection = Connection::with_features(person, FEATURE_MORE);
        ask(&mut connection, server, 1, &Request::MoreFeatures { features });
        connection
    };
    let folder = Request::Library(Ask::Folder { room: room.clone(), at: Where::Folder(TOP), after: None });
    let versions = Request::Library(Ask::Versions { room: room.clone(), entry: plan });
    let change = |change| Request::Library(Ask::Change { room: room.clone(), change });

    let mut bo = connection(&mut shelf.server, BO, more::ALL);
    let listed = ask(&mut bo, &mut shelf.server, 2, &folder);
    let ok = answer(2, &Response::Ok { cursor: 1 });
    assert!(listed.starts_with(&ok));
    let page = decode_page(&listed[ok.len() + 4..]).unwrap();
    assert_eq!(page, (2, shelf.page(Where::Folder(TOP))));
    let frame = encode(&encode_versions(3, &shelf.versions(plan)).unwrap()).unwrap();
    assert_eq!(ask(&mut bo, &mut shelf.server, 3, &versions), [answer(3, &Response::Ok { cursor: 1 }), frame].concat());
    let made = ask(&mut bo, &mut shelf.server, 4, &change(NewFolder { folder: TOP, name: "New".into() }));
    let new = shelf.page(Where::Folder(TOP)).entries[0].entry;
    assert_eq!(made, answer(4, &Response::Ok { cursor: u64::from(new) }));
    let file = shelf.versions(plan)[0].file;
    assert_eq!(ask(&mut bo, &mut shelf.server, 5, &change(NewVersion { entry: plan, seen: 7, file })), refusal(5, E_CONFLICT));

    let mut old = connection(&mut shelf.server, BO, more::ALL & !more::LIBRARIES);
    assert_eq!(ask(&mut old, &mut shelf.server, 6, &change(Delete { entry: new })), refusal(6, E_NOT_ALLOWED));
    let mut cy = connection(&mut shelf.server, CY, more::ALL);
    for request in [folder, versions, change(Delete { entry: new })] {
        assert_eq!(ask(&mut cy, &mut shelf.server, 7, &request), refusal(7, E_NO_SUCH_ROOM));
    }
}
