//! T620k: what the owner does to a service account is in the audit log, whether a server is running or not. Against the
//! real server program: each change leaves its line in one unbroken chain, an enrollment is the service's own line, and
//! what was refused or changed nothing leaves none. With the log damaged under the running server the change is still
//! made, the command says it was not recorded, and `health` says so too, before and after a restart. In process: the
//! writer keeps the chain going from what it opened and never builds on a file something else changed. Unix (the
//! commands reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli;
use crewcraft_enroll::InvitationLink;
use crewcraft_server::audit_file::{self, AUDIT_FILE, Writer};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use serde_json::Value;

const OWNER: &str = "owner@example.org";

const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        // Short: a Unix socket path has a small length limit.
        let path = std::env::temp_dir().join(format!("cc620k{}-{}", std::process::id(), nonce % 1_000_000_000));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// The server binary with no terminal, as a script or a service unit runs it.
fn server(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).env("USER", "admin").args(args).stdin(Stdio::null()).output().unwrap()
}

fn succeeded(output: &Output) -> String {
    assert!(output.status.success(), "stdout {}\nstderr {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn install(dir: &Path) -> PathBuf {
    let data = dir.join("data");
    // A port that was free a moment ago: the recorded listen address cannot be port zero.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: format!("127.0.0.1:{port}").parse().unwrap() };
    drop(server_install::create(&data, &config, wall_ms()).unwrap());
    data
}

/// `serve`, running. Dropping it stops it.
struct Serving {
    child: Child,
    _lines: Receiver<String>,
}

impl Serving {
    fn start(data: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_crewcraft-server"))
            .env("USER", "admin")
            .arg("serve")
            .arg(data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let first = lines.recv_timeout(WAIT).unwrap();
        assert!(first.starts_with("CrewCraft listening on"), "{first}");
        Self { child, _lines: lines }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The invitation in a file the server wrote, read the way `crewcraft service enroll` reads it.
fn invitation(file: &Path) -> InvitationLink {
    service_cli::read_invitation(&mut File::open(file).unwrap()).unwrap()
}

/// Run `health`: its report. Its exit status must agree with the `status` it prints.
fn health(data: &Path) -> Value {
    let output = server(&["health", path(data)]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.success(), report["status"] == "ok", "{report}");
    report
}

/// Run a command that must fail, and return what it said.
fn refused(args: &[&str]) -> String {
    let output = server(args);
    assert!(!output.status.success(), "{args:?} did not fail");
    String::from_utf8(output.stderr).unwrap()
}

/// The lines of the audit log after the first `skip`, as `actor: action`. Reading checks the whole chain.
fn lines(data: &Path, skip: usize) -> Vec<String> {
    audit_file::read(data).unwrap().into_iter().skip(skip).map(|entry| format!("{}: {}", entry.actor, entry.action)).collect()
}

#[test]
fn every_change_to_a_service_leaves_its_line() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    for room in ["Invoices", "Orders"] {
        succeeded(&server(&["room", d, OWNER, room]));
    }

    // With no server running, and then with one: the same commands, the same lines, one chain.
    let mut serving = None;
    for name in ["billing", "ledger"] {
        let before = audit_file::read(&data).unwrap().len();
        let by = |action: String| format!("operator admin: {action}");
        succeeded(&server(&["service", d, name, "--invitation-file", path(&file(name))]));
        succeeded(&server(&["service-join", d, name, "invoices", OWNER]));
        succeeded(&server(&["service-join", d, name, "orders", OWNER]));
        succeeded(&server(&["service-leave", d, name, "orders", OWNER]));
        let mut expected = vec![
            by(format!("service.create {name}")),
            by(format!("service.code {name}")),
            by(format!("service.join {name} invoices by {OWNER}")),
            by(format!("service.join {name} orders by {OWNER}")),
            by(format!("service.leave {name} orders by {OWNER}")),
        ];
        assert_eq!(lines(&data, before), expected);

        // What is refused, or only looks, leaves nothing.
        refused(&["service", d, name]);
        refused(&["service-code", d, "nobody"]);
        refused(&["service-join", d, name, "invoices", OWNER]);
        refused(&["service-leave", d, name, "orders", OWNER]);
        refused(&["service-revoke", d, name, "99"]);
        refused(&["service-remove", d, "nobody"]);
        succeeded(&server(&["service-devices", d, name]));
        assert_eq!(lines(&data, before), expected);

        // The service enrolls its device itself. That takes a running server.
        serving.get_or_insert_with(|| Serving::start(&data));
        service_cli::enroll(&invitation(&file(name)), &file(&format!("store-{name}")), "host-1", WAIT).unwrap();
        let listed = succeeded(&server(&["service-devices", d, name]));
        let device = listed.split('\t').next().unwrap().to_owned();
        expected.push(format!("service:{name}: service.enroll {name} device {device}"));
        assert_eq!(lines(&data, before), expected);
        if name == "billing" {
            // The rest of the first round has no server either.
            serving = None;
        }

        // Revoked once; again changes nothing.
        succeeded(&server(&["service-revoke", d, name, &device]));
        succeeded(&server(&["service-revoke", d, name, &device]));
        expected.push(by(format!("service.revoke {name} device {device}")));
        // Removed: out of the room it was still in, in its own name.
        succeeded(&server(&["service-remove", d, name]));
        expected.push(by(format!("service.remove {name}")));
        expected.push(by(format!("service.leave {name} invoices by service:{name}")));
        refused(&["service-remove", d, name]);
        assert_eq!(lines(&data, before), expected);

        serving.get_or_insert_with(|| Serving::start(&data));
        assert_eq!(health(&data)["checks"]["audit"]["state"], "ok");
    }
    let shown = succeeded(&server(&["audit", d]));
    assert!(shown.contains("18 entries; the chain checks out"), "{shown}");
}

#[test]
fn a_damaged_log_stops_no_change_and_is_reported_until_it_is_dealt_with() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    let serving = Serving::start(&data);
    for name in ["billing", "ledger"] {
        succeeded(&server(&["service", d, name, "--invitation-file", path(&file(name))]));
    }
    service_cli::enroll(&invitation(&file("billing")), &file("store-b"), "host-1", WAIT).unwrap();
    let listed = succeeded(&server(&["service-devices", d, "billing"]));
    let device = listed.split('\t').next().unwrap();
    assert_eq!(health(&data)["checks"]["audit"]["state"], "ok");

    // Something else writes to the log while the server runs: noticed before anything has to be recorded.
    let log = data.join(AUDIT_FILE);
    OpenOptions::new().append(true).open(&log).unwrap().write_all(b"not an entry\n").unwrap();
    let damaged = fs::read(&log).unwrap();
    let report = health(&data);
    assert_eq!(report["checks"]["audit"]["state"], "failing", "{report}");
    assert_eq!(report["checks"]["accounts"]["state"], "ok", "{report}");

    // The device is revoked all the same, and the command does not call that a success.
    let said = refused(&["service-revoke", d, "billing", device]);
    assert!(said.contains("is revoked, but the audit entry could not be written"), "{said}");
    assert!(service_cli::check(&file("store-b"), WAIT).is_err());
    // Neither is an enrollment stopped, and nobody is at a terminal to be told: `health` counts both.
    service_cli::enroll(&invitation(&file("ledger")), &file("store-l"), "host-2", WAIT).unwrap();
    service_cli::check(&file("store-l"), WAIT).unwrap();
    let detail = health(&data)["checks"]["audit"]["detail"].as_str().unwrap().to_owned();
    assert!(detail.starts_with("2 actions not recorded"), "{detail}");
    assert_eq!(fs::read(&log).unwrap(), damaged, "nothing is added to a log something else changed");

    // Started again the server still serves, and still says that the log is no good.
    drop(serving);
    let _serving = Serving::start(&data);
    service_cli::check(&file("store-l"), WAIT).unwrap();
    assert_eq!(health(&data)["checks"]["audit"]["state"], "failing");
    let said = refused(&["service", d, "third", "--invitation-file", path(&file("third"))]);
    assert!(said.contains("the service third is made, but the audit entry could not be written"), "{said}");
    assert_eq!(fs::read(&log).unwrap(), damaged);
}

#[test]
fn the_writer_goes_on_from_what_it_opened_and_builds_on_nothing_else() {
    let scratch = Scratch::new();
    let dir = &scratch.0;
    let log = dir.join(AUDIT_FILE);
    let mut writer = Writer::open(dir).unwrap();
    writer.append("operator", "one", 2_000).unwrap();
    // A clock that went back does not break the chain.
    writer.append("operator", "two", 1_000).unwrap();
    let mut writer = Writer::open(dir).unwrap();
    writer.append("operator", "three", 3_000).unwrap();
    let entries = audit_file::read(dir).unwrap();
    let seen: Vec<_> = entries.iter().map(|entry| (entry.seq, entry.at_ms, entry.action.as_str())).collect();
    assert_eq!(seen, [(1, 2_000, "one"), (2, 2_000, "two"), (3, 3_000, "three")]);

    // The log taken away: no new one is begun in the middle of the chain.
    let whole = fs::read(&log).unwrap();
    fs::remove_file(&log).unwrap();
    assert!(writer.intact().is_err() && writer.append("operator", "four", 4_000).is_err());
    assert!(!log.exists());
    // Put back as it was, it goes on.
    fs::write(&log, &whole).unwrap();
    writer.append("operator", "four", 4_000).unwrap();
    assert_eq!(audit_file::read(dir).unwrap().len(), 4);

    // A last line that was cut short is not added to.
    fs::write(&log, &whole[..whole.len() - 1]).unwrap();
    assert!(Writer::open(dir).is_err());
}
