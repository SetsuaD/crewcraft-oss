//! T641: a picture somebody can read becomes a sticker that everybody can see and put in a message, is there after a restart
//! and when its message is gone, and its bytes go when nothing has them any more.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::stickers::{Kind, MAX_EACH, MAX_STICKER, Sticker, StickerAsk, decode_stickers};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::{DEFAULT_QUOTA, DownloadError, DurableServer, StoredFile};
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::stickers::StickerError;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const MO: &str = "mo@example.org";

/// Everybody has an account, and Mo is a moderator.
struct Staff;

impl People for Staff {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn moderates(&self, email: &str) -> bool {
        email == MO
    }
}

/// A server that keeps its files in a folder of its own. Ana is alone in the room Plans, Bo in the room Yard.
struct Place {
    folder: PathBuf,
    server: Option<DurableServer>,
    now: u64,
    files: u8,
    plans: String,
    yard: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.server = None;
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The start of a GIF file of 40 by 30 pixels, with `rest` to tell one from another.
fn gif(rest: &[u8]) -> Vec<u8> {
    [b"GIF89a\x28\0\x1e\0", rest].concat()
}

impl Place {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("t641-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        let mut place = Self { folder, server: None, now: T0, files: 0, plans: String::new(), yard: String::new() };
        place.open();
        place.plans = place.server().create_room(ANA, "Plans").unwrap();
        place.yard = place.server().create_room(BO, "Yard").unwrap();
        place
    }

    fn open(&mut self) {
        self.server = None;
        self.server = Some(DurableServer::open(&self.folder.join("journal")).unwrap().with_files(self.store()).unwrap());
    }

    fn store(&self) -> FileStore {
        FileStore::open(&self.folder.join("files")).unwrap()
    }

    fn holds(&self, bytes: &[u8]) -> bool {
        self.store().contains(&sha(bytes))
    }

    /// The server, some time later.
    fn server(&mut self) -> &mut DurableServer {
        self.now += 10_000;
        self.server.as_mut().unwrap()
    }

    /// `bytes` as an upload of `person` in `room` that no message has yet.
    fn upload(&mut self, person: &str, room: &str, bytes: &[u8]) -> [u8; 16] {
        self.files += 1;
        let mut file = [7; 16];
        file[0] = self.files;
        let store = self.store();
        store.start(&file).unwrap();
        store.write(&file, 0, bytes).unwrap();
        store.finish(&file, bytes.len() as u64, &sha(bytes)).unwrap();
        let (size, image) = (bytes.len() as u64, store.image_size(&sha(bytes)));
        let stored = StoredFile { room: room.into(), uploader: person.into(), sha256: sha(bytes), size, name: "party.gif".into(), image };
        self.server().record_file(file, stored).unwrap();
        file
    }

    /// Ana's message in Plans with `bytes`, and its file.
    fn posted(&mut self, bytes: &[u8]) -> (u64, [u8; 16]) {
        let (plans, now) = (self.plans.clone(), self.now);
        let file = self.upload(ANA, &plans, bytes);
        (self.server().post_files(&plans, ANA, "", &[file], now).unwrap(), file)
    }

    fn add(&mut self, person: &str, file: &[u8; 16], name: &str) -> Result<(), StickerError> {
        let now = self.now;
        self.server().add_sticker(person, file, name, now)
    }

    fn remove(&mut self, person: &str, file: &[u8; 16]) -> Result<(), StickerError> {
        let now = self.now;
        self.server().remove_sticker(person, file, &Staff, now)
    }

    fn seen_by(&mut self, person: &str) -> Vec<Sticker> {
        self.server().stickers(person, &Staff)
    }

    fn read(&mut self, person: &str, file: &[u8; 16]) -> Result<Vec<u8>, DownloadError> {
        self.server().download(person, file, 0, 1000)
    }
}

#[test]
fn everybody_sees_a_sticker_and_puts_it_in_a_message_of_a_room_its_picture_was_not_in() {
    let mut place = Place::new("shared");
    let party = gif(b"party");
    let (_, file) = place.posted(&party);
    place.add(ANA, &file, "  Party ").unwrap();
    let seen = place.seen_by(BO);
    let expected = Sticker {
        file: seen[0].file,
        name: "Party".into(),
        kind: Kind::Gif,
        by: ANA.into(),
        size: party.len() as u32,
        width: 40,
        height: 30,
        may_remove: false,
    };
    assert_eq!(seen, [expected]);
    assert_eq!(seen[0].file_name(), "Party.gif");
    assert_ne!(seen[0].file, file, "what else was in that room stays there");
    assert_eq!(place.read(BO, &file), Err(DownloadError::NotFound));
    assert_eq!(place.read(BO, &seen[0].file), Ok(party.clone()));

    let (yard, now) = (place.yard.clone(), place.now);
    let copy = place.server().take_file(BO, &yard, &seen[0].file, "Party.gif", now).unwrap();
    let cursor = place.server().post_files(&yard, BO, "", &[copy], now).unwrap();
    let files = place.server().attachments(&yard, cursor);
    assert_eq!((files[0].name.as_str(), files[0].image), ("Party.gif", Some((40, 30))));
    // The one in the message is a file of its own.
    place.remove(ANA, &seen[0].file).unwrap();
    assert_eq!(place.read(BO, &copy), Ok(party));
    assert_eq!(place.read(BO, &seen[0].file), Err(DownloadError::NotFound));
}

#[test]
fn a_sticker_stays_without_its_message_and_after_a_restart_and_its_bytes_go_with_it() {
    let mut place = Place::new("kept");
    let party = gif(b"party");
    let plans = place.plans.clone();
    let (_, posted) = place.posted(&party);
    place.add(ANA, &posted, "Party").unwrap();
    // The same bytes as an upload that is given up.
    place.upload(ANA, &plans, &party);
    let later = place.now + 8 * 86_400_000;
    place.server().drop_unposted(T0).unwrap();
    assert_eq!(place.server().drop_unposted(later), Ok(1));
    let stickers = place.seen_by(ANA);
    place.open();
    assert_eq!(place.seen_by(ANA), stickers);
    assert!(place.server().needed_hashes().contains(&sha(&party)), "a backup takes it along");
    place.remove(ANA, &stickers[0].file).unwrap();
    assert!(place.holds(&party), "the message has it");
    assert_eq!(place.read(ANA, &posted), Ok(party));
    place.open();
    assert_eq!(place.seen_by(ANA), []);
}

#[test]
fn bytes_only_a_sticker_has_are_kept_for_it_and_gone_after_it() {
    let mut place = Place::new("bytes");
    let party = gif(b"party");
    let (plans, now) = (place.plans.clone(), place.now);
    let file = place.upload(ANA, &plans, &party);
    let folder = crewcraft_proto::library::Change::NewDocument { folder: crewcraft_proto::library::TOP, name: "party.gif".into(), file };
    let entry = place.server().change_library(ANA, &plans, &folder, now).unwrap();
    place.add(ANA, &file, "Party").unwrap();
    // The document is deleted and its bin emptied, so that the sticker alone has the bytes.
    let now = place.now;
    place.server().change_library(ANA, &plans, &crewcraft_proto::library::Change::Delete { entry }, now).unwrap();
    assert_eq!(place.server().empty_bins(now + 40 * 86_400_000), Ok(1));
    assert!(place.server().file(&file).is_none() && place.holds(&party));
    place.open();
    assert!(place.holds(&party), "a start that sweeps the files leaves it");
    assert!(place.server().needed_hashes().contains(&sha(&party)), "a backup takes it along");
    let sticker = place.seen_by(BO)[0].file;
    assert_eq!(place.read(BO, &sticker), Ok(party.clone()));
    place.remove(ANA, &sticker).unwrap();
    assert!(!place.holds(&party));
}

#[test]
fn who_added_it_and_a_moderator_take_a_sticker_away_and_nobody_else() {
    let mut place = Place::new("remove");
    let (_, one) = place.posted(&gif(b"one"));
    let (_, two) = place.posted(&gif(b"two"));
    place.add(ANA, &one, "one").unwrap();
    place.add(ANA, &two, "Two").unwrap();
    let may = |stickers: Vec<Sticker>| stickers.iter().map(|sticker| sticker.may_remove).collect::<Vec<_>>();
    for (person, all) in [(ANA, true), (BO, false), (MO, true)] {
        assert_eq!(may(place.seen_by(person)), [all, all], "{person}");
    }
    let stickers = place.seen_by(ANA);
    assert_eq!([&stickers[0].name, &stickers[1].name], ["one", "Two"], "by name, whatever the case");
    let files: Vec<_> = stickers.iter().map(|sticker| sticker.file).collect();
    assert_eq!(place.remove(BO, &files[0]), Err(StickerError::NotAllowed));
    assert_eq!(place.remove(MO, &files[0]), Ok(()));
    assert_eq!(place.remove(MO, &files[0]), Err(StickerError::NotFound));
    assert_eq!(place.remove(ANA, &files[1]), Ok(()));
    assert_eq!(place.seen_by(BO), []);
}

#[test]
fn what_is_no_picture_or_not_theirs_or_there_already_becomes_no_sticker() {
    let mut place = Place::new("refused");
    let plans = place.plans.clone();
    let (_, picture) = place.posted(&gif(b"party"));
    assert_eq!(place.add(BO, &picture, "Party"), Err(StickerError::NotFound), "Bo cannot read it");
    let waiting = place.upload(ANA, &plans, &gif(b"waiting"));
    assert_eq!(place.add(ANA, &waiting, "Party"), Err(StickerError::NotFound), "it is in no message");
    let (_, text) = place.posted(b"plain words");
    let (_, large) = place.posted(&gif(&vec![0; MAX_STICKER as usize]));
    for file in [text, large] {
        assert_eq!(place.add(ANA, &file, "Party"), Err(StickerError::BadPicture));
    }
    assert_eq!(place.add(ANA, &picture, "a/b"), Err(StickerError::BadName));
    assert_eq!(place.add(ANA, &picture, "Party"), Ok(()));
    let (_, other) = place.posted(&gif(b"other"));
    assert_eq!(place.add(ANA, &other, "PARTY"), Err(StickerError::NameTaken));
    assert_eq!(place.add(ANA, &picture, "Again"), Err(StickerError::Same));
    for number in 1..MAX_EACH {
        let (_, file) = place.posted(&gif(&number.to_be_bytes()));
        place.add(ANA, &file, &format!("n{number}")).unwrap();
    }
    assert_eq!(place.add(ANA, &other, "One more"), Err(StickerError::Full));
    assert_eq!(place.seen_by(ANA).len(), MAX_EACH);
}

#[test]
fn a_sticker_counts_for_who_puts_it_in_a_message_and_not_for_who_added_it() {
    let mut place = Place::new("counted");
    let party = gif(b"party");
    let (_, file) = place.posted(&party);
    let before = place.server().storage_used(ANA);
    place.add(ANA, &file, "Party").unwrap();
    assert_eq!(place.server().storage_used(ANA), before);
    let sticker = place.seen_by(BO)[0].file;
    let (yard, now) = (place.yard.clone(), place.now);
    place.server().take_file(BO, &yard, &sticker, "Party.gif", now).unwrap();
    assert_eq!(place.server().storage_used(BO), party.len() as u64);
    let full = StoredFile { room: yard.clone(), uploader: BO.into(), sha256: [1; 32], size: DEFAULT_QUOTA, name: "a".into(), image: None };
    place.server().record_file([200; 16], full).unwrap();
    let now = place.now;
    assert!(place.server().take_file(BO, &yard, &sticker, "Party.gif", now).is_err(), "Bo's storage is full");
}

struct Wire(Connection, Decoder);

impl Wire {
    fn new(server: &mut DurableServer, connection: Connection, features: u64) -> Self {
        let mut wire = Self(connection, Decoder::new());
        // A service agrees on nothing.
        assert_eq!(wire.ask(server, &Request::MoreFeatures { features }).1, None);
        wire
    }

    fn ask(&mut self, server: &mut DurableServer, request: &Request) -> (Result<u64, u16>, Option<Vec<Sticker>>) {
        let bytes = encode(&encode_request(7, request).unwrap()).unwrap();
        let answered = self.0.receive_durable_with(server, &Staff, &bytes, T0).unwrap();
        self.1.push(&answered);
        let (_, response) = decode_response(&self.1.next_frame().unwrap().unwrap()).unwrap();
        let follows = self.1.next_frame().unwrap().map(|frame| decode_stickers(&frame).unwrap());
        assert!(follows.as_ref().is_none_or(|(id, _)| *id == 7));
        let answer = match response {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(code),
        };
        (answer, follows.map(|(_, stickers)| stickers))
    }
}

#[test]
fn an_app_asks_for_the_stickers_only_when_it_knows_them_and_a_service_never() {
    let mut place = Place::new("wire");
    let (_, file) = place.posted(&gif(b"party"));
    let server = place.server();
    let list = Request::Stickers(StickerAsk::List);
    let add = |name: &str| Request::Stickers(StickerAsk::Add { file, name: name.into() });
    let mut ana = Wire::new(server, Connection::with_features(ANA, FEATURE_MORE), more::ALL);
    assert_eq!(ana.ask(server, &list), (Ok(0), Some(Vec::new())));
    assert_eq!(ana.ask(server, &add("?")), (Err(21), None));
    assert_eq!(ana.ask(server, &add("Party")), (Ok(0), None));
    let (Ok(1), Some(stickers)) = ana.ask(server, &list) else { panic!() };
    assert!(stickers[0].may_remove);
    let remove = Request::Stickers(StickerAsk::Remove { file: stickers[0].file });
    let old = Wire::new(server, Connection::with_features(ANA, FEATURE_MORE), more::ALL & !more::STICKERS);
    let service = Wire::new(server, Connection::with_features("service:helper", FEATURE_MORE).for_service(), more::ALL);
    for mut wire in [old, service] {
        for request in [list.clone(), add("Again"), remove.clone()] {
            assert!(matches!(wire.ask(server, &request), (Err(_), None)));
        }
    }
    let mut bo = Wire::new(server, Connection::with_features(BO, FEATURE_MORE), more::ALL);
    assert_eq!(bo.ask(server, &remove), (Err(3), None));
    assert_eq!(ana.ask(server, &remove), (Ok(0), None));
}
