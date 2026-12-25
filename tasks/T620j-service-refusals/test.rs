//! T620j: `health` shows how many requests of service accounts the server refused. Against the real server program,
//! serving: each refusal a service is answered is counted under that service and its reason, what was done is not
//! counted, the counts fail no check, they start again when the server does, and with no running server the report
//! does not claim there were none. In process: only a service's connection notes its refusals. Unix (the commands
//! reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli::{self, ServiceError};
use crewcraft::service_link::LinkError;
use crewcraft_enroll::InvitationLink;
use crewcraft_proto::frame;
use crewcraft_proto::handshake::{Hello, ServerSide, encode_hello};
use crewcraft_proto::request::{Request, encode_request};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::session::Session;
use serde_json::{Value, json};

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
        let path = std::env::temp_dir().join(format!("cc620j{}-{}", std::process::id(), nonce % 1_000_000_000));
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

/// `serve`, running. Dropping it stops it.
struct Serving {
    child: Child,
    _lines: Receiver<String>,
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

/// Run `health`: whether it succeeded, and the one line of JSON it printed.
fn health(data: &Path) -> (bool, Value) {
    let output = server(&["health", path(data)]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "one line of JSON: {text:?} {}", String::from_utf8_lossy(&output.stderr));
    (output.status.success(), serde_json::from_str(&text).unwrap())
}

#[test]
fn health_shows_the_refusals_of_each_service_by_reason() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    for service in ["billing", "ledger"] {
        succeeded(&server(&["service", d, service, "--invitation-file", path(&file(service))]));
    }
    succeeded(&server(&["room", d, OWNER, "Invoices"]));
    succeeded(&server(&["room", d, OWNER, "Orders"]));
    for service in ["billing", "ledger"] {
        succeeded(&server(&["service-join", d, service, "invoices", OWNER]));
    }

    // With no server running, nothing is known about refusals, and the report does not say there were none.
    let (ok, report) = health(&data);
    assert!(!ok && report.get("service_refusals").is_none() && report.get("service_refusals_not_shown").is_none(), "{report}");

    let serving = Serving::start(&data);
    let (billing, ledger) = (file("store-b"), file("store-l"));
    service_cli::enroll(&invitation(&file("billing")), &billing, "host-1", WAIT).unwrap();
    service_cli::enroll(&invitation(&file("ledger")), &ledger, "host-2", WAIT).unwrap();
    let post = |store: &Path, room: &str, key: &str, text: &str| service_cli::post(store, room, key, text, WAIT);
    let refusals = || {
        let (ok, report) = health(&data);
        assert!(ok && report["status"] == "ok" && report["service_refusals_not_shown"] == 0, "{report}");
        report["service_refusals"].clone()
    };

    // A running server that refused nothing says so.
    assert_eq!(refusals(), json!({}));

    // What a service was allowed to do is not counted: a check, a post, the same post found again.
    service_cli::check(&billing, WAIT).unwrap();
    assert!(!post(&billing, "invoices", "inv-1", "Invoice 1 is paid").unwrap().found);
    assert!(post(&billing, "invoices", "inv-1", "Invoice 1 is paid").unwrap().found);
    assert_eq!(refusals(), json!({}));

    // Each refusal is counted under its service and its reason: a room the service is not in (twice), another text
    // for a key already used, and a request no service may make.
    for _ in 0..2 {
        assert_eq!(post(&billing, "orders", "ord-1", "Order 1 shipped"), Err(ServiceError::NotPosted(E_NO_SUCH_ROOM)));
    }
    assert_eq!(post(&billing, "invoices", "inv-1", "Invoice 1 is overdue"), Err(ServiceError::NotPosted(E_CONFLICT)));
    let asked = service_cli::connect(&billing, WAIT).unwrap().request(&Request::ListRooms);
    assert_eq!(asked, Err(LinkError::Refused(E_NOT_ALLOWED)));
    assert_eq!(refusals(), json!({"billing": {"no_such_room": 2, "conflict": 1, "not_allowed": 1}}));

    // Another service's refusals are its own, and what it did right adds nothing to anyone's.
    assert!(!post(&ledger, "invoices", "inv-1", "Ledger closed").unwrap().found);
    assert_eq!(post(&ledger, "orders", "ord-1", "Order 1 shipped"), Err(ServiceError::NotPosted(E_NO_SUCH_ROOM)));
    assert_eq!(refusals(), json!({"billing": {"no_such_room": 2, "conflict": 1, "not_allowed": 1}, "ledger": {"no_such_room": 1}}));

    // The counts are since the server started: a server started again starts again.
    drop(serving);
    let _serving = Serving::start(&data);
    assert_eq!(refusals(), json!({}));
    assert_eq!(post(&ledger, "orders", "ord-1", "Order 1 shipped"), Err(ServiceError::NotPosted(E_NO_SUCH_ROOM)));
    assert_eq!(refusals(), json!({"ledger": {"no_such_room": 1}}));
}

#[test]
fn only_a_services_connection_notes_its_refusals() {
    let scratch = Scratch::new();
    let mut rooms = DurableServer::open(&scratch.0.join("journal")).unwrap();
    let room = rooms.create_room(OWNER, "Invoices").unwrap();
    rooms.add_member(&room, OWNER, "service:billing", Role::Member).unwrap();

    let side = || ServerSide { min_version: 1, max_version: 1, features: u32::MAX, name: "test".to_owned() };
    let hello =
        frame::encode(&encode_hello(&Hello { min_version: 1, max_version: 1, features: u32::MAX, client: "test".to_owned() }).unwrap()).unwrap();
    let ask = |id: u32, request: &Request| frame::encode(&encode_request(id, request).unwrap()).unwrap();
    let post = |room: &str| Request::ServicePost { room: room.to_owned(), key: "inv-1".to_owned(), text: "Invoice 1 is paid".to_owned() };

    // A person is refused the same way and nothing is kept for it: nobody would ever take it.
    let mut person = Session::new(OWNER, side());
    person.receive_durable(&mut rooms, &hello, 0).unwrap();
    for (id, request) in [(1, post(&room)), (2, Request::Post { room: "nowhere".to_owned(), text: "hello".to_owned() })] {
        assert!(!person.receive_durable(&mut rooms, &ask(id, &request), 0).unwrap().is_empty());
    }
    assert_eq!(person.take_refusals(), Vec::<u16>::new());

    // A service: the request it may not make and the post that is refused, in the order they were answered, and each
    // once.
    let mut service = Session::new("service:billing", side()).for_service();
    service.receive_durable(&mut rooms, &hello, 0).unwrap();
    assert_eq!(service.take_refusals(), Vec::<u16>::new());
    let mut asked = ask(1, &Request::ListRooms);
    asked.extend(ask(2, &post(&room)));
    asked.extend(ask(3, &post("nowhere")));
    service.receive_durable(&mut rooms, &asked, 0).unwrap();
    assert_eq!(service.take_refusals(), vec![E_NOT_ALLOWED, E_NO_SUCH_ROOM]);
    assert_eq!(service.take_refusals(), Vec::<u16>::new());
}
