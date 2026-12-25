//! T620i: removing a service account takes it out of its rooms. Against the real server program, with the server
//! stopped and while it serves: `service-remove` takes the service out of every room it is in and says how many that
//! was, each of those rooms records that the service left, other members and other rooms are not touched, and a
//! service in no room is removed as before. A service that is already removed and still listed in rooms, as after a
//! stop between the two steps, is taken out of them by running the command again; with nothing left it is refused.
//! Unix (the command reaches a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::room_service::EventKind;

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
        let path = std::env::temp_dir().join(format!("cc620i{}-{}", std::process::id(), nonce % 1_000_000_000));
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
    Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).args(args).stdin(Stdio::null()).output().unwrap()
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

/// `serve`, running.
struct Serving {
    child: Child,
    lines: Receiver<String>,
}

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
        Self { child, lines }
    }

    /// Stop it the way a service manager does, and check it stopped cleanly.
    fn terminate(mut self) {
        let pid = self.child.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "serve did not stop after SIGTERM");
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "serve exited with {status}");
        assert_eq!(self.lines.recv_timeout(Duration::from_secs(1)).unwrap(), "CrewCraft stopped.");
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The command failed, said `why`, and printed nothing as done.
fn refused(output: &Output, why: &str) {
    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success() && stderr.contains(why), "expected a refusal saying {why:?}\nstdout {stdout}\nstderr {stderr}");
}

/// Who is in `room`, and what its log records after `since`: who did what to whom, for membership events. Read from
/// the stopped server's data.
fn room_state(data: &Path, room: &str, since: u64) -> (Vec<String>, Vec<(String, EventKind)>) {
    let (installation, _) = server_install::open(data, wall_ms()).unwrap();
    let room = installation.rooms.server().room(room).unwrap();
    let Since::Events(events) = room.sync(OWNER, since).unwrap() else { panic!("the room's log has a gap") };
    (room.members().into_iter().map(|(member, _)| member).collect(), events.into_iter().map(|(_, event)| (event.actor, event.kind)).collect())
}

fn head(data: &Path, room: &str) -> u64 {
    let (installation, _) = server_install::open(data, wall_ms()).unwrap();
    installation.rooms.server().room(room).unwrap().head()
}

fn removed(data: &Path, service: &str) -> Option<bool> {
    let (installation, _) = server_install::open(data, wall_ms()).unwrap();
    installation.accounts.service(service).map(|account| account.removed)
}

/// The room's log says that the service left, in its own name, and nothing else.
fn left(service: &str) -> Vec<(String, EventKind)> {
    vec![(service.to_owned(), EventKind::Left { user: service.to_owned() })]
}

#[test]
fn removing_a_service_takes_it_out_of_its_rooms() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    for service in ["billing", "ledger", "ops", "idle"] {
        succeeded(&server(&["service", d, service, "--invitation-file", path(&file(service))]));
    }
    for room in ["Invoices", "Reports", "Quiet"] {
        succeeded(&server(&["room", d, OWNER, room]));
    }
    for (service, room) in [("billing", "invoices"), ("billing", "reports"), ("ledger", "invoices"), ("ops", "invoices"), ("ops", "reports")] {
        succeeded(&server(&["service-join", d, service, room, OWNER]));
    }
    let before = |room: &str| head(&data, room);
    let (invoices, reports, quiet) = (before("invoices"), before("reports"), before("quiet"));

    // With the server stopped: out of both its rooms, and nobody else is touched.
    let said = succeeded(&server(&["service-remove", d, "billing"]));
    assert!(said.contains("Service billing removed.") && said.contains("taken out of the 2 rooms"), "{said}");
    assert_eq!(
        room_state(&data, "invoices", invoices),
        (vec![OWNER.to_owned(), "service:ledger".to_owned(), "service:ops".to_owned()], left("service:billing"))
    );
    assert_eq!(room_state(&data, "reports", reports), (vec![OWNER.to_owned(), "service:ops".to_owned()], left("service:billing")));
    assert_eq!(room_state(&data, "quiet", quiet), (vec![OWNER.to_owned()], Vec::new()));
    assert_eq!(removed(&data, "billing"), Some(true));
    // Nothing is left to do for it, and a name that never was a service is refused as before.
    refused(&server(&["service-remove", d, "billing"]), "there is no service named billing");
    refused(&server(&["service-remove", d, "nosuch"]), "there is no service named nosuch");
    // A service in no room.
    assert!(succeeded(&server(&["service-remove", d, "idle"])).contains("It was in no room."));
    refused(&server(&["service-remove", d, "idle"]), "there is no service named idle");

    // A service that is removed and still listed, as after a stop between the two steps: the command finishes it.
    {
        let (mut installation, _) = server_install::open(&data, wall_ms()).unwrap();
        installation.accounts.remove_service("ops").unwrap();
    }
    let (invoices, reports) = (before("invoices"), before("reports"));
    assert!(succeeded(&server(&["service-remove", d, "ops"])).contains("taken out of the 2 rooms"));
    assert_eq!(room_state(&data, "invoices", invoices), (vec![OWNER.to_owned(), "service:ledger".to_owned()], left("service:ops")));
    assert_eq!(room_state(&data, "reports", reports), (vec![OWNER.to_owned()], left("service:ops")));
    refused(&server(&["service-remove", d, "ops"]), "there is no service named ops");

    // The running server does the same, and what it did is there after it stops.
    let invoices = before("invoices");
    let serving = Serving::start(&data);
    let said = succeeded(&server(&["service-remove", d, "ledger"]));
    assert!(said.contains("Service ledger removed.") && said.contains("taken out of the 1 room"), "{said}");
    refused(&server(&["service-remove", d, "ledger"]), "there is no service named ledger");
    serving.terminate();
    assert_eq!(room_state(&data, "invoices", invoices), (vec![OWNER.to_owned()], left("service:ledger")));
    assert_eq!(removed(&data, "ledger"), Some(true));
}
