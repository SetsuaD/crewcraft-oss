//! T645: a room has tabs for a web page, a document of its library and notes. Who may write there changes them, everybody in it
//! sees them, and they are there after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::library::{Change, TOP};
use crewcraft_proto::meeting_notes::{Notes, decode_notes};
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::posting::Posting;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::tabs::{MAX_TABS, Shows, TabAsk, Tabs, Target, decode_tabs};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::{DurableServer, StoredFile};
use crewcraft_server_core::export::{Asked, Span};
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::tabs::TabError;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const GUS: &str = "gus@example.org";
const ALWAYS: Span = Span { from_ms: 0, until_ms: u64::MAX };

struct Staff;

impl People for Staff {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

/// A server that keeps its files in a folder of its own. Ana's room Plans has Bo, who writes there, and Gus, who only reads; Cy
/// is not in it.
struct Place {
    folder: PathBuf,
    server: Option<DurableServer>,
    now: u64,
    room: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.server = None;
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Place {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("t645-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        let mut place = Self { folder, server: None, now: T0, room: String::new() };
        place.open();
        place.room = place.server().create_room(ANA, "Plans").unwrap();
        let room = place.room.clone();
        place.server().add_member(&room, ANA, BO, Role::Member).unwrap();
        place.server().add_member(&room, ANA, GUS, Role::Guest).unwrap();
        place
    }

    fn open(&mut self) {
        self.server = None;
        let store = FileStore::open(&self.folder.join("files")).unwrap();
        self.server = Some(DurableServer::open(&self.folder.join("journal")).unwrap().with_files(store).unwrap());
    }

    /// The server, some time later.
    fn server(&mut self) -> &mut DurableServer {
        self.now += 10_000;
        self.server.as_mut().unwrap()
    }

    fn change(&mut self, person: &str, ask: &TabAsk) -> Result<u64, TabError> {
        let (room, now) = (self.room.clone(), self.now);
        self.server().change_tabs(person, &room, ask, now)
    }

    fn add(&mut self, name: &str, target: Target) -> u32 {
        self.change(ANA, &TabAsk::Add { name: name.into(), target }).unwrap() as u32
    }

    fn library(&mut self, change: &Change) -> u32 {
        let (room, now) = (self.room.clone(), self.now);
        self.server().change_library(ANA, &room, change, now).unwrap()
    }

    /// A document `name` at the top of the library.
    fn document(&mut self, name: &str) -> u32 {
        let (file, bytes) = ([name.len() as u8; 16], name.as_bytes());
        let sha256: [u8; 32] = Sha256::digest(bytes).into();
        let store = FileStore::open(&self.folder.join("files")).unwrap();
        store.start(&file).unwrap();
        store.write(&file, 0, bytes).unwrap();
        store.finish(&file, bytes.len() as u64, &sha256).unwrap();
        let stored = StoredFile { room: self.room.clone(), uploader: ANA.into(), sha256, size: bytes.len() as u64, name: name.into(), image: None };
        self.server().record_file(file, stored).unwrap();
        self.library(&Change::NewDocument { folder: TOP, name: name.into(), file })
    }

    fn seen_by(&mut self, person: &str) -> Result<Tabs, TabError> {
        let room = self.room.clone();
        self.server().tabs(person, &room)
    }

    /// The names, in their order.
    fn names(&mut self) -> Vec<String> {
        self.seen_by(BO).unwrap().tabs.into_iter().map(|tab| tab.name).collect()
    }

    fn notes(&mut self, person: &str, tab: u32) -> Result<Notes, TabError> {
        let room = self.room.clone();
        self.server().tab_notes(person, &room, tab).cloned()
    }

    fn head(&mut self) -> u64 {
        let room = self.room.clone();
        self.server().server().room(&room).unwrap().head()
    }
}

fn page(address: &str) -> Target {
    Target::Page(address.into())
}

fn save(tab: u32, version: u64, text: &str) -> TabAsk {
    TabAsk::Save { tab, version, text: text.into() }
}

#[test]
fn tabs_keep_their_order_and_names_over_a_restart_and_no_number_comes_twice() {
    let mut place = Place::new("order");
    let site = place.add(" Site ", page("example.org/plans"));
    let notes = place.add("To do", Target::Notes);
    let last = place.add("Last", page("http://example.org"));
    place.change(BO, &TabAsk::Rename { tab: notes, name: "Jobs".into() }).unwrap();
    place.change(BO, &TabAsk::Move { tab: last, place: 0 }).unwrap();
    assert_eq!(place.names(), ["Last", "Site", "Jobs"]);
    place.change(BO, &TabAsk::Move { tab: last, place: 200 }).unwrap();
    assert_eq!(place.names(), ["Site", "Jobs", "Last"]);
    place.change(BO, &TabAsk::Remove { tab: last }).unwrap();
    let tabs = place.seen_by(GUS).unwrap();
    assert_eq!(tabs.tabs[0].shows, Shows::Page("https://example.org/plans".into()));
    assert_eq!((tabs.tabs[0].id, tabs.tabs[0].by.as_str()), (site, ANA));
    place.open();
    assert_eq!(place.seen_by(GUS).unwrap(), tabs);
    let new = place.add("New", Target::Notes);
    assert!(new > last, "{new}");
    assert_eq!(place.change(BO, &TabAsk::Remove { tab: last }), Err(TabError::NoSuchTab));
}

#[test]
fn a_line_in_the_room_tells_of_a_change_but_not_of_the_order_or_the_notes() {
    let mut place = Place::new("lines");
    let head = place.head();
    let notes = place.add("Jobs", Target::Notes);
    let other = place.add("Site", page("example.org"));
    place.change(ANA, &TabAsk::Rename { tab: notes, name: "To do".into() }).unwrap();
    assert_eq!(place.head(), head + 3);
    // The name it has already: nothing is recorded, so it counts for nothing either.
    let (room, now) = (place.room.clone(), place.now);
    for _ in 0..200 {
        place.server().change_tabs(ANA, &room, &TabAsk::Rename { tab: notes, name: "To do".into() }, now).unwrap();
    }
    place.change(ANA, &TabAsk::Move { tab: other, place: 0 }).unwrap();
    place.change(ANA, &save(notes, 0, "Paint")).unwrap();
    assert_eq!(place.head(), head + 3);
    place.change(ANA, &TabAsk::Remove { tab: other }).unwrap();
    assert_eq!(place.head(), head + 4);
    place.open();
    assert_eq!(place.head(), head + 4);
}

#[test]
fn a_tab_shows_the_newest_version_of_its_document_and_says_when_it_is_gone() {
    let mut place = Place::new("document");
    let entry = place.document("north.pdf");
    let tab = place.add("North", Target::Document(entry));
    let shown = |place: &mut Place| match place.seen_by(BO).unwrap().tabs.remove(0).shows {
        Shows::Document { entry: of, document } if of == entry => document.map(|document| (document.folder, document.name)),
        other => panic!("{other:?}"),
    };
    assert_eq!(shown(&mut place), Some((TOP, "north.pdf".into())));
    let folder = place.library(&Change::NewFolder { folder: TOP, name: "Old".into() });
    place.library(&Change::Rename { entry, name: "south.pdf".into() });
    place.library(&Change::Move { entry, folder });
    assert_eq!(shown(&mut place), Some((folder, "south.pdf".into())));
    place.library(&Change::Delete { entry });
    assert_eq!(shown(&mut place), None);
    place.open();
    assert_eq!(shown(&mut place), None);
    let again = TabAsk::Add { name: "Again".into(), target: Target::Document(entry) };
    assert_eq!(place.change(ANA, &again), Err(TabError::NoSuchDocument));
    let of_folder = TabAsk::Add { name: "Folder".into(), target: Target::Document(folder) };
    assert_eq!(place.change(ANA, &of_folder), Err(TabError::NoSuchDocument));
    place.change(ANA, &TabAsk::Remove { tab }).unwrap();
}

#[test]
fn notes_are_written_together_and_nobody_loses_words() {
    let mut place = Place::new("notes");
    let tab = place.add("Jobs", Target::Notes);
    assert_eq!(place.notes(GUS, tab).unwrap().version, 0);
    assert_eq!(place.change(ANA, &save(tab, 0, "Paint: blue\n")), Ok(1));
    assert_eq!(place.change(BO, &save(tab, 0, "Mine")), Err(TabError::Conflict));
    assert_eq!(place.change(BO, &save(tab, 1, "Paint: red")), Ok(2));
    assert_eq!(place.change(ANA, &save(tab, 2, "Paint: red")), Ok(2), "the same words are no new version");
    let notes = place.notes(GUS, tab).unwrap();
    assert_eq!((notes.version, notes.by.as_str(), notes.text.as_str()), (2, BO, "Paint: red"));
    place.open();
    assert_eq!(place.notes(GUS, tab), Ok(notes));
    for bad in ["a\u{7}", &"x".repeat(MAX_BODY + 1)] {
        assert_eq!(place.change(ANA, &save(tab, 2, bad)), Err(TabError::BadText));
    }
    let site = place.add("Site", page("example.org"));
    assert_eq!(place.change(ANA, &save(site, 0, "a")), Err(TabError::NoSuchTab));
    assert_eq!(place.notes(ANA, site), Err(TabError::NoSuchTab));
}

#[test]
fn who_writes_in_the_room_changes_its_tabs_and_who_is_not_in_it_learns_nothing() {
    let mut place = Place::new("rights");
    let tab = place.add("Jobs", Target::Notes);
    let all = [TabAsk::Add { name: "a".into(), target: Target::Notes }, TabAsk::Remove { tab }, save(tab, 0, "a")];
    let refused = |place: &mut Place, person: &str, why: TabError| {
        for ask in &all {
            assert_eq!(place.change(person, ask), Err(why), "{person}");
        }
    };
    refused(&mut place, GUS, TabError::NotAllowed);
    refused(&mut place, CY, TabError::NoSuchRoom);
    assert_eq!(place.seen_by(CY), Err(TabError::NoSuchRoom));
    assert_eq!(place.notes(CY, tab), Err(TabError::NoSuchRoom));
    let may = |place: &mut Place| [ANA, BO, GUS].map(|person| place.seen_by(person).unwrap().may_change);
    assert_eq!(may(&mut place), [true, true, false]);
    let (room, now) = (place.room.clone(), place.now);
    place.server().describe_room(ANA, &room, Detail::Posting, Posting::Admins.text(), now).unwrap();
    refused(&mut place, BO, TabError::NotAllowed);
    assert_eq!(may(&mut place), [true, false, false]);
    place.server().describe_room(ANA, &room, Detail::Archived, ARCHIVED, now).unwrap();
    refused(&mut place, ANA, TabError::NotAllowed);
    assert_eq!((may(&mut place), place.names()), ([false; 3], vec!["Jobs".to_owned()]));
}

#[test]
fn what_cannot_be_a_tab_is_refused_and_a_room_has_only_so_many() {
    let mut place = Place::new("refused");
    let add = |name: &str, target| TabAsk::Add { name: name.into(), target };
    for name in [" ", "a\nb"] {
        assert_eq!(place.change(ANA, &add(name, Target::Notes)), Err(TabError::BadName));
    }
    assert_eq!(place.change(ANA, &add("a", page("file:///etc/passwd"))), Err(TabError::BadAddress));
    assert_eq!(place.change(ANA, &add("a", Target::Document(4))), Err(TabError::NoSuchDocument));
    for _ in 0..MAX_TABS {
        place.add("Same name", Target::Notes);
    }
    assert_eq!(place.change(ANA, &add("a", Target::Notes)), Err(TabError::Full));
}

#[test]
fn an_export_has_the_tabs_and_in_that_of_a_person_only_their_words() {
    let mut place = Place::new("export");
    let site = place.add("Site", page("example.org"));
    let jobs = place.add("Jobs", Target::Notes);
    place.change(BO, &save(jobs, 0, "Paint")).unwrap();
    let room = place.room.clone();
    let mut exported = |asked: Asked<'_>| {
        let about = place.server().rooms_to_export(asked).remove(0);
        let tabs = place.server().export_room(about, asked, ALWAYS).map(|room| room.tabs).unwrap_or_default();
        tabs.into_iter().map(|tab| (tab.name, tab.page, tab.notes.map(|notes| notes.text))).collect::<Vec<_>>()
    };
    let site_row = ("Site".to_owned(), Some("https://example.org".to_owned()), None);
    let jobs_row = |words: Option<&str>| ("Jobs".to_owned(), None, words.map(str::to_owned));
    assert_eq!(exported(Asked::Room(&room)), [site_row.clone(), jobs_row(Some("Paint"))]);
    assert_eq!(exported(Asked::Person(ANA)), [site_row, jobs_row(None)]);
    assert_eq!(exported(Asked::Person(BO)), [jobs_row(Some("Paint"))]);
    assert!(place.server().wrote_something(BO) && !place.server().wrote_something(GUS));
    place.change(ANA, &TabAsk::Remove { tab: site }).unwrap();
}

struct Wire(Connection, Decoder);

impl Wire {
    fn new(server: &mut DurableServer, connection: Connection, features: u64) -> Self {
        let mut wire = Self(connection, Decoder::new());
        // A service agrees on nothing.
        let _ = wire.ask(server, &Request::MoreFeatures { features });
        wire
    }

    /// What the server answers, and the frame after it.
    fn ask(&mut self, server: &mut DurableServer, request: &Request) -> (Result<u64, u16>, Option<Vec<u8>>) {
        let bytes = encode(&encode_request(7, request).unwrap()).unwrap();
        let answered = self.0.receive_durable_with(server, &Staff, &bytes, T0).unwrap();
        self.1.push(&answered);
        let (_, response) = decode_response(&self.1.next_frame().unwrap().unwrap()).unwrap();
        let answer = match response {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(code),
        };
        (answer, self.1.next_frame().unwrap())
    }
}

#[test]
fn an_app_asks_about_tabs_only_when_it_knows_them_and_a_service_never() {
    let mut place = Place::new("wire");
    let tab = place.add("Jobs", Target::Notes);
    let room = place.room.clone();
    let server = place.server();
    let of = |ask| Request::Tabs { room: room.clone(), ask };
    let mut ana = Wire::new(server, Connection::with_features(ANA, FEATURE_MORE), more::ALL);
    let (Ok(1), Some(listed)) = ana.ask(server, &of(TabAsk::List)) else { panic!() };
    let (7, tabs) = decode_tabs(&listed).unwrap() else { panic!() };
    assert!(tabs.may_change && tabs.tabs[0].id == tab);
    let read = |known| of(TabAsk::Read { tab, known });
    assert_eq!(ana.ask(server, &read(0)), (Ok(0), None));
    assert_eq!(ana.ask(server, &of(save(tab, 0, "Paint"))), (Ok(1), None));
    let (Ok(1), Some(notes)) = ana.ask(server, &read(0)) else { panic!() };
    assert_eq!(decode_notes(&notes).map(|(id, notes)| (id, notes.text)), Ok((7, "Paint".to_owned())));
    assert_eq!(ana.ask(server, &read(1)), (Ok(1), None), "nothing new");
    assert_eq!(ana.ask(server, &of(save(tab, 0, "Mine"))), (Err(13), None));
    let old = Wire::new(server, Connection::with_features(ANA, FEATURE_MORE), more::ALL & !more::TABS);
    let service = Wire::new(server, Connection::with_features("service:helper", FEATURE_MORE).for_service(), more::ALL);
    for mut wire in [old, service] {
        for ask in [TabAsk::List, save(tab, 1, "a"), TabAsk::Remove { tab }] {
            assert!(matches!(wire.ask(server, &of(ask)), (Err(_), None)));
        }
    }
}
