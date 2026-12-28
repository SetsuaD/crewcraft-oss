//! T520: the operator's commands for named groups of people, against the real server program, running and stopped. Unix (the
//! commands reach a running server over its control socket).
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
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::invites::Invite;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc520{name}{}", std::process::id()));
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

#[test]
fn the_operator_puts_people_in_groups_and_lists_them() {
    let scratch = Scratch::new("g");
    let data = install(&scratch.0);
    let run = |command: &str, args: &[&str]| server(command, &data, args);
    assert_eq!(run("groups", &[]).unwrap(), "No groups.\n");
    let serving = Serving::start(&data);
    assert_eq!(run("group-add", &["on-call", "Ana@example.org"]).unwrap(), format!("{ANA} is in the group on-call.\n"));
    assert_eq!(run("group-add", &["on-call", ANA]).unwrap(), format!("{ANA} was in the group on-call.\n"));
    run("group-add", &["on-call", BO]).unwrap();
    assert!(run("group-add", &["bo", ANA]).unwrap_err().contains("another name"));
    assert_eq!(run("groups", &[]).unwrap(), "on-call\t2\n");
    assert_eq!(run("groups", &["on-call"]).unwrap(), format!("{ANA}\n{BO}\n"));
    assert_eq!(run("group-remove", &["on-call", ANA]).unwrap(), format!("{ANA} is out of the group on-call.\n"));
    assert_eq!(run("groups", &["on-call"]).unwrap(), format!("{BO}\n"));
    run("group-add", &["on-call", ANA]).unwrap();
    drop(serving);
    assert!(run("group-add", &["on-call", CY]).unwrap_err().contains("person-add"), "Cy is only invited");
    assert_eq!(run("group-remove", &["on-call", BO]).unwrap(), format!("{BO} is out of the group on-call.\n"));
    assert_eq!(run("group-remove", &["on-call", BO]).unwrap(), format!("{BO} was not in the group on-call.\n"));
    assert_eq!(run("groups", &["on-call"]).unwrap(), format!("{ANA}\n"));
    assert!(run("groups", &["nights"]).unwrap_err().contains("no group nights"));
}
