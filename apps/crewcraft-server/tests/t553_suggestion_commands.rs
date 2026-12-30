//! T553 against the real server program: the commands with which a service suggests a message, sees what became of it and
//! takes one back. Unix (the commands reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, Posted, ServiceError};
use crewcraft::service_read_json;
use crewcraft_proto::later::Act;
use crewcraft_proto::suggestions::Suggest;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::dispatch::{E_NO_SUCH_MESSAGE, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::{Accounts, People};
use crewcraft_server_core::room::Role;
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const HELPER: &str = "service:helper";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc553{name}{}", std::process::id()));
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

/// The server, with Ana, Bo and Cy named and the service "helper" enrolled.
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
        for person in [ANA, BO, CY] {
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
        server("service-direct", &self.data, &["helper", on]).unwrap()
    }
}

impl Fixture {
    fn suggest(&self, suggest: &Suggest) -> Result<Posted, ServiceError> {
        service_cli::suggest_keeping(&self.store, suggest.clone(), WAIT).map(|(posted, _)| posted)
    }

    /// What `service suggestions` prints: number, key and state, line by line.
    fn states(&self, withdraw: Option<u64>) -> Result<Vec<Value>, ServiceError> {
        let told = service_cli::suggestions_keeping(&self.store, withdraw, WAIT)?.0;
        Ok(service_read_json::suggestions(&told).lines().map(|line| serde_json::from_str(line).unwrap()).collect())
    }
}

#[test]
fn a_service_suggests_and_sees_what_the_person_did() {
    let mut fixture = Fixture::new("s");
    fixture.switch("on");
    let room = fixture.away(|rooms, known| {
        let room = rooms.create_group(ANA, "Plans", &[BO.to_owned()], known, wall_ms()).unwrap();
        rooms.add_member(&room, ANA, HELPER, Role::Member).unwrap();
        room
    });
    let one = |key: &str| Suggest {
        person: ANA.into(),
        room: room.clone(),
        quoted: None,
        key: key.into(),
        text: "On my way".into(),
        note: "She asked".into(),
    };
    let refused = fixture.suggest(&one("a")).unwrap_err();
    assert_eq!(refused, ServiceError::NotSuggested(E_NOT_ALLOWED));
    assert!(refused.to_string().contains("no direct message"));
    service_cli::direct_keeping(&fixture.store, ANA, "hello", "I can suggest answers", WAIT).unwrap();

    let first = fixture.suggest(&one("a")).unwrap();
    assert_eq!(fixture.suggest(&one("a")), Ok(Posted { found: true, ..first }));
    let second = fixture.suggest(&one("b")).unwrap().cursor;
    let line = |number: u64, key: &str, state: &str| json!({ "suggestion": number, "person": ANA, "room": room, "key": key, "state": state });
    assert_eq!(fixture.states(None).unwrap(), [line(second, "b", "waiting"), line(first.cursor, "a", "waiting")]);
    fixture.away(|rooms, _| {
        rooms.waiting(ANA, Some(&Act::Change { number: first.cursor, at_ms: u64::MAX / 2, text: "Soon".into() }), wall_ms()).unwrap_err();
        rooms.waiting(ANA, Some(&Act::Change { number: first.cursor, at_ms: 0, text: "Soon".into() }), wall_ms()).unwrap();
    });
    // Ana has no account yet, so the running server keeps it.
    assert_eq!(fixture.states(None).unwrap()[1], line(first.cursor, "a", "later"));
    assert_eq!(fixture.states(Some(second)).unwrap()[0], line(second, "b", "dropped"));
    assert_eq!(fixture.states(Some(second)), Err(ServiceError::NotSuggested(E_NO_SUCH_MESSAGE)));
}
