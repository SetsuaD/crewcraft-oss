//! T620e: a service account's own connection. Against the real server program, serving: an enrolled service is
//! answered without signing in, and only what is on its allow-list, whatever room it is in; the server stops answering
//! an open connection at the next request after the device is revoked or the service removed. The operator's
//! `service-join` and `service-leave`, stopped and serving, are the only way a service gets into a room. In process:
//! the allow-list holds whatever features the client asked for. Against a scripted server: the client takes only the
//! answer to what it asked. Unix (the commands reach a running server over
//! its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::device_store::DeviceStore;
use crewcraft::service_cli::{self, PROFILE, ServiceError};
use crewcraft::service_link::{LinkError, ServiceLink};
use crewcraft_enroll::InvitationLink;
use crewcraft_proto::frame;
use crewcraft_proto::handshake::{Hello, Reply, ServerSide, decode_reply, encode_hello, encode_reply};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{Request, Response, decode_response, encode_request, encode_response};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::server::Server;
use crewcraft_server_core::session::Session;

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
        let path = std::env::temp_dir().join(format!("cc620e{}-{}", std::process::id(), nonce % 1_000_000_000));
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

/// The invitation in a file the server wrote, read the way `crewcraft service enroll` reads it.
fn invitation(file: &Path) -> InvitationLink {
    service_cli::read_invitation(&mut File::open(file).unwrap()).unwrap()
}

/// The command failed, said `why`, and printed nothing as done.
fn refused(output: &Output, why: &str) {
    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success() && stderr.contains(why), "expected a refusal saying {why:?}\nstdout {stdout}\nstderr {stderr}");
}

/// Who is in `room` and how far its log has come, read from the stopped server's data.
fn room_state(data: &Path, room: &str) -> (Vec<String>, u64) {
    let (installation, _) = server_install::open(data, wall_ms()).unwrap();
    let room = installation.rooms.server().room(room).unwrap();
    (room.members().into_iter().map(|(member, _)| member).collect(), room.head())
}

#[test]
fn a_service_is_answered_without_signing_in_and_only_what_it_may_ask() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    succeeded(&server(&["service", d, "billing", "--invitation-file", path(&file("billing.txt"))]));
    assert_eq!(succeeded(&server(&["room", d, OWNER, "Invoices"])), "Room invoices\n");
    // In the room, so that what follows is refused by the allow-list and not for want of membership.
    succeeded(&server(&["service-join", d, "billing", "invoices", OWNER]));
    let before = room_state(&data, "invoices");
    assert_eq!(before.0, [OWNER, "service:billing"]);

    let serving = Serving::start(&data);
    service_cli::enroll(&invitation(&file("billing.txt")), &file("store"), "host-1", WAIT).unwrap();
    succeeded(&server(&["service-code", d, "billing", "--invitation-file", path(&file("billing-2.txt"))]));
    service_cli::enroll(&invitation(&file("billing-2.txt")), &file("store-2"), "host-2", WAIT).unwrap();

    // The certificate is the credential: nothing is signed in, and the server answers.
    assert_eq!(service_cli::check(&file("store"), WAIT), Ok("service:billing".to_owned()));
    // A store folder that is not there is not made.
    assert_eq!(service_cli::check(&file("nowhere"), WAIT), Err(ServiceError::NoStore));
    assert!(!file("nowhere").exists());

    // Everything but the ping is refused, and the connection goes on.
    let mut link = service_cli::connect(&file("store"), WAIT).unwrap();
    let asked = [
        Request::ListRooms,
        Request::Sync { room: "invoices".to_owned(), cursor: 0 },
        Request::Post { room: "invoices".to_owned(), text: "an invoice".to_owned() },
        Request::RenewCertificate { csr: vec![1] },
    ];
    for request in &asked {
        assert_eq!(link.request(request), Err(LinkError::Refused(E_NOT_ALLOWED)), "{request:?}");
    }
    link.ping().unwrap();

    // A sign-in question on a service's connection gets no answer at all.
    let device = DeviceStore::open(&file("store")).unwrap().load(PROFILE).unwrap();
    assert!(device.endpoint().begin_external(device.identity().unwrap()).is_err());

    // Revoked: the connection that was open stops at its next request, and no new one is answered. The service's
    // other device goes on.
    let mut second = service_cli::connect(&file("store-2"), WAIT).unwrap();
    succeeded(&server(&["service-revoke", d, "billing", "1"]));
    assert_eq!(link.ping(), Err(LinkError::Closed));
    assert!(service_cli::check(&file("store"), WAIT).is_err());
    second.ping().unwrap();
    // Removed: so does every device of it.
    succeeded(&server(&["service-remove", d, "billing"]));
    assert_eq!(second.ping(), Err(LinkError::Closed));
    assert!(service_cli::check(&file("store-2"), WAIT).is_err());
    serving.terminate();

    // Nothing a refused request asked for happened: the room's one event since is the removed service leaving it
    // (task T620i).
    assert_eq!(room_state(&data, "invoices"), (vec![OWNER.to_owned()], before.1 + 1));
}

/// Everyone is known: the room store is asked directly, with no account store beside it.
struct Everyone;

impl People for Everyone {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople { people: Vec::new(), more: false }
    }
}

#[test]
fn only_the_operators_commands_put_a_service_in_a_room() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    let (join, leave) = (
        |name: &str, room: &str, owner: &str| server(&["service-join", d, name, room, owner]),
        |name: &str, room: &str| server(&["service-leave", d, name, room, OWNER]),
    );
    succeeded(&server(&["service", d, "billing", "--invitation-file", path(&file("billing.txt"))]));
    succeeded(&server(&["service", d, "ledger", "--invitation-file", path(&file("ledger.txt"))]));
    assert_eq!(succeeded(&server(&["room", d, OWNER, "Invoices"])), "Room invoices\n");
    let notes = {
        let (mut installation, _) = server_install::open(&data, wall_ms()).unwrap();
        installation.rooms.open_direct(OWNER, "", &Everyone, wall_ms()).unwrap()
    };

    // With the server stopped.
    refused(&join("nosuch", "invoices", OWNER), "there is no service named nosuch");
    refused(&join("billing", "nowhere", OWNER), "there is no room nowhere");
    refused(&join("billing", "invoices", "stranger@example.org"), "stranger@example.org is not in invoices");
    refused(&join("billing", &notes, OWNER), "is a direct message");
    assert_eq!(succeeded(&join("billing", "invoices", OWNER)), "Service billing is in invoices.\n");
    refused(&join("billing", "invoices", OWNER), "the service billing is already in invoices");
    // `add-member` takes people only.
    assert!(!server(&["add-member", d, "invoices", OWNER, "service:ledger"]).status.success());
    assert_eq!(room_state(&data, "invoices").0, [OWNER, "service:billing"]);
    assert_eq!(room_state(&data, &notes).0, [OWNER]);
    refused(&leave("ledger", "invoices"), "is not in invoices");
    refused(&leave("nosuch", "invoices"), "there is no service named nosuch");
    assert_eq!(succeeded(&leave("billing", "invoices")), "Service billing is out of invoices.\n");
    assert_eq!(room_state(&data, "invoices").0, [OWNER]);
    // A removed service is out of its rooms (task T620i) and is not put in one again.
    succeeded(&join("ledger", "invoices", OWNER));
    succeeded(&server(&["service-remove", d, "ledger"]));
    assert_eq!(room_state(&data, "invoices").0, [OWNER]);
    refused(&join("ledger", "invoices", OWNER), "there is no service named ledger");
    refused(&leave("ledger", "invoices"), "is not in invoices");

    // The running server answers alike, and what it changed is there after a restart.
    let serving = Serving::start(&data);
    refused(&join("nosuch", "invoices", OWNER), "there is no service named nosuch");
    refused(&join("ledger", "invoices", OWNER), "there is no service named ledger");
    refused(&join("billing", "nowhere", OWNER), "there is no room nowhere");
    refused(&join("billing", "invoices", "stranger@example.org"), "stranger@example.org is not in invoices");
    refused(&join("billing", &notes, OWNER), "is a direct message");
    assert_eq!(succeeded(&join("billing", "invoices", OWNER)), "Service billing is in invoices.\n");
    refused(&join("billing", "invoices", OWNER), "the service billing is already in invoices");
    assert!(!server(&["add-member", d, "invoices", OWNER, "service:billing"]).status.success());
    assert_eq!(succeeded(&leave("billing", "invoices")), "Service billing is out of invoices.\n");
    refused(&leave("billing", "invoices"), "is not in invoices");
    succeeded(&join("billing", "invoices", OWNER));
    serving.terminate();
    assert_eq!(room_state(&data, "invoices").0, [OWNER, "service:billing"]);
    assert_eq!(room_state(&data, &notes).0, [OWNER]);
}

/// The payload of the one frame in `bytes`.
fn one_frame(bytes: &[u8]) -> Vec<u8> {
    let mut rest = bytes;
    let payload = frame::read_frame(&mut rest, frame::MAX_FRAME).unwrap().unwrap().payload().to_vec();
    assert!(rest.is_empty(), "more than one frame");
    payload
}

#[test]
fn what_a_service_may_ask_does_not_depend_on_the_features_it_asked_for() {
    let mut server = Server::new();
    let room = server.create_room(OWNER, "Invoices").unwrap();
    server.add_member(&room, OWNER, "service:billing", Role::Member).unwrap();
    let head = server.room(&room).unwrap().head();

    // A client that asks for every feature, of a server that has them all.
    let side = ServerSide { min_version: 1, max_version: 1, features: u32::MAX, name: "test".to_owned() };
    let mut session = Session::new("service:billing", side).for_service();
    let hello = encode_hello(&Hello { min_version: 1, max_version: 1, features: u32::MAX, client: "test".to_owned() }).unwrap();
    let welcome = session.receive(&mut server, &frame::encode(&hello).unwrap(), 0).unwrap();
    assert!(matches!(decode_reply(&one_frame(&welcome)).unwrap(), Reply::Welcome { features, .. } if features != 0));

    let asked = [
        Request::ListRooms,
        Request::Sync { room: room.clone(), cursor: 0 },
        Request::Post { room: room.clone(), text: "an invoice".to_owned() },
        Request::Delete { room: room.clone(), target: 1 },
    ];
    for (id, request) in (1..).zip(&asked) {
        let answer = session.receive(&mut server, &frame::encode(&encode_request(id, request).unwrap()).unwrap(), 0).unwrap();
        let refusal = (id, Response::Error { code: E_NOT_ALLOWED, detail: String::new() });
        assert_eq!(decode_response(&one_frame(&answer)).unwrap(), refusal, "{request:?}");
        // Nothing is left for the caller to answer later.
        assert!(session.take_renewal().is_none() && session.take_offer().is_none());
    }
    // A certificate request is on the list (task T620h). It is left for the caller, which knows the device.
    let renew = encode_request(8, &Request::RenewCertificate { csr: vec![1] }).unwrap();
    assert!(session.receive(&mut server, &frame::encode(&renew).unwrap(), 0).unwrap().is_empty());
    assert!(session.take_renewal().is_some());
    let answer = session.receive(&mut server, &frame::encode(&encode_request(9, &Request::Ping).unwrap()).unwrap(), 0).unwrap();
    assert_eq!(decode_response(&one_frame(&answer)).unwrap(), (9, Response::Ok { cursor: 0 }));
    assert_eq!(server.room(&room).unwrap().head(), head);
}

/// A server that sends what the test scripted.
struct Scripted(Cursor<Vec<u8>>);

impl Read for Scripted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for Scripted {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn scripted(frames: &[Vec<u8>]) -> Scripted {
    Scripted(Cursor::new(frames.iter().flat_map(|payload| frame::encode(payload).unwrap()).collect()))
}

#[test]
fn the_client_takes_only_the_answer_to_what_it_asked() {
    let welcome = encode_reply(&Reply::Welcome { version: 1, features: 0, server: "test".to_owned() }).unwrap();
    let answer = |id: u32, response: Response| encode_response(id, &response).unwrap();

    let first = answer(1, Response::Ok { cursor: 0 });
    let refusal = answer(2, Response::Error { code: 13, detail: String::new() });
    let another = answer(9, Response::Ok { cursor: 0 });
    let mut link = ServiceLink::open(scripted(&[welcome.clone(), first, refusal, another])).unwrap();
    assert_eq!(link.ping(), Ok(()));
    assert_eq!(link.ping(), Err(LinkError::Refused(13)));
    // An answer to a request this connection did not make.
    assert_eq!(link.ping(), Err(LinkError::Protocol));
    // And then silence.
    assert_eq!(link.ping(), Err(LinkError::Closed));

    // A server of another version, one that says something else, and one that says nothing.
    let other_version = encode_reply(&Reply::Refuse { min_version: 2, max_version: 3 }).unwrap();
    assert_eq!(ServiceLink::open(scripted(&[other_version])).err(), Some(LinkError::Version));
    assert_eq!(ServiceLink::open(scripted(&[vec![0xff; 3]])).err(), Some(LinkError::Protocol));
    assert_eq!(ServiceLink::open(scripted(&[])).err(), Some(LinkError::Closed));
}
