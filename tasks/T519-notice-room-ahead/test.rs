//! T519: the operator has the room for a person's notices made, and pinned, before the first notice. Against the real
//! server program, running and stopped: the first notice goes to that room, what the person chose for its place in their
//! list stays, asking again changes nothing, and each change is in the audit log. Unix (the commands reach a running
//! server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_proto::room_settings::RoomSetting;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::new_room::Accounts;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::service_notice::{MAX_NOTICE_ROOMS, Notice};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const BILLING: &str = "service:billing";
const ROOM: &str = "After Action";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc519{name}{}", std::process::id()));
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

/// An installation where Ana and Bo have a device each and Cy is invited and has none.
fn install(dir: &Path) -> PathBuf {
    let data = dir.join("data");
    // The recorded listen address cannot be port zero.
    let port = port::free_port();
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: format!("127.0.0.1:{port}").parse().unwrap() };
    let now = wall_ms();
    let (mut installation, _) = server_install::create(&data, &config, now).unwrap();
    for (n, email) in [(1, ANA), (2, BO), (3, CY)] {
        installation.accounts.issue_invite(Invite { email: email.to_owned(), bootstrap_pub: [n; 32], expires_ms: now + 600_000 }, now).unwrap();
        if email == CY {
            continue;
        }
        // Stand-ins for a certificate and its key: these people's devices never connect.
        let activation = Activation {
            bootstrap_pub: [n; 32],
            device_name: "laptop",
            certificate: &[0x30, 0x82, n, n],
            spki_sha256: [100 + n; 32],
            counter: 1,
            first_device: Some(FirstDevice { password_phc: None, totp_secret: b"synthetic-test-totp!" }),
            expected_device_id: None,
        };
        installation.accounts.activate(activation, now).unwrap();
    }
    data
}

/// With the server stopped, change its rooms as people and services would.
fn meanwhile<T>(data: &Path, change: impl FnOnce(&mut DurableServer) -> T) -> T {
    let (mut installation, _) = server_install::open(data, wall_ms()).unwrap();
    change(&mut installation.rooms)
}

/// Post one of billing's notices for `person`; returns the room it went to.
fn notify(data: &Path, person: &str, key: &str) -> String {
    let (mut installation, _) = server_install::open(data, wall_ms()).unwrap();
    let known = Accounts { store: &installation.accounts, authorizer: false };
    let before = installed_rooms(&installation.rooms, person);
    installation.rooms.service_notify(BILLING, Notice { person, room_name: ROOM, key, text: "Job 7: 1 h" }, &known, wall_ms()).unwrap();
    let after = installed_rooms(&installation.rooms, person);
    let new: Vec<_> = after.iter().filter(|room| !before.contains(room)).collect();
    match new.as_slice() {
        [] => {
            let unread = |room: &&String| installation.rooms.server().room(room).unwrap().unread(person).unwrap() > 0;
            after.iter().find(unread).unwrap().clone()
        }
        [room] => (*room).clone(),
        _ => panic!("one notice made several rooms"),
    }
}

fn installed_rooms(rooms: &DurableServer, person: &str) -> Vec<String> {
    rooms.server().rooms_of(person).into_iter().map(|info| info.slug).collect()
}

/// The one room `person` is in, and whether it is pinned in their list.
fn only_room(data: &Path, person: &str) -> (String, bool) {
    meanwhile(data, |rooms| {
        let found = installed_rooms(rooms, person);
        assert_eq!(found.len(), 1, "{found:?}");
        let (settings, _) = rooms.server().room(&found[0]).unwrap().room_settings(person).unwrap();
        (found[0].clone(), settings.pinned)
    })
}

fn ahead(data: &Path, person: &str, pin: bool) -> Result<String, String> {
    let mut args = vec!["billing", person, ROOM];
    args.extend(pin.then_some("--pin"));
    server("service-notice-room", data, &args)
}

#[test]
fn the_first_notice_finds_the_room_made_for_it() {
    let scratch = Scratch::new("a");
    let data = install(&scratch.0);
    server("service", &data, &["billing", "--invitation-file", scratch.0.join("code").to_str().unwrap()]).unwrap();

    let serving = Serving::start(&data);
    assert!(ahead(&data, "Ana@example.org", true).unwrap().contains("pinned"), "an address is taken as people write it");
    assert!(ahead(&data, ANA, true).unwrap().contains("Nothing changed"));
    assert!(ahead(&data, BO, false).is_ok());
    drop(serving);

    let (room, pinned) = only_room(&data, ANA);
    assert!(pinned);
    let members = meanwhile(&data, |rooms| rooms.server().room(&room).unwrap().members());
    assert_eq!(members, [(ANA.to_owned(), Role::Owner), (BILLING.to_owned(), Role::Member)]);
    assert_eq!(notify(&data, ANA, "job-7"), room, "no second room");
    assert_eq!(only_room(&data, ANA), (room.clone(), true));

    // Bo's room was made without a pin. It gets one later, with the server stopped, and after the first notice.
    let (bos, pinned) = only_room(&data, BO);
    assert!(!pinned && bos != room);
    notify(&data, BO, "job-7");
    assert!(ahead(&data, BO, true).unwrap().contains("pinned"));
    assert_eq!(only_room(&data, BO), (bos.clone(), true));

    let log = server("audit", &data, &[]).unwrap();
    let kept: Vec<&str> = log.lines().filter(|entry| entry.contains("service.notice-room")).collect();
    assert_eq!(kept.len(), 3, "a line for each change, and none for what was so already: {log}");
    assert!(kept[0].contains(&format!("billing {room} for {ANA} pinned")), "{kept:?}");
    assert!(kept[1].contains(&format!("billing {bos} for {BO}")) && !kept[1].contains("pinned"), "{kept:?}");
    assert!(kept[2].contains("pinned"), "{kept:?}");
}

#[test]
fn what_the_person_chose_stays() {
    let scratch = Scratch::new("b");
    let data = install(&scratch.0);
    server("service", &data, &["billing", "--invitation-file", scratch.0.join("code").to_str().unwrap()]).unwrap();
    ahead(&data, ANA, true).unwrap();
    let (room, _) = only_room(&data, ANA);
    meanwhile(&data, |rooms| rooms.set_room_setting(&room, ANA, RoomSetting::Pinned, false).unwrap());
    assert!(ahead(&data, ANA, true).unwrap().contains("Nothing changed"));
    assert_eq!(only_room(&data, ANA), (room.clone(), false), "unpinned by hand is left alone");

    // Someone who left the room gets no new one until there is something to tell them.
    meanwhile(&data, |rooms| {
        rooms.add_member(&room, ANA, BO, Role::Owner).unwrap();
        rooms.remove_member(&room, ANA, ANA).unwrap();
    });
    assert!(ahead(&data, ANA, true).unwrap().contains("has left"));
    assert!(meanwhile(&data, |rooms| installed_rooms(rooms, ANA)).is_empty());
    assert_ne!(notify(&data, ANA, "job-8"), room);
}

#[test]
fn a_refused_room_is_not_made() {
    let scratch = Scratch::new("c");
    let data = install(&scratch.0);
    assert!(ahead(&data, ANA, true).unwrap_err().contains("no service named billing"));
    server("service", &data, &["billing", "--invitation-file", scratch.0.join("code").to_str().unwrap()]).unwrap();
    assert!(ahead(&data, CY, true).unwrap_err().contains("person-add"), "Cy is only invited");
    server("person-add", &data, &[CY]).unwrap();
    ahead(&data, CY, true).unwrap();
    assert!(only_room(&data, CY).1, "someone named before their first sign-in finds the room there");

    let named = |name: &str| server("service-notice-room", &data, &["billing", ANA, name]);
    assert!(named(" ").unwrap_err().contains("cannot be the name"));
    assert!(server("service-notice-room", &data, &["billing", ANA, ROOM, "--pni"]).is_err());
    for n in 0..MAX_NOTICE_ROOMS {
        named(&format!("Room {n}")).unwrap();
    }
    assert!(named("One more").unwrap_err().contains("the most"));
    assert!(named("Room 0").unwrap().contains("Nothing changed"), "one that is there is still found");
    assert_eq!(meanwhile(&data, |rooms| installed_rooms(rooms, ANA).len()), MAX_NOTICE_ROOMS);

    server("service-remove", &data, &["billing"]).unwrap();
    assert!(ahead(&data, BO, true).unwrap_err().contains("no service"), "a removed service gets no rooms");
}
