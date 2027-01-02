//! T560: the operator's commands for what the directory says of people, against the real server program, running and stopped.
//! Unix (the commands reach a running server over its control socket).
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
        let path = std::env::temp_dir().join(format!("cc560{name}{}", std::process::id()));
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
fn the_operator_gives_details_and_lists_everybody() {
    let scratch = Scratch::new("d");
    let data = install(&scratch.0);
    let run = |command: &str, args: &[&str]| server(command, &data, args);
    assert_eq!(run("directory", &[]).unwrap(), format!("{ANA}\t\t\t\t\t\t\n{BO}\t\t\t\t\t\t\n"), "Cy is only invited");
    let serving = Serving::start(&data);
    assert_eq!(run("person-detail", &["Ana@example.org", "name", "Ana Ray"]).unwrap(), format!("The name of {ANA} is changed.\n"));
    assert_eq!(run("person-detail", &[ANA, "name", "Ana Ray"]).unwrap(), format!("The name of {ANA} was that already.\n"));
    run("person-detail", &[ANA, "manager", BO]).unwrap();
    for (args, why) in [
        ([ANA, "phone", "1"], "not one you give"),
        ([ANA, "title", "a\tb"], "one line of at most"),
        ([ANA, "manager", ANA], "same person"),
        ([CY, "name", "Cy"], "person-add"),
    ] {
        let said = run("person-detail", &args).unwrap_err();
        assert!(said.contains(why), "{args:?}: {said}");
    }
    assert_eq!(run("directory", &[]).unwrap(), format!("{ANA}\tAna Ray\t\t\t{BO}\t\t\n{BO}\t\t\t\t\t\t\n"));
    drop(serving);
    assert_eq!(run("person-detail", &[ANA, "manager", ""]).unwrap(), format!("The manager of {ANA} is changed.\n"));
    assert_eq!(run("directory", &[]).unwrap(), format!("{ANA}\tAna Ray\t\t\t\t\t\n{BO}\t\t\t\t\t\t\n"));
    let audit = crewcraft_server::audit_file::read(&data).unwrap();
    let kept: Vec<_> = audit.iter().filter(|entry| format!("{entry:?}").contains("person.detail")).collect();
    assert_eq!(kept.len(), 3, "each change once, and no refusal");
    assert!(!format!("{kept:?}").contains("Ana Ray"));
    run("person-revoke", &[BO, "2"]).unwrap();
    assert_eq!(run("directory", &[]).unwrap(), format!("{ANA}\tAna Ray\t\t\t\t\t\n"), "nobody whose every device was revoked is in it");
}
