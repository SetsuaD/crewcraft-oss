//! T620f: a service account posts, exactly once for a key. Against the real server program, serving: a post is made
//! once however often it is asked for, a key stands for one text, keys are each service's own, a service posts only
//! where it is a member, and all of it holds after a restart. Against the room store: a key outlives its message, and
//! finding a message takes nothing from the post limit. In process: only a service's connection may post as one.
//! Against a scripted server: the client takes only the posted frame for its own request. And the text the command
//! posts is what it was given, without the line ends at its end. Unix (the commands reach a running server over its
//! control socket).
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

use crewcraft::service_cli::{self, Posted, ServiceError};
use crewcraft::service_link::{LinkError, ServiceLink};
use crewcraft_enroll::InvitationLink;
use crewcraft_proto::frame;
use crewcraft_proto::handshake::{Hello, Reply, ServerSide, encode_hello, encode_reply};
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::request::{Request, Response, decode_response, encode_request, encode_response};
use crewcraft_proto::service_post::{decode_posted, encode_posted};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_BAD_KEY, E_BAD_TEXT, E_CONFLICT, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::{DurableError, DurableServer};
use crewcraft_server_core::room::{Role, RoomError};
use crewcraft_server_core::room_service::{EventKind, ServiceError as RoomServiceError};
use crewcraft_server_core::server::{POST_BURST, ServerError};
use crewcraft_server_core::service_post::{Posted as StorePosted, ServicePostError};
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
        let path = std::env::temp_dir().join(format!("cc620f{}-{}", std::process::id(), nonce % 1_000_000_000));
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

/// Who posted in `room`, oldest first, and how far its log has come, read from the stopped server's data.
fn posts(data: &Path, room: &str) -> (Vec<(u64, String)>, u64) {
    let (installation, _) = server_install::open(data, wall_ms()).unwrap();
    let room = installation.rooms.server().room(room).unwrap();
    let Since::Events(events) = room.sync(OWNER, 0).unwrap() else { panic!("the room's log has a gap") };
    let posted = events.into_iter().filter(|(_, event)| event.kind == EventKind::Posted).map(|(cursor, event)| (cursor, event.actor));
    (posted.collect(), room.head())
}

#[test]
fn a_service_posts_once_for_a_key_however_often_it_asks() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    for service in ["billing", "ledger"] {
        succeeded(&server(&["service", d, service, "--invitation-file", path(&file(service))]));
    }
    assert_eq!(succeeded(&server(&["room", d, OWNER, "Invoices"])), "Room invoices\n");
    assert_eq!(succeeded(&server(&["room", d, OWNER, "Orders"])), "Room orders\n");
    for service in ["billing", "ledger"] {
        succeeded(&server(&["service-join", d, service, "invoices", OWNER]));
    }

    let serving = Serving::start(&data);
    let (billing, ledger) = (file("store-b"), file("store-l"));
    service_cli::enroll(&invitation(&file("billing")), &billing, "host-1", WAIT).unwrap();
    service_cli::enroll(&invitation(&file("ledger")), &ledger, "host-2", WAIT).unwrap();
    let post = |store: &Path, room: &str, key: &str, text: &str| service_cli::post(store, room, key, text, WAIT);

    let first = post(&billing, "invoices", "inv-1", "Invoice 1 is paid").unwrap();
    assert!(!first.found);
    // Asked again, as after an answer that was lost: the first message, and no second one.
    assert_eq!(post(&billing, "invoices", "inv-1", "Invoice 1 is paid"), Ok(Posted { cursor: first.cursor, found: true }));
    // A key stands for one text.
    assert_eq!(post(&billing, "invoices", "inv-1", "Invoice 1 is overdue"), Err(ServiceError::NotPosted(E_CONFLICT)));
    // Another key is another message.
    let second = post(&billing, "invoices", "inv-2", "Invoice 1 is paid").unwrap();
    assert!(!second.found && second.cursor > first.cursor);
    // Keys are each service's own.
    let other = post(&ledger, "invoices", "inv-1", "Ledger closed").unwrap();
    assert!(!other.found && other.cursor > second.cursor);

    // A room the service is not in and a room that is not there are refused alike, with a key that was used or not.
    for room in ["orders", "nowhere"] {
        for key in ["inv-1", "inv-9"] {
            assert_eq!(post(&billing, room, key, "Invoice 1 is paid"), Err(ServiceError::NotPosted(E_NO_SUCH_ROOM)), "{room} {key}");
        }
    }
    assert_eq!(post(&billing, "invoices", "two words", "text"), Err(ServiceError::NotPosted(E_BAD_KEY)));
    assert_eq!(post(&billing, "invoices", "inv-3", ""), Err(ServiceError::NotPosted(E_BAD_TEXT)));
    assert_eq!(post(&billing, "invoices", "", "text"), Err(ServiceError::Link(LinkError::Unsendable)));

    // On one connection: a post, then the next request is answered; and a plain post is still not a service's to ask.
    let mut link = service_cli::connect(&billing, WAIT).unwrap();
    assert_eq!(link.post("invoices", "inv-2", "Invoice 1 is paid"), Ok((second.cursor, true)));
    link.ping().unwrap();
    assert_eq!(link.request(&Request::Post { room: "invoices".to_owned(), text: "plain".to_owned() }), Err(LinkError::Refused(E_NOT_ALLOWED)));
    drop(link);
    serving.terminate();

    // Three messages, each by its service, and nothing else.
    let made =
        [(first.cursor, "service:billing".to_owned()), (second.cursor, "service:billing".to_owned()), (other.cursor, "service:ledger".to_owned())];
    assert_eq!(posts(&data, "invoices"), (made.to_vec(), other.cursor));
    assert!(posts(&data, "orders").0.is_empty());
    // The message is found by its words, as any message is.
    let (installation, _) = server_install::open(&data, wall_ms()).unwrap();
    assert!(installation.rooms.search(OWNER, "overdue", 10).is_empty());
    let found: Vec<u64> = installation.rooms.search(OWNER, "closed", 10).into_iter().map(|hit| hit.cursor).collect();
    assert_eq!(found, [other.cursor]);
    drop(installation);

    // After a restart the keys are still taken, by the same messages.
    let serving = Serving::start(&data);
    assert_eq!(post(&billing, "invoices", "inv-1", "Invoice 1 is paid"), Ok(Posted { cursor: first.cursor, found: true }));
    assert_eq!(post(&billing, "invoices", "inv-1", "Invoice 1 is overdue"), Err(ServiceError::NotPosted(E_CONFLICT)));
    assert_eq!(post(&ledger, "invoices", "inv-1", "Ledger closed"), Ok(Posted { cursor: other.cursor, found: true }));
    // Out of the room, a service is told nothing about it, what its own keys made included.
    succeeded(&server(&["service-leave", d, "billing", "invoices", OWNER]));
    assert_eq!(post(&billing, "invoices", "inv-1", "Invoice 1 is paid"), Err(ServiceError::NotPosted(E_NO_SUCH_ROOM)));
    serving.terminate();
    assert_eq!(posts(&data, "invoices").0, made);
}

#[test]
fn a_key_outlives_its_message_and_finding_a_message_takes_nothing_from_the_post_limit() {
    const SERVICE: &str = "service:billing";
    let scratch = Scratch::new();
    let journal = scratch.0.join("journal");
    let mut rooms = DurableServer::open(&journal).unwrap();
    let room = rooms.create_room(OWNER, "Invoices").unwrap();
    rooms.add_member(&room, OWNER, SERVICE, Role::Member).unwrap();
    rooms.add_member(&room, OWNER, "service:ledger", Role::Member).unwrap();

    let first = rooms.service_post(&room, SERVICE, "inv-1", "Invoice 1 is paid", 0).unwrap();
    assert!(!first.found);
    // A moderator removes the message. A retry does not bring it back.
    rooms.delete(&room, OWNER, first.cursor).unwrap();
    let head = rooms.server().room(&room).unwrap().head();
    let again = StorePosted { cursor: first.cursor, found: true };
    assert_eq!(rooms.service_post(&room, SERVICE, "inv-1", "Invoice 1 is paid", 0), Ok(again));
    assert_eq!(rooms.server().room(&room).unwrap().head(), head);

    // Post until the limit refuses, all in one moment. Bounded: the burst is `POST_BURST` posts.
    let limited = ServicePostError::Durable(DurableError::Server(ServerError::RateLimited));
    let mut made = Vec::new();
    let refused_key = loop {
        let key = format!("burst-{}", made.len());
        match rooms.service_post(&room, SERVICE, &key, "one of many", 0) {
            Ok(posted) => made.push((key, posted.cursor)),
            Err(error) => {
                assert_eq!(error, limited);
                break key;
            }
        }
        assert!(made.len() <= POST_BURST as usize, "the limit never refused");
    };
    assert!(!made.is_empty());
    let head = rooms.server().room(&room).unwrap().head();
    // A message that is there is still found, and a taken key still refused as taken: neither is a post.
    assert_eq!(rooms.service_post(&room, SERVICE, "inv-1", "Invoice 1 is paid", 0), Ok(again));
    assert_eq!(rooms.service_post(&room, SERVICE, "inv-1", "another text", 0), Err(ServicePostError::Conflict));
    // The refused post left no key behind: later, the same key posts.
    let later = rooms.service_post(&room, SERVICE, &refused_key, "one of many", 60_000).unwrap();
    assert!(!later.found && later.cursor > head);
    // A service that is not in the room learns nothing of its keys, and another service's key is its own.
    let not_member = ServicePostError::Durable(DurableError::Server(ServerError::Service(RoomServiceError::Room(RoomError::NotMember))));
    assert_eq!(rooms.service_post(&room, "service:stranger", "inv-1", "Invoice 1 is paid", 60_000), Err(not_member));
    assert_eq!(rooms.service_post(&room, SERVICE, "no key", "text", 60_000), Err(ServicePostError::BadKey));
    let head = rooms.server().room(&room).unwrap().head();
    drop(rooms);

    // Rebuilt from the journal: every key finds the message it made, the deleted one too.
    let mut rooms = DurableServer::open(&journal).unwrap();
    assert_eq!(rooms.server().room(&room).unwrap().head(), head);
    assert_eq!(rooms.service_post(&room, SERVICE, "inv-1", "Invoice 1 is paid", 120_000), Ok(again));
    assert_eq!(rooms.service_post(&room, SERVICE, "inv-1", "another text", 120_000), Err(ServicePostError::Conflict));
    for (key, cursor) in made.iter().chain([&(refused_key, later.cursor)]) {
        assert_eq!(rooms.service_post(&room, SERVICE, key, "one of many", 120_000), Ok(StorePosted { cursor: *cursor, found: true }), "{key}");
    }
    assert_eq!(rooms.server().room(&room).unwrap().head(), head);
    let other = rooms.service_post(&room, "service:ledger", "inv-1", "Invoice 1 is paid", 120_000).unwrap();
    assert!(!other.found && other.cursor > head);
}

/// The payloads of the frames in `bytes`.
fn frames(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut rest = bytes;
    let mut out = Vec::new();
    while let Some(read) = frame::read_frame(&mut rest, frame::MAX_FRAME).unwrap() {
        out.push(read.payload().to_vec());
    }
    out
}

#[test]
fn only_a_services_connection_may_post_as_a_service() {
    let scratch = Scratch::new();
    let mut rooms = DurableServer::open(&scratch.0.join("journal")).unwrap();
    let room = rooms.create_room(OWNER, "Invoices").unwrap();
    rooms.add_member(&room, OWNER, "service:billing", Role::Member).unwrap();
    let head = rooms.server().room(&room).unwrap().head();

    // Whatever features the client asked for, of a server that has them all.
    let side = || ServerSide { min_version: 1, max_version: 1, features: u32::MAX, name: "test".to_owned() };
    let hello =
        frame::encode(&encode_hello(&Hello { min_version: 1, max_version: 1, features: u32::MAX, client: "test".to_owned() }).unwrap()).unwrap();
    let ask = |id: u32| {
        let request = Request::ServicePost { room: room.clone(), key: "inv-1".to_owned(), text: "Invoice 1 is paid".to_owned() };
        frame::encode(&encode_request(id, &request).unwrap()).unwrap()
    };

    // A person who is in the room, an owner even.
    let mut person = Session::new(OWNER, side());
    person.receive_durable(&mut rooms, &hello, 0).unwrap();
    let answer = frames(&person.receive_durable(&mut rooms, &ask(1), 0).unwrap());
    assert_eq!(answer.len(), 1);
    assert_eq!(decode_response(&answer[0]).unwrap(), (1, Response::Error { code: E_NOT_ALLOWED, detail: String::new() }));
    assert_eq!(rooms.server().room(&room).unwrap().head(), head);

    // The service: the answer and then the posted frame, both for the request's id; and again, found.
    let mut service = Session::new("service:billing", side()).for_service();
    service.receive_durable(&mut rooms, &hello, 0).unwrap();
    let mut cursors = Vec::new();
    for (id, found) in [(1, false), (2, true)] {
        let answer = frames(&service.receive_durable(&mut rooms, &ask(id), 0).unwrap());
        assert_eq!(answer.len(), 2);
        let (answered, Response::Ok { cursor }) = decode_response(&answer[0]).unwrap() else { panic!("refused") };
        assert_eq!((answered, decode_posted(&answer[1]).unwrap()), (id, (id, found)));
        cursors.push(cursor);
    }
    assert!(cursors[0] > head && cursors[1] == cursors[0]);
    assert_eq!(rooms.server().room(&room).unwrap().head(), cursors[0]);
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
fn the_client_takes_only_the_posted_frame_for_its_own_request() {
    let welcome = encode_reply(&Reply::Welcome { version: 1, features: 0, server: "test".to_owned() }).unwrap();
    let ok = |id: u32, cursor: u64| encode_response(id, &Response::Ok { cursor }).unwrap();
    let refusal = encode_response(4, &Response::Error { code: E_CONFLICT, detail: String::new() }).unwrap();
    let script = [welcome, ok(1, 7), encode_posted(1, false), ok(2, 7), encode_posted(2, true), ok(3, 8), encode_posted(9, false), refusal, ok(5, 9)];
    let mut link = ServiceLink::open(scripted(&script)).unwrap();
    assert_eq!(link.post("invoices", "inv-1", "text"), Ok((7, false)));
    assert_eq!(link.post("invoices", "inv-1", "text"), Ok((7, true)));
    // A posted frame for a request this connection did not make.
    assert_eq!(link.post("invoices", "inv-2", "text"), Err(LinkError::Protocol));
    // A refusal has no frame after it.
    assert_eq!(link.post("invoices", "inv-1", "other"), Err(LinkError::Refused(E_CONFLICT)));
    // An answer, and then silence where the posted frame should be.
    assert_eq!(link.post("invoices", "inv-3", "text"), Err(LinkError::Closed));
}

#[test]
fn the_text_to_post_is_what_was_given_without_the_line_ends_at_its_end() {
    let read = |bytes: &[u8]| service_cli::read_text(&mut Cursor::new(bytes.to_vec()));
    assert_eq!(read(b"Invoice 1\n is paid\r\n\n"), Ok("Invoice 1\n is paid".to_owned()));
    assert_eq!(read(b""), Ok(String::new()));
    // As long as a message may be, with the line end a shell adds; and one byte more than that.
    let longest = "x".repeat(MAX_BODY);
    assert_eq!(read(format!("{longest}\r\n").as_bytes()), Ok(longest.clone()));
    assert_eq!(read(format!("{longest}y\r\n").as_bytes()), Err(ServiceError::TextTooLong));
    assert_eq!(read(&[b'a', 0xff]), Err(ServiceError::ReadText(io::ErrorKind::InvalidData)));
}
