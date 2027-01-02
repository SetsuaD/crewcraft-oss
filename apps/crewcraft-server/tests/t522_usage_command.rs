//! T522: `usage` of the real server program, running and stopped. Unix (the command reaches a running server over its
//! control socket).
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

const ANA: &str = "ana@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc522{name}{}", std::process::id()));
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

#[test]
fn the_operator_reads_how_much_the_server_is_used() {
    let scratch = Scratch::new("u");
    let data = scratch.0.join("data");
    // The recorded listen address cannot be port zero.
    let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
    let now = wall_ms();
    let (mut installation, _) = server_install::create(&data, &ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen }, now).unwrap();
    let room = installation.rooms.create_room(ANA, "Site north").unwrap();
    installation.rooms.post(&room, ANA, "good morning", now).unwrap();
    let call = installation.rooms.call_start(&room, ANA, false, now).unwrap();
    installation.rooms.call_leave(&room, ANA, call, now + 1).unwrap();
    drop(installation);

    let run = |args: &[&str]| server("usage", &data, args);
    let check = |text: &str, days: usize| {
        let rows: Vec<Vec<&str>> = text.trim_end().lines().map(|line| line.split('\t').collect()).collect();
        assert_eq!(rows.len(), days + 2, "{text}");
        assert!(rows.iter().all(|row| row.len() == rows[0].len()), "{text}");
        assert_eq!(rows[0], ["#day", "people", "messages", "by services", "files", "calls", "unanswered", "call minutes"]);
        assert_eq!(rows[days + 1], ["all", "1", "1", "0", "0", "1", "1", "1"]);
        assert!(!text.contains(ANA) && !text.contains(&room), "counts only: {text}");
    };
    check(&run(&[]).unwrap(), 30);
    check(&run(&["2"]).unwrap(), 2);
    for wrong in ["0", "367", "week"] {
        assert!(run(&[wrong]).unwrap_err().contains("from 1 to 366"), "{wrong}");
    }
    let _serving = Serving::start(&data);
    // More than fits in one answer of a running server.
    check(&run(&["366"]).unwrap(), 366);
    assert!(run(&["0"]).unwrap_err().contains("from 1 to 366"));
    // The counts of how the calls sounded are asked for the same way (task T580); nobody said anything of theirs.
    let quality = server("call-quality", &data, &["2"]).unwrap();
    let rows: Vec<&str> = quality.trim_end().lines().collect();
    assert_eq!((rows.len(), rows[3]), (4, "all\t0\t0\t0\t0\t0\t0\t0\t-"), "{quality}");
    assert_eq!(rows[0].split('\t').count(), rows[3].split('\t').count(), "{quality}");
}
