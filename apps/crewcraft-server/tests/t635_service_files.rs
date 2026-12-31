//! T635: a service account attaches files to its message, once for its key. Against the real server program: the files arrive
//! whole and in their order; asking again finds the message and sends nothing again; a key with other files is another
//! message; what the service may not post, it does not upload; and nobody but a service posts so. Unix (the commands reach
//! a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, Posted, ServiceError};
use crewcraft_proto::frame::{encode, read_frame};
use crewcraft_proto::request::{Request, Response, decode_response, encode_request};
use crewcraft_proto::service_post::FileOf;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::service_post::ServicePostError;
use sha2::{Digest, Sha256};

const ANA: &str = "ana@example.org";
const HELPER: &str = "service:helper";
const WAIT: Duration = Duration::from_secs(10);
const HOURS: &str = "hours";
const LUNCH: &str = "lunch";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc635{name}{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run the server binary with no terminal, as a script does: what it printed, or why it failed.
fn server(command: &str, data: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).arg(command).arg(data).args(args).stdin(Stdio::null()).output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    if output.status.success() { Ok(text(output.stdout)) } else { Err(text(output.stderr)) }
}

/// `serve`, running until it is dropped. Every change is on disk before it is answered, so nothing is lost by that.
struct Serving(Child);

impl Serving {
    fn start(data: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_crewcraft-server"))
            .arg("serve")
            .arg(data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut first).unwrap();
        let serving = Self(child);
        assert!(first.starts_with("CrewCraft listening on"), "{first}");
        serving
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// With the server stopped, change its rooms as people would from their apps.
fn meanwhile<T>(data: &Path, change: impl FnOnce(&mut DurableServer) -> T) -> T {
    let (mut installation, _) = server_install::open(data, wall_ms()).unwrap();
    change(&mut installation.rooms)
}

/// Ana's rooms "Hours" and "Lunch" with the service in each, the server that has them, and the store of the
/// enrolled service.
struct Fixture {
    data: PathBuf,
    store: PathBuf,
    serving: Option<Serving>,
    _scratch: Scratch,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let data = scratch.0.join("data");
        // The recorded listen address cannot be port zero.
        let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
        drop(server_install::create(&data, &ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen }, wall_ms()).unwrap());
        let invitation = scratch.0.join("invitation");
        server("service", &data, &["helper", "--invitation-file", invitation.to_str().unwrap()]).unwrap();
        let store = scratch.0.join("store");
        let mut fixture = Self { data, store, serving: None, _scratch: scratch };
        fixture.away(|rooms| {
            for name in ["Hours", "Lunch"] {
                let room = rooms.create_room(ANA, name).unwrap();
                rooms.add_member(&room, ANA, HELPER, Role::Member).unwrap();
            }
        });
        let link = service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap();
        service_cli::enroll(&link, &fixture.store, "host-1", WAIT).unwrap();
        fixture
    }

    /// Look at the rooms with the server stopped, and start it again.
    fn away<T>(&mut self, change: impl FnOnce(&mut DurableServer) -> T) -> T {
        self.serving = None;
        let done = meanwhile(&self.data, change);
        self.serving = Some(Serving::start(&self.data));
        done
    }

    /// A file of this name to attach.
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.data.with_file_name(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn post(&self, room: &str, key: &str, text: &str, files: &[PathBuf]) -> Result<Posted, ServiceError> {
        service_cli::post_files_keeping(&self.store, room, key, text, files, WAIT).map(|(posted, _)| posted)
    }

    /// How many files the server has the bytes of.
    fn stored(&self) -> usize {
        fn files(folder: &Path) -> usize {
            let entries = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
            entries.map(|path| if path.is_dir() { files(&path) } else { 1 }).sum()
        }
        files(&self.data.join("files"))
    }
}

/// The files of the message at `cursor`, as Ana gets them: the name, and what is in it.
fn files_of(rooms: &DurableServer, room: &str, cursor: u64) -> Vec<(String, Vec<u8>)> {
    let attached = rooms.attachments(room, cursor);
    attached.iter().map(|file| (file.name.clone(), rooms.download(ANA, &file.file, 0, file.size as usize).unwrap())).collect()
}

fn refused(answer: Result<Posted, ServiceError>) -> u16 {
    match answer {
        Err(ServiceError::NotPosted(code)) => code,
        other => panic!("{other:?}"),
    }
}

#[test]
fn files_arrive_with_their_message_once_for_its_key() {
    let mut fixture = Fixture::new("sent");
    // More than one part, and not a whole number of them.
    let long: Vec<u8> = (0..700_001_u32).map(|n| (n % 251) as u8).collect();
    let (plan, note) = (fixture.file("Plan.pdf", &long), fixture.file("note.txt", b"by noon"));
    let both = [plan.clone(), note.clone()];
    let made = fixture.post(HOURS, "k1", "The plan", &both).unwrap();
    assert!(!made.found);
    let stored = fixture.stored();
    // Asked again, also after a restart: the same message, and nothing was sent again.
    assert_eq!(fixture.post(HOURS, "k1", "The plan", &both).unwrap(), Posted { found: true, ..made });
    let got = fixture.away(|rooms| files_of(rooms, HOURS, made.cursor));
    assert_eq!(got, [("Plan.pdf".to_owned(), long), ("note.txt".to_owned(), b"by noon".to_vec())]);
    assert_eq!(fixture.post(HOURS, "k1", "The plan", &both).unwrap(), Posted { found: true, ..made });
    assert_eq!(fixture.stored(), stored);

    // The key stands for the text and the files: how many, their order, their names and what is in them.
    assert_eq!(refused(fixture.post(HOURS, "k1", "A plan", &both)), E_CONFLICT);
    let other_name = fixture.file("Flan.pdf", &fs::read(&plan).unwrap());
    for files in [vec![], vec![plan.clone()], vec![note.clone(), plan.clone()], vec![other_name, note.clone()]] {
        assert_eq!(refused(fixture.post(HOURS, "k1", "The plan", &files)), E_CONFLICT, "{files:?}");
    }
    fixture.file("note.txt", b"by one");
    assert_eq!(refused(fixture.post(HOURS, "k1", "The plan", &both)), E_CONFLICT);
    // Another room has its own keys, and the same file twice is two files. No text is needed.
    let twice = fixture.post(LUNCH, "k1", "", &[note.clone(), note]).unwrap();
    assert_eq!(fixture.away(|rooms| files_of(rooms, LUNCH, twice.cursor).len()), 2);
}

#[test]
fn what_a_service_may_not_post_is_not_uploaded() {
    let mut fixture = Fixture::new("not");
    let secret = [fixture.file("a.txt", b"anything")];
    fixture.away(|rooms| {
        rooms.create_room(ANA, "Elsewhere").unwrap();
    });
    server("service-post", &fixture.data, &["helper", LUNCH, ANA, "off"]).unwrap();
    let before = fixture.stored();
    assert_eq!(refused(fixture.post("elsewhere", "k", "x", &secret)), E_NO_SUCH_ROOM);
    assert_eq!(refused(fixture.post(LUNCH, "k", "x", &secret)), E_NOT_ALLOWED);
    assert_eq!(fixture.stored(), before);
    let gone = fixture.data.with_file_name("gone.txt");
    assert!(matches!(fixture.post(HOURS, "k", "x", &[secret[0].clone(), gone]), Err(ServiceError::ReadFile(2, _))));
    // Being told to send the files first is no refusal, so the operator's report has only the two.
    fixture.post(HOURS, "k", "x", &secret).unwrap();
    let health = server("health", &fixture.data, &[]).unwrap();
    assert!(health.contains(r#""no_such_room":1"#) && health.contains(r#""not_allowed":1"#) && !health.contains("code_9"), "{health}");
}

#[test]
fn a_deleted_message_with_files_is_erased_and_stays_gone() {
    let mut fixture = Fixture::new("gone");
    let file = [fixture.file("a.txt", b"anything")];
    let made = fixture.post(HOURS, "k", "tangerine", &file).unwrap();
    fixture.away(|rooms| rooms.delete(HOURS, ANA, made.cursor).unwrap());
    server("erase-removed", &fixture.data, &[]).unwrap();
    let journal = fs::read(fixture.data.join("rooms.journal")).unwrap();
    assert!(!journal.windows(9).any(|words| words == b"tangerine"));
    // Whoever asks again does not bring it back.
    fixture.away(|_| ());
    assert_eq!(refused(fixture.post(HOURS, "k", "tangerine", &file)), E_CONFLICT);
}

/// What `connection` answers `request` with.
fn answer(mut connection: Connection, rooms: &mut DurableServer, request: &Request) -> Response {
    let sent = encode(&encode_request(1, request).unwrap()).unwrap();
    let answered = connection.receive_durable(rooms, &sent, 1_000).unwrap();
    decode_response(read_frame(&mut answered.as_slice(), 1024).unwrap().unwrap().payload()).unwrap().1
}

#[test]
fn only_a_service_posts_for_a_key_and_it_never_posts_without_one() {
    let mut fixture = Fixture::new("who");
    let files = vec![FileOf { name: "a.txt".into(), sha256: [7; 32] }];
    let keyed = Request::ServicePostFiles { room: HOURS.into(), key: "k".into(), text: "x".into(), files };
    let unkeyed = Request::PostFiles { room: HOURS.into(), text: "x".into(), files: vec![[7; 16]] };
    fixture.away(|rooms| {
        for (who, request) in [(Connection::new(ANA), keyed), (Connection::new(HELPER).for_service(), unkeyed)] {
            assert!(matches!(answer(who, rooms, &request), Response::Error { code: E_NOT_ALLOWED, .. }), "{request:?}");
        }
        // A file is there by its name and what is in it, for whoever uploaded it.
        let bytes = b"anything";
        let sha256: [u8; 32] = Sha256::digest(bytes).into();
        let mut upload = |who: &str, name: &str| {
            let upload = rooms.begin_upload(who, HOURS, name, bytes.len() as u64, sha256, 1_000).unwrap();
            rooms.upload_chunk(who, &upload, 0, bytes, 1_000).unwrap();
            rooms.finish_upload(who, &upload, 1_000).unwrap();
        };
        upload(HELPER, "mine.txt");
        upload(ANA, "hers.txt");
        for (name, there) in [("other.txt", false), ("hers.txt", false), ("mine.txt", true)] {
            let posted = rooms.service_post_files(HOURS, HELPER, name, "x", &[FileOf { name: name.into(), sha256 }], 1_000);
            assert_eq!(posted.map(|posted| posted.found), if there { Ok(false) } else { Err(ServicePostError::NoSuchFile) }, "{name}");
        }
    });
}
