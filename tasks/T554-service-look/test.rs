//! T554 against the real server program: a service that its operator lets look reads rooms it is not in, page after page, but no
//! direct message; each page is in the audit log under its name; and it ends when the operator ends it. Unix (the commands
//! reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, Looked, ServiceError};
use crewcraft::service_read_json;
use crewcraft_proto::look_into::MAX_LOOK;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::{frame, more};
use crewcraft_server::audit_file;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::{Accounts, People};
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const HELPER: &str = "service:helper";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc554{name}{}", std::process::id()));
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

/// The server, with Ana and Bo named and the service "helper" enrolled.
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
        let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen };
        let (mut installation, _) = server_install::create(&data, &config, wall_ms()).unwrap();
        for person in [ANA, BO] {
            installation.accounts.expect_person(person).unwrap();
        }
        drop(installation);
        let invitation = scratch.0.join("invitation");
        server("service", &data, &["helper", "--invitation-file", invitation.to_str().unwrap()]).unwrap();
        let store = scratch.0.join("store");
        let serving = Some(Serving::start(&data));
        let link = service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap();
        service_cli::enroll(&link, &store, "host-1", WAIT).unwrap();
        Self { data, store, serving, _scratch: scratch }
    }

    /// Change the rooms as people would from their apps, with the server stopped, and start it again.
    fn away<T>(&mut self, change: impl FnOnce(&mut DurableServer, &dyn People) -> T) -> T {
        self.serving = None;
        let (mut installation, _) = server_install::open(&self.data, wall_ms()).unwrap();
        let done = change(&mut installation.rooms, &Accounts { store: &installation.accounts, authorizer: false });
        drop(installation);
        self.serving = Some(Serving::start(&self.data));
        done
    }

    fn switch(&self, on: &str) -> String {
        server("service-look", &self.data, &["helper", on]).unwrap()
    }
}

impl Fixture {
    /// The short names of the rooms that have `words`.
    fn rooms(&self, words: &str) -> Result<Vec<String>, ServiceError> {
        let rooms = service_cli::every_room_keeping(&self.store, words, WAIT)?.0;
        Ok(rooms.into_iter().map(|room| room.place.room).collect())
    }

    fn look(&self, room: &str, after: Option<u64>) -> Result<Looked, ServiceError> {
        service_cli::look_keeping(&self.store, room, after, WAIT).map(|(looked, _)| looked)
    }

    /// What the audit log has of `what`: who did it, and its words.
    fn audited(&self, what: &str) -> Vec<String> {
        let log = audit_file::read(&self.data).unwrap().into_iter().map(|entry| format!("{entry:?}"));
        log.filter(|entry| entry.contains(what)).collect()
    }
}

/// Whether Ana's app, which knows all features, is told that a service can read her rooms.
fn told(rooms: &mut DurableServer, known: &dyn People) -> bool {
    let ask = frame::encode(&encode_request(1, &Request::MoreFeatures { features: u64::MAX }).unwrap()).unwrap();
    let answer = Connection::with_features(ANA, FEATURE_MORE).receive_durable_with(rooms, known, &ask, wall_ms()).unwrap();
    let answer = frame::read_frame(&mut answer.as_slice(), frame::MAX_FRAME).unwrap().unwrap();
    let (_, Response::Ok { cursor }) = decode_response(answer.payload()).unwrap() else { panic!("refused") };
    cursor & more::SERVICE_LOOKS != 0
}

#[test]
fn a_service_that_may_look_reads_any_room_but_a_direct_message() {
    let mut fixture = Fixture::new("look");
    let (plans, direct, posts) = fixture.away(|rooms, known| {
        let now = wall_ms();
        let plans = rooms.create_group(ANA, "Plans", &[BO.to_owned()], known, now).unwrap();
        let direct = rooms.open_direct(ANA, BO, known, now).unwrap();
        rooms.post(&direct, BO, "Between us", now).unwrap();
        assert!(!told(rooms, known));
        // The burst of one person ends before a page does.
        let posts: Vec<u64> = (0..MAX_LOOK as u64 + 2).map(|n| rooms.post(&plans, ANA, &format!("Message {n}"), now + n * 60_000).unwrap()).collect();
        (plans, direct, posts)
    });
    assert_eq!(fixture.rooms(""), Err(ServiceError::NotLooked(E_NOT_ALLOWED)));
    assert_eq!(fixture.look(&plans, None), Err(ServiceError::NotLooked(E_NOT_ALLOWED)));
    assert!(fixture.audited("room.").is_empty(), "nothing was read");

    assert!(fixture.switch("on").contains("may read every room now"));
    assert!(fixture.switch("on").contains("already"));
    // Also after a restart.
    fixture.away(|rooms, known| assert!(told(rooms, known)));
    assert_eq!(fixture.rooms(""), Ok(vec![plans.clone()]));
    assert_eq!(fixture.rooms("bo@"), Ok(vec![plans.clone()]), "by the people in it");
    assert_eq!(fixture.rooms("elsewhere"), Ok(Vec::new()));
    assert_eq!(fixture.look(&direct, None), Err(ServiceError::NotLooked(E_NO_SUCH_ROOM)));

    let numbers = |looked: &Looked| looked.messages.iter().map(|message| message.cursor).collect::<Vec<_>>();
    let newest = fixture.look(&plans, None).unwrap();
    assert_eq!((numbers(&newest), newest.older), (posts[2..].to_vec(), true));
    let all = fixture.look(&plans, Some(0)).unwrap();
    assert_eq!((numbers(&all), all.older), (posts.clone(), false), "over more than one page");
    let since = fixture.look(&plans, Some(posts[1])).unwrap();
    assert_eq!((numbers(&since), since.older), (posts[2..].to_vec(), true));
    assert_eq!(fixture.look(&plans, posts.last().copied()).unwrap(), Looked { messages: Vec::new(), older: true });

    let lines: Vec<Value> = service_read_json::look(&newest).lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!((&lines[0]["message"], &lines[0]["text"], &lines[0]["author"]), (&json!(posts[2]), &json!("Message 2"), &json!(ANA)));
    assert_eq!(lines.last(), Some(&json!({ "older": true })));
    let listed = service_read_json::every_room(&service_cli::every_room_keeping(&fixture.store, "", WAIT).unwrap().0);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(
        (&listed["room"], &listed["name"], &listed["members"], &listed["archive"]),
        (&json!(plans), &json!("Plans"), &json!(2), &json!(false))
    );

    // What it read is in the audit log, as its reading and nobody else's.
    let read = fixture.audited("room.read");
    let page = format!("{}-{}", posts[2], posts.last().unwrap());
    assert!(read.iter().any(|entry| entry.contains(&page)) && read.iter().all(|entry| entry.contains(HELPER)), "{read:?}");
    assert!(!fixture.audited("room.list").is_empty());

    fixture.away(|rooms, _| {
        for n in 0..=MAX_LOOK {
            rooms.create_room(BO, &format!("Room {n}")).unwrap();
        }
    });
    let many = fixture.rooms("room ").unwrap();
    assert!(many.len() == MAX_LOOK + 1 && many.windows(2).all(|two| two[0] != two[1]), "over more than one page");

    assert!(fixture.switch("off").contains("only the rooms it is in"));
    assert_eq!(fixture.look(&plans, None), Err(ServiceError::NotLooked(E_NOT_ALLOWED)));
    assert_eq!(fixture.audited("service.look").len(), 2, "each change, once");
    fixture.switch("on");
    server("service-remove", &fixture.data, &["helper"]).unwrap();
    assert!(fixture.rooms("").is_err());
}
