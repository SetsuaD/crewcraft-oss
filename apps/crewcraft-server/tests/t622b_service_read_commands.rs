//! T622b: the commands with which a service reads a room and answers in it. Against the real server program: an owner
//! lets a service read, with the server running or stopped, and the audit log has it; the service follows the room from
//! one position to the next and replies once; what it prints is one JSON object a line whatever people write. Unix (the
//! commands reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, Posted, RoomChanges, ServiceError};
use crewcraft::service_read_json;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::dispatch::{E_ACTIVITY_POSITION, E_CONFLICT, E_NO_SUCH_MESSAGE, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("cc622b{}", std::process::id()));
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

/// What the service would print for `read`, each line read back as JSON.
fn printed(read: &RoomChanges) -> Vec<Value> {
    service_read_json::lines(read).lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn a_service_follows_a_room_it_was_let_into_and_answers_in_it_once() {
    let scratch = Scratch::new();
    let data = scratch.0.join("data");
    // A port that was free a moment ago: the recorded listen address cannot be port zero.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: format!("127.0.0.1:{port}").parse().unwrap() };
    drop(server_install::create(&data, &config, wall_ms()).unwrap());
    let (invitation, store) = (scratch.0.join("invitation"), scratch.0.join("store"));
    server("service", &data, &["billing", "--invitation-file", invitation.to_str().unwrap()]).unwrap();
    let hours = meanwhile(&data, |rooms| {
        let hours = rooms.create_room(ANA, "Work hours").unwrap();
        rooms.add_member(&hours, ANA, BO, Role::Member).unwrap();
        rooms.post(&hours, ANA, "from before", wall_ms()).unwrap();
        hours
    });
    let read = |after: u64| service_cli::read_keeping(&store, &hours, after, WAIT).map(|(read, _)| read);
    let reply = |to: u64, key: &str, text: &str| service_cli::reply_keeping(&store, &hours, to, key, text, WAIT).map(|(posted, _)| posted);
    let listed = |reads: &str| format!("{hours}\t{reads}\t{ANA}\tWork hours\n");

    let serving = Serving::start(&data);
    service_cli::enroll(&service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap(), &store, "host-1", WAIT).unwrap();
    let let_read = |owner: &str, on: &str| server("service-read", &data, &["billing", &hours, owner, on]);
    assert!(let_read(ANA, "on").unwrap_err().contains("service-join"), "the refusal says what to do first");
    server("service-join", &data, &["billing", &hours, ANA]).unwrap();
    assert_eq!(server("service-rooms", &data, &["billing"]), Ok(listed("posts")));
    assert_eq!(read(0), Err(ServiceError::NotRead(E_NOT_ALLOWED)));
    assert_eq!(reply(1, "k", "x"), Err(ServiceError::NotPosted(E_NOT_ALLOWED)));
    assert!(let_read(BO, "on").unwrap_err().contains("not an owner"));
    assert!(let_read(ANA, "maybe").is_err());
    assert!(let_read(ANA, "on").unwrap().contains("The room was told"));
    assert!(let_read(ANA, "on").unwrap().contains("already"));
    assert_eq!(server("service-rooms", &data, &["billing"]), Ok(listed("reads")));
    let start = read(0).unwrap();
    assert!(start.page.rows.is_empty(), "nothing from before");
    drop(serving);

    let tricky = "2h at \"Smith\"\n{\"next\":1}\nand 1h *Jones*";
    let (line, other) = meanwhile(&data, |rooms| {
        let line = rooms.post(&hours, ANA, tricky, wall_ms()).unwrap();
        (line, rooms.post(&hours, BO, "lunch", wall_ms()).unwrap())
    });
    let serving = Serving::start(&data);
    let news = read(start.next).unwrap();
    let lines = printed(&news);
    assert_eq!(lines.len(), 3, "a message with lines in it is still one line");
    assert_eq!((&lines[0]["message"], &lines[0]["text"], &lines[0]["author"]), (&json!(line), &json!(tricky), &json!(ANA)));
    assert_eq!((&lines[0]["edited_ms"], &lines[0]["quoted"], &lines[0]["deleted"]), (&Value::Null, &Value::Null, &json!(false)));
    assert_eq!(lines[2], json!({ "next": news.next, "from": start.page.from, "more": false }));

    let first = reply(line, "bill-1", "Billed: 2 h").unwrap();
    assert!(!first.found);
    assert_eq!(reply(line, "bill-1", "Billed: 2 h"), Ok(Posted { cursor: first.cursor, found: true }));
    assert_eq!(reply(other, "bill-1", "Billed: 2 h"), Err(ServiceError::NotPosted(E_CONFLICT)));
    assert_eq!(reply(1, "bill-2", "Billed"), Err(ServiceError::NotPosted(E_NO_SUCH_MESSAGE)));
    assert_eq!(read(1_000), Err(ServiceError::NotRead(E_ACTIVITY_POSITION)));
    let nowhere = service_cli::read_keeping(&store, "nowhere", 0, WAIT).map(|(read, _)| read);
    assert_eq!(nowhere, Err(ServiceError::NotRead(E_NO_SUCH_ROOM)));
    let own = printed(&read(news.next).unwrap());
    assert_eq!((&own[0]["author"], &own[0]["quoted"], own.len()), (&json!("service:billing"), &json!(line), 2));
    drop(serving);

    // With the server stopped the commands open the data folder themselves.
    assert_eq!(server("service-rooms", &data, &["billing"]), Ok(listed("reads")));
    assert!(let_read(ANA, "off").unwrap().contains("no longer"));
    assert!(let_read(ANA, "off").unwrap().contains("not reading"));
    let _serving = Serving::start(&data);
    assert_eq!(read(news.next), Err(ServiceError::NotRead(E_NOT_ALLOWED)));
    assert_eq!(server("service-rooms", &data, &["billing"]), Ok(listed("posts")));
    let log = server("audit", &data, &[]).unwrap();
    let kept: Vec<&str> = log.lines().filter(|entry| entry.contains("service.read")).collect();
    assert_eq!(kept.len(), 2, "one line for each change, none for a refusal or for what was so already: {log}");
    assert!(kept[0].contains(&format!("billing {hours} on by {ANA}")) && kept[1].contains("off by"), "{kept:?}");
}
