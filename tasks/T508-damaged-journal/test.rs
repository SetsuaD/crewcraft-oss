//! T508: a server whose rooms' journal is damaged does not start, says where and what to do, and changes nothing;
//! `restore --up-to-damage` saves what comes before that place.
#![allow(clippy::unwrap_used)]

mod port;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;

const OWNER: &str = "owner@example.org";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn server(args: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).args(args).stdin(Stdio::null()).output().unwrap();
    (output.status.success(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}

/// Where each record of a journal starts.
fn starts(journal: &[u8]) -> Vec<usize> {
    let (mut starts, mut at) = (Vec::new(), 0);
    while at < journal.len() {
        starts.push(at);
        at += 4 + u32::from_be_bytes(journal[at..at + 4].try_into().unwrap()) as usize + 32;
    }
    starts
}

#[test]
fn a_damaged_journal_stops_the_server_and_what_comes_before_can_be_saved() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let scratch = Scratch(std::env::temp_dir().join(format!("crewcraft-t508-{}-{}", std::process::id(), now.as_nanos())));
    fs::create_dir(&scratch.0).unwrap();
    let data = scratch.0.join("data");
    let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen };
    let (mut installation, _root) = server_install::create(&data, &config, now.as_millis() as u64).unwrap();
    for room in ["Before", "Damaged", "After"] {
        installation.rooms.create_room(OWNER, room).unwrap();
    }
    drop(installation);

    let journal = data.join("rooms.journal");
    let mut bytes = fs::read(&journal).unwrap();
    let second = starts(&bytes)[1];
    bytes[second + 10] ^= 1;
    fs::write(&journal, &bytes).unwrap();
    let place = format!("rooms.journal is damaged at byte {second} of {}", bytes.len());

    let new = scratch.0.join("new");
    // A command that opens the data itself says the same as the server.
    for command in [&["serve", path(&data)][..], &["room", path(&data), OWNER, "Another"], &["backup", path(&data), path(&new)]] {
        let (ok, told) = server(command);
        assert!(!ok && told.contains(&place), "{told}");
        assert_eq!(command[0] != "backup", told.contains("--up-to-damage"), "{told}");
    }
    assert!(!server(&["restore", path(&data), path(&new)]).0);
    assert!(!new.exists());

    let (ok, told) = server(&["restore", path(&data), path(&new), "--up-to-damage"]);
    let left_out = format!("left out: {} bytes of rooms.journal, everything from byte {second} on", bytes.len() - second);
    assert!(ok && told.contains(&left_out) && told.contains(": 1 rooms,"), "{told}");
    let (ok, told) = server(&["rooms", path(&new)]);
    assert!(ok && told.contains("Before") && !told.contains("After"), "{told}");
    assert_eq!(fs::read(&journal).unwrap(), bytes, "the damaged journal was changed");

    // A last record that a crash cut short stops nothing, and is mentioned. The settings then end this start.
    let saved = new.join("rooms.journal");
    fs::write(&saved, [&fs::read(&saved).unwrap()[..], &[0, 0, 0, 40, 1, 2, 3]].concat()).unwrap();
    fs::write(new.join("feedback.toml"), "not a setting").unwrap();
    let (ok, told) = server(&["serve", path(&new)]);
    assert!(!ok && told.contains("Left out the last 7 bytes of rooms.journal") && told.contains("feedback.toml"), "{told}");

    // The accounts are never taken in part.
    let accounts = new.join("accounts.journal");
    assert!(server(&["invite", path(&new), OWNER, "--invitation-file", path(&scratch.0.join("1.txt"))]).0);
    assert!(server(&["invite", path(&new), "bo@example.org", "--invitation-file", path(&scratch.0.join("2.txt"))]).0);
    let mut bytes = fs::read(&accounts).unwrap();
    bytes[10] ^= 1;
    fs::write(&accounts, &bytes).unwrap();
    let (ok, told) = server(&["restore", path(&new), path(&scratch.0.join("newer")), "--up-to-damage"]);
    assert!(!ok && told.contains("accounts.journal is damaged at byte 0"), "{told}");
    let (ok, told) = server(&["serve", path(&new)]);
    assert!(!ok && told.contains("accounts.journal is damaged at record 1. Nothing was changed."), "{told}");
    assert_eq!(fs::read(&accounts).unwrap(), bytes);
}
