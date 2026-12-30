//! T544: links to one document of a library, for people who are not in its room: what they open and save, when they end, who
//! makes them, and what is kept of it.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::library::Change::{Delete, NewDocument, Restore};
use crewcraft_proto::library::{Change, TOP, Version};
use crewcraft_proto::library_shares::{Link, MAX_LINKS, ShareId, Shared};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_server_core::durable::{DurableServer, Moderation};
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

/// Ana, Bo and Cy have accounts. Cy is not in the room.
struct Everyone;

/// The same without Ana: she left.
struct WithoutAna;

impl People for WithoutAna {
    fn includes(&self, email: &str) -> bool {
        [BO, CY].contains(&email)
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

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
        let dir = std::env::temp_dir().join(format!("t544-{name}-{}", std::process::id()));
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

const DAY: u64 = 24 * 60 * 60 * 1000;

impl Shelf {
    fn link(&mut self, person: &str, entry: u32, may_save: bool, days: u8) -> Result<ShareId, LibraryError> {
        self.now += 10_000;
        self.server.make_share(person, &self.room.clone(), entry, may_save, days, self.now)
    }

    fn open(&mut self, person: &str, share: &ShareId) -> Result<Shared, LibraryError> {
        self.now += 10_000;
        self.server.open_share(&Everyone, person, share, self.now)
    }

    fn end(&mut self, person: &str, share: &ShareId) -> Result<(), LibraryError> {
        self.now += 10_000;
        self.server.end_share(person, &self.room.clone(), share, self.now)
    }

    fn save(&mut self, person: &str, share: &ShareId, seen: u16, file: &[u8; 16]) -> Result<u16, LibraryError> {
        self.now += 10_000;
        self.server.save_share(&Everyone, person, share, seen, file, self.now)
    }

    fn links(&self, entry: u32) -> Vec<Link> {
        self.server.shares_of(&Everyone, BO, &self.room, entry, self.now).unwrap()
    }

    /// What a link lets `person` read of this file; `None` when none does.
    fn by_link(&self, person: &str, file: &[u8; 16]) -> Option<String> {
        let read = self.server.download_shared(&Everyone, person, file, 0, 100, self.now)?;
        Some(String::from_utf8(read.unwrap()).unwrap())
    }
}

#[test]
fn who_opened_a_link_reads_the_newest_version_and_nothing_else() {
    let scratch = Scratch::new("reads");
    let mut shelf = Shelf::new(&scratch);
    let gates = shelf.document(ANA, TOP, "Gates.txt", "north gate");
    let other = shelf.document(ANA, TOP, "Pay.txt", "secret");
    let (first, pay) = (shelf.versions(gates)[0].file, shelf.versions(other)[0].file);
    let share = shelf.link(ANA, gates, false, 7).unwrap();
    assert_eq!(shelf.by_link(CY, &first), None, "not opened yet");
    let shared = shelf.open(CY, &share).unwrap();
    assert_eq!((shared.name.as_str(), shared.document.version, shared.document.file), ("Gates.txt", 1, first));
    assert_eq!((shared.shared_by.as_str(), shared.may_save, shared.until_ms), (ANA, false, shelf.now - 10_000 + 7 * DAY));
    assert_eq!(shelf.by_link(CY, &first).as_deref(), Some("north gate"));
    assert_eq!((shelf.by_link(CY, &pay), shelf.by_link("dee@example.org", &first)), (None, None));
    assert!(shelf.server.library_page(CY, &shelf.room, crewcraft_proto::library::Where::Folder(TOP), None).is_err());
    let now = shelf.upload(BO, &shelf.room.clone(), "south gate");
    shelf.change(BO, Change::NewVersion { entry: gates, seen: 1, file: now }).unwrap();
    assert_eq!((shelf.by_link(CY, &first), shelf.by_link(CY, &now).as_deref()), (None, Some("south gate")));

    // Bo is in the room and needs no link: that he opened it is not kept. When Cy did is, the first time.
    let when = shelf.links(gates)[0].opened.clone();
    shelf.open(BO, &share).unwrap();
    shelf.open(CY, &share).unwrap();
    assert!(when.len() == 1 && when[0].0 == CY && shelf.links(gates)[0].opened == when);
    let links = shelf.links(gates);
    drop(shelf.server);
    shelf.server = scratch.open();
    assert_eq!(shelf.links(gates), links);
    assert_eq!(shelf.by_link(CY, &now).as_deref(), Some("south gate"));
    assert!(shelf.links(other).is_empty());
}

#[test]
fn a_link_ends_with_its_date_its_document_its_maker_and_when_somebody_ends_it() {
    let scratch = Scratch::new("ends");
    let mut shelf = Shelf::new(&scratch);
    let gates = shelf.document(BO, TOP, "Gates.txt", "north gate");
    let file = shelf.versions(gates)[0].file;
    let gone = Err(LibraryError::NoSuchFile);

    let share = shelf.link(BO, gates, false, 1).unwrap();
    shelf.open(CY, &share).unwrap();
    shelf.change(BO, Delete { entry: gates }).unwrap();
    assert_eq!((shelf.open(CY, &share), shelf.by_link(CY, &file)), (gone, None));
    shelf.change(BO, Restore { entry: gates }).unwrap();
    assert!(shelf.open(CY, &share).is_ok());

    let room = shelf.room.clone();
    let before = shelf.now;
    shelf.now += DAY;
    assert_eq!((shelf.open(CY, &share), shelf.by_link(CY, &file)), (Err(LibraryError::NoSuchFile), None));
    assert!(shelf.links(gates).is_empty());
    shelf.now = before;
    assert!(shelf.open(CY, &share).is_ok());

    // Whoever may change the library ends anybody's; whoever is not in the room, nobody's.
    assert_eq!(shelf.end(CY, &share), Err(LibraryError::NoSuchRoom));
    shelf.end(ANA, &share).unwrap();
    assert_eq!((shelf.open(CY, &share), shelf.end(ANA, &share)), (Err(LibraryError::NoSuchFile), Err(LibraryError::NoSuchFile)));

    let anas = shelf.link(ANA, gates, false, 7).unwrap();
    assert!(shelf.open(CY, &anas).is_ok());
    assert_eq!(shelf.server.open_share(&WithoutAna, CY, &anas, shelf.now + 10_000), Err(LibraryError::NoSuchFile));
    assert!(shelf.server.download_shared(&WithoutAna, CY, &file, 0, 100, shelf.now).is_none());
    assert!(shelf.server.shares_of(&WithoutAna, BO, &room, gates, shelf.now).unwrap().is_empty());

    let bos = shelf.link(BO, gates, false, 7).unwrap();
    shelf.open(CY, &bos).unwrap();
    shelf.end(ANA, &anas).unwrap();
    member(&mut shelf.server, &room, MemberChange::Remove);
    assert_eq!((shelf.open(CY, &bos), shelf.by_link(CY, &file)), (Err(LibraryError::NoSuchFile), None));
    drop(shelf.server);
    shelf.server = scratch.open();
    assert_eq!(shelf.open(CY, &bos), Err(LibraryError::NoSuchFile));

    // A document that left the bin for good takes its links with it.
    member(&mut shelf.server, &room, MemberChange::Add);
    assert!(shelf.open(CY, &bos).is_ok());
    shelf.change(BO, Delete { entry: gates }).unwrap();
    shelf.server.empty_bins(shelf.now + KEPT_MS).unwrap();
    assert_eq!(shelf.end(ANA, &bos), Err(LibraryError::NoSuchFile));
}

#[test]
fn a_link_that_allows_it_saves_new_versions() {
    let scratch = Scratch::new("saves");
    let mut shelf = Shelf::new(&scratch);
    let cys = shelf.server.create_room(CY, "Cy").unwrap();
    let gates = shelf.document(BO, TOP, "Gates.txt", "north gate");
    let (reads, saves) = (shelf.link(BO, gates, false, 7).unwrap(), shelf.link(BO, gates, true, 7).unwrap());
    let file = shelf.upload(CY, &cys, "south gate");
    assert_eq!(shelf.save(CY, &saves, 1, &file), Err(LibraryError::NoSuchFile), "not opened yet");
    shelf.open(CY, &reads).unwrap();
    assert_eq!(shelf.save(CY, &reads, 1, &file), Err(LibraryError::NotAllowed));
    assert!(shelf.open(CY, &saves).unwrap().may_save);
    let used = shelf.server.storage_used(CY);
    assert_eq!(shelf.save(CY, &saves, 1, &file), Ok(2));
    assert_eq!(shelf.server.storage_used(CY), used, "counted once");
    let last = shelf.versions(gates)[0].clone();
    assert_eq!((last.number, last.by.as_str(), shelf.read(ANA, &last.file).as_str()), (2, CY, "south gate"));
    // Not over somebody else's work, and not somebody else's upload.
    let next = shelf.upload(CY, &cys, "both gates");
    assert_eq!(shelf.save(CY, &saves, 1, &next), Err(LibraryError::Changed));
    let bos = shelf.upload(BO, &shelf.room.clone(), "a draft");
    assert_eq!(shelf.save(CY, &saves, 2, &bos), Err(LibraryError::NoSuchFile));
    // What Cy posted at home stays there, and a copy of it goes into the library.
    shelf.server.post_files(&cys, CY, "", &[next], shelf.now).unwrap();
    assert_eq!(shelf.save(CY, &saves, 2, &next), Ok(3));
    assert_ne!(shelf.versions(gates)[0].file, next);

    // Once Bo may not change the library, neither does his link.
    let room = shelf.room.clone();
    shelf.server.describe_room(ANA, &room, crewcraft_proto::room_details::Detail::Archived, "yes", shelf.now).unwrap();
    let again = shelf.upload(CY, &cys, "no gate");
    assert!(!shelf.open(CY, &saves).unwrap().may_save);
    assert_eq!(shelf.save(CY, &saves, 3, &again), Err(LibraryError::NotAllowed));
    assert_eq!(shelf.link(BO, gates, false, 7), Err(LibraryError::NotAllowed));
    // Nor can anybody end somebody else's now, but Bo ends his own.
    assert_eq!((shelf.end(ANA, &saves), shelf.end(BO, &saves)), (Err(LibraryError::NotAllowed), Ok(())));
    drop(shelf.server);
    shelf.server = scratch.open();
    assert_eq!(shelf.versions(gates).len(), 3);
    shelf.server.drop_unposted(shelf.now + unposted::KEPT_MS + unposted::LOOK_MS).unwrap();
    assert_eq!(shelf.read(ANA, &last.file), "south gate");
}

#[test]
fn links_are_made_by_who_may_change_the_library_and_not_too_many() {
    let scratch = Scratch::new("made");
    let mut shelf = Shelf::new(&scratch);
    let gates = shelf.document(BO, TOP, "Gates.txt", "north gate");
    let folder = shelf.change(BO, Change::NewFolder { folder: TOP, name: "Plans".into() }).unwrap();
    assert_eq!(shelf.link(CY, gates, false, 7), Err(LibraryError::NoSuchRoom));
    assert_eq!((shelf.link(BO, folder, false, 7), shelf.link(BO, 99, false, 7)), (Err(LibraryError::NoSuchEntry), Err(LibraryError::NoSuchEntry)));
    let short = shelf.link(BO, gates, false, 1).unwrap();
    let mut made: Vec<ShareId> = (1..MAX_LINKS).map(|_| shelf.link(BO, gates, false, 7).unwrap()).collect();
    assert_eq!(shelf.link(BO, gates, false, 7), Err(LibraryError::Full));
    assert_eq!(shelf.links(gates).len(), MAX_LINKS);
    // One that ended by itself makes place for another.
    shelf.now += DAY;
    made.push(shelf.link(BO, gates, false, 7).unwrap());
    made.reverse();
    assert_eq!(shelf.links(gates).iter().map(|link| link.share).collect::<Vec<_>>(), made);
    assert!(!made.contains(&short));
    assert_eq!(shelf.server.shares_of(&Everyone, CY, &shelf.room, gates, shelf.now), Err(LibraryError::NoSuchRoom));
}

#[test]
fn the_audit_log_hears_of_every_link() {
    let scratch = Scratch::new("audit");
    let mut shelf = Shelf::new(&scratch);
    let cys = shelf.server.create_room(CY, "Cy").unwrap();
    let gates = shelf.document(ANA, TOP, "Gates.txt", "north gate");
    let file = shelf.upload(CY, &cys, "south gate");
    shelf.server.take_moderated();
    let share = shelf.link(BO, gates, true, 7).unwrap();
    shelf.open(CY, &share).unwrap();
    shelf.open(CY, &share).unwrap();
    shelf.save(CY, &share, 1, &file).unwrap();
    shelf.end(ANA, &share).unwrap();
    let heard = shelf.server.take_moderated();
    assert!(heard.iter().all(|one| one.room == shelf.room && one.target == u64::from(gates) && one.author == BO));
    let what: Vec<Moderation> = heard.iter().map(|one| one.what).collect();
    assert_eq!(what, [Moderation::MadeLink, Moderation::OpenedLink, Moderation::SavedByLink, Moderation::EndedLink]);
}
