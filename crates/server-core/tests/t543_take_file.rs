//! T543: a copy of a file somebody can read, for a message of theirs in another room: who gets one, what it counts, and that
//! it is an upload of theirs like any other.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::library::Change::{Delete, NewDocument};
use crewcraft_proto::library::{Change, TOP, Version};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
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
        let dir = std::env::temp_dir().join(format!("t543-{name}-{}", std::process::id()));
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

    fn versions(&self, entry: u32) -> Vec<Version> {
        self.server.document_versions(BO, &self.room, entry).unwrap()
    }

    fn read(&self, person: &str, file: &[u8; 16]) -> String {
        String::from_utf8(self.server.download(person, file, 0, 100).unwrap()).unwrap()
    }
}

/// Ana's own room, which Bo is not in.
fn site(shelf: &mut Shelf) -> String {
    shelf.server.create_room(ANA, "Site").unwrap()
}

impl Shelf {
    fn file(&self, entry: u32) -> [u8; 16] {
        self.versions(entry)[0].file
    }

    fn take(&mut self, person: &str, room: &str, file: &[u8; 16], name: &str) -> Result<[u8; 16], LibraryError> {
        self.now += 10_000;
        self.server.take_file(person, room, file, name, self.now)
    }
}

#[test]
fn a_document_goes_into_a_message_of_another_room_and_stays_there() {
    let scratch = Scratch::new("message");
    let mut shelf = Shelf::new(&scratch);
    let site = site(&mut shelf);
    let gates = shelf.document(BO, TOP, "Gates.txt", "north gate");
    let source = shelf.file(gates);
    let copy = shelf.take(ANA, &site, &source, "All gates.txt").unwrap();
    assert_ne!(copy, source);
    let cursor = shelf.server.post_files(&site, ANA, "Here", &[copy], shelf.now).unwrap();
    // From there it goes on as well, and what becomes of the document changes nothing.
    let next = shelf.take(ANA, &shelf.room.clone(), &copy, "Again.txt").unwrap();
    shelf.server.post_files(&shelf.room.clone(), ANA, "", &[next], shelf.now).unwrap();
    shelf.change(BO, Delete { entry: gates }).unwrap();
    shelf.server.empty_bins(shelf.now + KEPT_MS).unwrap();
    drop(shelf.server);
    shelf.server = scratch.open();
    assert_eq!(shelf.server.attachments(&site, cursor)[0].name, "All gates.txt");
    assert_eq!((shelf.read(ANA, &copy), shelf.read(BO, &next)), ("north gate".to_owned(), "north gate".to_owned()));
}

#[test]
fn nobody_gets_a_copy_of_what_they_cannot_read_or_for_a_room_they_are_not_in() {
    let scratch = Scratch::new("refused");
    let mut shelf = Shelf::new(&scratch);
    let site = site(&mut shelf);
    let gates = shelf.document(ANA, TOP, "Gates.txt", "north gate");
    let file = shelf.file(gates);
    assert_eq!(shelf.take(BO, &site, &file, "Gates.txt"), Err(LibraryError::NoSuchRoom));
    let own = shelf.server.create_room(CY, "Cy").unwrap();
    assert_eq!(shelf.take(CY, &own, &file, "Gates.txt"), Err(LibraryError::NoSuchFile));
    // What nobody posted yet is no more to be had than what there is not.
    let waiting = shelf.upload(ANA, &shelf.room.clone(), "a draft");
    for (person, file) in [(BO, waiting), (BO, [9; 16]), (ANA, waiting)] {
        assert_eq!(shelf.take(person, &shelf.room.clone(), &file, "Draft.txt"), Err(LibraryError::NoSuchFile));
    }
    assert_eq!(shelf.take(BO, &shelf.room.clone(), &file, "a/b.txt"), Err(LibraryError::BadName));
    let many = (0..1000).find_map(|_| shelf.server.take_file(BO, &shelf.room, &file, "Gates.txt", shelf.now).err());
    assert_eq!(many, Some(LibraryError::RateLimited));
}

#[test]
fn a_copy_counts_for_who_took_it_and_goes_when_no_message_takes_it() {
    let scratch = Scratch::new("counted");
    let mut shelf = Shelf::new(&scratch);
    let gates = shelf.document(ANA, TOP, "Gates.txt", "north gate");
    let (room, file) = (shelf.room.clone(), shelf.file(gates));
    let copy = shelf.take(BO, &room, &file, "Gates.txt").unwrap();
    assert_eq!(shelf.server.storage_used(BO), 10);
    shelf.server.drop_unposted(shelf.now).unwrap();
    shelf.server.drop_unposted(shelf.now + unposted::KEPT_MS + unposted::LOOK_MS).unwrap();
    assert_eq!((shelf.server.storage_used(BO), shelf.server.file(&copy).is_none()), (0, true));
    assert_eq!(shelf.read(BO, &file), "north gate");
    drop(shelf.server);
    shelf.server = scratch.open_with(9);
    assert_eq!(shelf.take(BO, &room, &file, "Gates.txt"), Err(LibraryError::OverQuota));
}
