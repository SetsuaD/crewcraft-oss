//! T561: a person's picture is seen by everybody, is there after a restart and in a backup's list of files, and its bytes go when
//! nothing has them any more. Only an app that knows pictures can ask, and a service cannot.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::pictures::{MAX_PICTURE, MAX_SIDE, PictureAnswer, PictureAsk, decode_picture};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::{DurableServer, StoredFile};
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::pictures::PictureError;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Staff(&'static [&'static str]);

impl People for Staff {
    fn includes(&self, email: &str) -> bool {
        self.0.contains(&email)
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

const ALL: Staff = Staff(&[ANA, BO]);

/// A server that keeps its files in a folder of its own.
struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t561-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> DurableServer {
        DurableServer::open(&self.0.join("journal")).unwrap().with_files(self.store()).unwrap()
    }

    fn store(&self) -> FileStore {
        FileStore::open(&self.0.join("files")).unwrap()
    }

    fn holds(&self, bytes: &[u8]) -> bool {
        self.store().contains(&sha(bytes))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The start of a PNG file `side` pixels wide, with `rest` to tell one from another.
fn png(side: u32, rest: &[u8]) -> Vec<u8> {
    [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", &side.to_be_bytes()[..], &side.to_be_bytes(), &[8, 2, 0, 0, 0], rest].concat()
}

#[test]
fn a_picture_is_there_until_another_or_none_is_given_also_after_a_restart() {
    let place = Place::new("kept");
    let (first, second) = (png(256, b"first"), png(256, b"second"));
    let mut server = place.open();
    assert_eq!(server.pictures(&ALL), []);
    server.give_picture(ANA, &first, T0).unwrap();
    server.give_picture(BO, &first, T0).unwrap();
    let before = server.pictures(&ALL);
    assert_eq!(before.iter().map(|(person, _)| person.as_str()).collect::<Vec<_>>(), [ANA, BO]);
    server.give_picture(ANA, &second, T0).unwrap();
    assert!(place.holds(&first), "Bo still has it");
    let after = server.pictures(&ALL);
    assert_ne!(after[0], before[0], "an app can tell that it is another one");
    assert_eq!(after[1], before[1]);
    server.give_picture(BO, &[], T0).unwrap();
    assert!(!place.holds(&first), "nobody has it now");
    assert_eq!(server.picture(BO, &ALL), None);
    drop(server);

    let mut server = place.open();
    assert_eq!(server.pictures(&ALL), [after[0].clone()]);
    assert_eq!(server.picture(ANA, &ALL), Some(second.clone()));
    assert_eq!(server.needed_hashes(), [sha(&second)].into(), "a backup takes it along");
    // Someone who cannot use the server any more is shown to nobody.
    assert_eq!((server.pictures(&Staff(&[BO])), server.picture(ANA, &Staff(&[BO]))), (vec![], None));
    assert_eq!((server.drop_picture(ANA), server.drop_picture(ANA)), (Ok(true), Ok(false)));
    assert!(!place.holds(&second));
}

#[test]
fn a_picture_and_a_file_with_the_same_bytes_do_not_take_them_from_each_other() {
    let place = Place::new("shared");
    let bytes = png(100, b"both");
    let mut server = place.open();
    let room = server.create_room(ANA, "Plans").unwrap();
    server.give_picture(ANA, &bytes, T0).unwrap();
    let file = StoredFile { room, uploader: ANA.into(), sha256: sha(&bytes), size: bytes.len() as u64, name: "a.png".into(), image: None };
    server.record_file([1; 16], file.clone()).unwrap();
    server.give_picture(ANA, &[], T0).unwrap();
    assert!(place.holds(&bytes), "the file has them");
    server.give_picture(ANA, &bytes, T0).unwrap();
    // No message takes the file, so it goes after a week.
    server.drop_unposted(T0).unwrap();
    assert_eq!(server.drop_unposted(T0 + 8 * 86_400_000), Ok(1));
    assert!(server.file(&[1; 16]).is_none() && place.holds(&bytes), "the picture has them");
}

#[test]
fn only_a_small_png_or_jpeg_file_is_taken_and_not_too_many_at_once() {
    let place = Place::new("refused");
    let mut server = place.open();
    let large = png(64, &vec![0; MAX_PICTURE]);
    for bad in [b"<svg>".to_vec(), b"GIF89a\x40\0\x40\0".to_vec(), png(MAX_SIDE + 1, b""), png(0, b""), large] {
        assert_eq!(server.give_picture(ANA, &bad, T0), Err(PictureError::BadPicture));
    }
    assert_eq!(server.pictures(&ALL), []);
    let given = (0..100u8).map(|number| server.give_picture(ANA, &png(64, &[number]), T0)).take_while(Result::is_ok).count();
    assert!((1..100).contains(&given));
    // What is so already costs nothing, also now.
    server.give_picture(ANA, &png(64, &[given as u8 - 1]), T0).unwrap();
    let mut without = DurableServer::open(&place.0.join("other")).unwrap();
    assert_eq!(without.give_picture(ANA, &png(64, b""), T0), Err(PictureError::NoStorage));
}

struct Wire(Connection, Decoder);

impl Wire {
    fn ask(&mut self, server: &mut DurableServer, request: &Request) -> (Response, Option<PictureAnswer>) {
        let bytes = encode(&encode_request(7, request).unwrap()).unwrap();
        let answered = self.0.receive_durable_with(server, &ALL, &bytes, T0).unwrap();
        self.1.push(&answered);
        let (id, response) = decode_response(&self.1.next_frame().unwrap().unwrap()).unwrap();
        let follows = self.1.next_frame().unwrap().map(|frame| decode_picture(&frame).unwrap());
        assert!(id == 7 && follows.as_ref().is_none_or(|(id, _)| *id == 7));
        (response, follows.map(|(_, answer)| answer))
    }
}

#[test]
fn an_app_is_told_of_a_list_only_when_it_is_another_one() {
    let place = Place::new("wire");
    let mut server = place.open();
    let picture = png(32, b"ana");
    let list = |known| Request::Picture(PictureAsk::List { known });
    let give = |bytes: &[u8]| Request::Picture(PictureAsk::Give { bytes: bytes.to_vec() });
    let of = |person: &str| Request::Picture(PictureAsk::Of { person: person.into() });
    let done = |cursor| Response::Ok { cursor };
    let agreed = |server: &mut DurableServer, connection: Connection, features| {
        let mut wire = Wire(connection, Decoder::new());
        wire.ask(server, &Request::MoreFeatures { features });
        wire
    };
    let mut ana = agreed(&mut server, Connection::with_features(ANA, FEATURE_MORE), more::ALL);
    let (Response::Ok { cursor }, Some(PictureAnswer::List(nobody))) = ana.ask(&mut server, &list(0)) else { panic!() };
    assert_eq!(nobody, []);
    assert_eq!(ana.ask(&mut server, &list(cursor)), (done(cursor), None));
    assert_eq!(ana.ask(&mut server, &give(&picture)), (done(0), None));
    let (Response::Ok { cursor: next }, Some(PictureAnswer::List(people))) = ana.ask(&mut server, &list(cursor)) else { panic!() };
    assert!(next != cursor && people.len() == 1);
    assert_eq!(ana.ask(&mut server, &of(ANA)), (done(0), Some(PictureAnswer::Bytes(picture))));
    for (wrong, reason) in [(of(BO), 9), (give(b"no picture"), 6)] {
        let (Response::Error { code, .. }, None) = ana.ask(&mut server, &wrong) else { panic!() };
        assert_eq!(code, reason);
    }
    let old = agreed(&mut server, Connection::with_features(ANA, FEATURE_MORE), more::ALL & !more::PICTURES);
    let service = agreed(&mut server, Connection::with_features("service:helper", FEATURE_MORE).for_service(), more::ALL);
    for mut wire in [old, service] {
        for request in [list(0), of(ANA), give(b"")] {
            assert!(matches!(wire.ask(&mut server, &request), (Response::Error { .. }, None)));
        }
    }
    assert_eq!(server.pictures(&ALL).len(), 1);
}
