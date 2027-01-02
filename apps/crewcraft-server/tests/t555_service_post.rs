//! T555 with the operator's command, against the real server program: `service-post ... off` before `service-join`, so that a
//! service never posts in a room, and `on` again. Unix (the commands reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, Posted, ServiceError};
use crewcraft_server::audit_file;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::{Accounts, People};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc555{name}{}", std::process::id()));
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
}

#[test]
fn the_operator_lets_a_service_only_suggest_in_a_room() {
    let mut fixture = Fixture::new("post");
    let room = fixture.away(|rooms, known| rooms.create_group(ANA, "Plans", &[BO.to_owned()], known, wall_ms()).unwrap());
    let run = |command: &str, args: &[&str]| server(command, &fixture.data, &[&["helper", &room], args].concat());
    let posted = || service_cli::post(&fixture.store, &room, "key-1", "Hello", WAIT);

    assert!(run("service-post", &[BO, "off"]).unwrap_err().contains("only an owner decides"));
    assert!(run("service-post", &[ANA, "off"]).unwrap().contains("only suggest messages"));
    assert!(run("service-post", &[ANA, "off"]).unwrap().contains("already"));
    run("service-join", &[ANA]).unwrap();
    assert_eq!(posted(), Err(ServiceError::NotPosted(E_NOT_ALLOWED)));
    let listed = || server("service-rooms", &fixture.data, &["helper"]).unwrap();
    assert!(listed().contains("\tsuggests\t"), "{}", listed());
    run("service-read", &[ANA, "on"]).unwrap();
    assert!(listed().contains("\treads, suggests\t"), "{}", listed());

    assert!(run("service-post", &[ANA, "on"]).unwrap().contains("may post"));
    assert!(matches!(posted(), Ok(Posted { found: false, .. })));
    assert!(listed().contains("\treads\t"), "{}", listed());

    let log = audit_file::read(&fixture.data).unwrap().into_iter().map(|entry| format!("{entry:?}"));
    assert_eq!(log.filter(|entry| entry.contains("service.post") && entry.contains(ANA)).count(), 2, "each change, once");
}
