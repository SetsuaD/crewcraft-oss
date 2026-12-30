//! T578: `erase-removed` takes the words of deleted messages off the disk of the real server program, while it runs and while it
//! does not, with a line in the audit log or not at all; and leaves nothing of its own work behind. Unix (the command reaches a
//! running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::journal::Journal;
use sha2::{Digest, Sha256};

const ANA: &str = "ana@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc578{name}{}", std::process::id()));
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

/// A stopped server with one room, and in it one message that is there and one that Ana deleted.
struct Fixture {
    scratch: Scratch,
    room: String,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let data = scratch.0.join("data");
        let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
        let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen };
        drop(server_install::create(&data, &config, wall_ms()).unwrap());
        server("person-add", &data, &[ANA]).unwrap();
        let (mut installation, _) = server_install::open(&data, wall_ms()).unwrap();
        let room = installation.rooms.create_room(ANA, "Plans").unwrap();
        installation.rooms.post(&room, ANA, "walnut", wall_ms()).unwrap();
        drop(installation);
        let fixture = Self { scratch, room };
        fixture.delete_one();
        fixture
    }

    fn data(&self) -> PathBuf {
        self.scratch.0.join("data")
    }

    fn delete_one(&self) {
        let (mut installation, _) = server_install::open(&self.data(), wall_ms()).unwrap();
        let cursor = installation.rooms.post(&self.room, ANA, "tangerine", wall_ms()).unwrap();
        installation.rooms.delete(&self.room, ANA, cursor).unwrap();
    }

    fn run(&self, command: &str, args: &[&str]) -> Result<String, String> {
        server(command, &self.data(), args)
    }

    fn journal(&self) -> Vec<u8> {
        fs::read(self.data().join("rooms.journal")).unwrap()
    }

    /// Whether the words of the deleted message, and of the other one, are on the disk.
    fn words(&self) -> (bool, bool) {
        let bytes = self.journal();
        let has = |word: &str| bytes.windows(word.len()).any(|found| found == word.as_bytes());
        (has("tangerine"), has("walnut"))
    }

    /// The files of the command's own work.
    fn left_behind(&self) -> Vec<String> {
        let folder = fs::read_dir(self.data().join("erasing")).unwrap();
        folder.map(|file| file.unwrap().file_name().into_string().unwrap()).collect()
    }
}

#[test]
fn the_words_go_and_the_audit_log_says_so() {
    let fixture = Fixture::new("w");
    let sum = |bytes: &[u8]| Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    for runs in [false, true] {
        let serving = runs.then(|| Serving::start(&fixture.data()));
        let was = sum(&fixture.journal());
        assert_eq!(fixture.words(), (true, true));
        let told = fixture.run("erase-removed", &[]).unwrap();
        assert!(told.contains("What 1 removed and deleted messages said is gone"), "{told}");
        assert_eq!((fixture.words(), fixture.left_behind()), ((false, true), vec!["lock".to_owned()]));
        let line = format!("erase.journal {was} to {} 1 messages", sum(&fixture.journal()));
        assert!(fixture.run("audit", &[]).unwrap().contains(&line), "no {line:?}");
        assert!(fixture.run("erase-removed", &[]).unwrap().contains("No removed or deleted message has any words left"));
        if serving.is_some() {
            // It writes to the new file, and says it is well.
            fixture.run("health", &[]).unwrap();
            let length = fixture.journal().len();
            fixture.run("retention", &["30"]).unwrap();
            assert!(fixture.journal().len() > length);
        }
        drop(serving);
        fixture.delete_one();
    }
}

#[test]
fn nothing_goes_without_the_audit_log() {
    let fixture = Fixture::new("a");
    fs::write(fixture.data().join("audit.log"), "somebody changed this\n").unwrap();
    for runs in [false, true] {
        let _serving = runs.then(|| Serving::start(&fixture.data()));
        let told = fixture.run("erase-removed", &[]).unwrap_err();
        assert!(told.contains("nothing was erased, because the audit entry could not be written"), "{told}");
        assert_eq!(fixture.words(), (true, true));
    }
}

#[test]
fn a_damaged_journal_is_left_as_it_is() {
    let fixture = Fixture::new("d");
    let _serving = Serving::start(&fixture.data());
    let mut bytes = fixture.journal();
    bytes[40] ^= 1;
    fs::write(fixture.data().join("rooms.journal"), &bytes).unwrap();
    let told = fixture.run("erase-removed", &[]).unwrap_err();
    assert!(told.contains("nothing was changed"), "{told}");
    assert_eq!((fixture.journal() == bytes, fixture.left_behind()), (true, vec!["lock".to_owned()]));
    assert!(Journal::open(&fixture.data().join("rooms.journal")).is_err());
}

#[test]
fn a_backup_does_not_take_the_work_along() {
    let fixture = Fixture::new("b");
    fixture.run("erase-removed", &[]).unwrap();
    fs::write(fixture.data().join("erasing/new.journal"), "of a run that was cut off").unwrap();
    let to = fixture.scratch.0.join("copy");
    fixture.run("backup", &[to.to_str().unwrap()]).unwrap();
    assert!(to.join("rooms.journal").exists() && !to.join("erasing").exists());
    fixture.delete_one();
    fixture.run("erase-removed", &[]).unwrap();
    assert_eq!((fixture.words(), fixture.left_behind()), ((false, true), vec!["lock".to_owned()]));
}
