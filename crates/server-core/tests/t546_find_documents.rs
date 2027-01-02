//! T546: documents are found in the libraries of all the rooms somebody is in, by name, folder, room or person, page after
//! page, and in no others.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::file_pages::Kind;
use crewcraft_proto::library::Change::{Delete, Move, NewDocument, NewFolder, NewVersion, Restore};
use crewcraft_proto::library::{Change, Find, TOP};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::library::LibraryError;
use crewcraft_server_core::members::Asked;
use crewcraft_server_core::new_room::People;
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
        let dir = std::env::temp_dir().join(format!("t546-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn open(&self) -> DurableServer {
        let files = FileStore::open(&self.0.join("files")).unwrap();
        DurableServer::open(&self.0.join("journal")).unwrap().with_files(files).unwrap()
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

    fn document(&mut self, person: &str, folder: u32, name: &str, bytes: &str) -> u32 {
        let file = self.upload(person, &self.room.clone(), bytes);
        self.change(person, NewDocument { folder, name: name.into(), file }).unwrap()
    }

    /// The names of what `person` finds: the first page.
    fn names(&self, person: &str, ask: &Find) -> Vec<String> {
        self.server.find_documents(person, ask).unwrap().0.into_iter().map(|found| found.entry.name).collect()
    }
}

fn text(text: &str) -> Find {
    Find { text: text.into(), ..Find::default() }
}

#[test]
fn a_document_is_found_by_its_name_folder_room_and_person() {
    let scratch = Scratch::new("words");
    let mut shelf = Shelf::new(&scratch);
    let plans = shelf.room.clone();
    let outside = shelf.change(ANA, NewFolder { folder: TOP, name: "Outside".into() }).unwrap();
    let fences = shelf.change(ANA, NewFolder { folder: outside, name: "Fences".into() }).unwrap();
    let gates = shelf.document(ANA, fences, "North Gate.pdf", "north");
    shelf.document(BO, TOP, "photo.HEIC", "a photo");
    // Ana's own room, which Bo is not in.
    shelf.room = shelf.server.create_room(ANA, "Gate keepers").unwrap();
    let site = shelf.room.clone();
    shelf.document(ANA, TOP, "List.txt", "ten");

    for _ in 0..2 {
        assert_eq!(shelf.names(ANA, &text("")), ["List.txt", "photo.HEIC", "North Gate.pdf"], "the one changed last first");
        // By its own name, and all in the room that is called so.
        assert_eq!(shelf.names(ANA, &text(" GATE ")), ["List.txt", "North Gate.pdf"]);
        assert_eq!(shelf.names(ANA, &text("outs")), ["North Gate.pdf"], "a folder above its own");
        assert_eq!(shelf.names(ANA, &text("bo@")), ["photo.HEIC"]);
        assert_eq!(shelf.names(ANA, &Find { kind: Kind::Images, ..Find::default() }), ["photo.HEIC"]);
        assert_eq!(shelf.names(ANA, &Find { kind: Kind::Documents, ..text("a") }), ["List.txt", "North Gate.pdf"]);
        assert_eq!(shelf.names(ANA, &Find { room: Some(plans.clone()), ..text("gate") }), ["North Gate.pdf"]);
        // Only in the rooms they are in.
        assert_eq!(shelf.names(BO, &text("")), ["photo.HEIC", "North Gate.pdf"]);
        assert!(shelf.names(BO, &Find { room: Some(site.clone()), ..Find::default() }).is_empty());
        assert!(shelf.names(CY, &text("")).is_empty());
        drop(shelf.server);
        shelf.server = scratch.open();
    }
    let (found, more) = shelf.server.find_documents(BO, &text("north")).unwrap();
    assert!(!more && found.len() == 1);
    assert_eq!((found[0].room.as_str(), found[0].entry.entry), (plans.as_str(), gates));
    assert_eq!(found[0].path, [(outside, "Outside".to_owned()), (fences, "Fences".to_owned())]);
}

#[test]
fn a_new_version_comes_first_and_what_was_deleted_is_not_found() {
    let scratch = Scratch::new("changes");
    let mut shelf = Shelf::new(&scratch);
    let old = shelf.change(ANA, NewFolder { folder: TOP, name: "Old".into() }).unwrap();
    let gates = shelf.document(ANA, TOP, "Gates.txt", "north gate");
    shelf.document(ANA, TOP, "Doors.txt", "two");
    let file = shelf.upload(BO, &shelf.room.clone(), "both gates");
    shelf.change(BO, NewVersion { entry: gates, seen: 1, file }).unwrap();
    let (found, _) = shelf.server.find_documents(ANA, &text("")).unwrap();
    let first = found[0].entry.document.unwrap();
    assert_eq!((first.version, first.size, found[0].entry.by.as_str(), found.len()), (2, 10, BO, 2));
    // It goes with the folder it is in, and comes back with it.
    shelf.change(ANA, Move { entry: gates, folder: old }).unwrap();
    shelf.change(ANA, Delete { entry: old }).unwrap();
    assert_eq!(shelf.names(ANA, &text("")), ["Doors.txt"]);
    shelf.change(ANA, Restore { entry: old }).unwrap();
    shelf.change(ANA, Delete { entry: gates }).unwrap();
    assert_eq!(shelf.names(ANA, &text("")), ["Doors.txt"]);
    member(&mut shelf.server, &shelf.room.clone(), MemberChange::Remove);
    assert!(shelf.names(BO, &text("")).is_empty());
    let none = DurableServer::open(&scratch.0.join("journal")).unwrap();
    assert_eq!(none.find_documents(ANA, &text("")), Err(LibraryError::NoStorage));
}

#[test]
fn the_pages_together_have_every_document_once() {
    let scratch = Scratch::new("pages");
    let mut shelf = Shelf::new(&scratch);
    let rooms = [shelf.room.clone(), shelf.server.create_room(ANA, "Site").unwrap()];
    for n in 0..60 {
        for room in &rooms {
            shelf.room = room.clone();
            // The two rooms' have the same number and time.
            shelf.now = T0 + 10_000 * (n / 2);
            shelf.document(ANA, TOP, &format!("{n}.txt"), "text");
        }
    }
    let mut ask = Find::default();
    let mut all = Vec::new();
    for size in [50, 50, 20] {
        let (found, more) = shelf.server.find_documents(ANA, &ask).unwrap();
        assert_eq!((found.len(), more), (size, size == 50));
        ask.after = found.last().map(|found| found.spot());
        all.extend(found.into_iter().map(|found| (found.room, found.entry.entry)));
    }
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 120);
    assert_eq!(shelf.server.find_documents(ANA, &ask), Ok((vec![], false)));
}
