//! T564: a program that can only send an HTTP request posts into a room of a service. Against the real server program: what
//! is sent arrives in the webhook's room and no other, once for a key; an address that is not one, that was removed, or that
//! a web page asks gets no answer at all; the sender learns what was wrong; and nothing is said to be posted while the
//! server is away. Unix (the commands reach a running server over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::service_cli;
use crewcraft::service_webhook::{self, MAX_WEBHOOKS, Note, WebhookError};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const HELPER: &str = "service:helper";
const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    /// Short: a Unix socket path has a small length limit.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cc564{name}{}", std::process::id()));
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

/// With the server stopped, change its rooms as people would from their apps.
fn meanwhile<T>(data: &Path, change: impl FnOnce(&mut DurableServer) -> T) -> T {
    let (mut installation, _) = server_install::open(data, wall_ms()).unwrap();
    change(&mut installation.rooms)
}

/// Ana's rooms "Hours" and "Lunch" with the service in each, the server that has them, and the store of the
/// enrolled service, which may read them.
struct Fixture {
    data: PathBuf,
    store: PathBuf,
    serving: Option<Serving>,
    _scratch: Scratch,
}

const HOURS: &str = "hours";
const LUNCH: &str = "lunch";

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let data = scratch.0.join("data");
        // The recorded listen address cannot be port zero.
        let listen = format!("127.0.0.1:{}", port::free_port()).parse().unwrap();
        drop(server_install::create(&data, &ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen }, wall_ms()).unwrap());
        let invitation = scratch.0.join("invitation");
        server("service", &data, &["helper", "--invitation-file", invitation.to_str().unwrap()]).unwrap();
        let store = scratch.0.join("store");
        let mut fixture = Self { data, store, serving: None, _scratch: scratch };
        fixture.away(|rooms| {
            for name in ["Hours", "Lunch"] {
                let room = rooms.create_room(ANA, name).unwrap();
                rooms.post(&room, ANA, "from before", wall_ms()).unwrap();
                rooms.add_member(&room, ANA, HELPER, Role::Member).unwrap();
            }
            for room in [HOURS, LUNCH] {
                assert!(rooms.let_service_read(room, ANA, HELPER, true, wall_ms()).unwrap());
            }
        });
        let link = service_cli::read_invitation(&mut File::open(&invitation).unwrap()).unwrap();
        service_cli::enroll(&link, &fixture.store, "host-1", WAIT).unwrap();
        fixture
    }

    /// Change the rooms as people would from their apps, with the server stopped, and start it again.
    fn away<T>(&mut self, change: impl FnOnce(&mut DurableServer) -> T) -> T {
        self.serving = None;
        let done = meanwhile(&self.data, change);
        self.serving = Some(Serving::start(&self.data));
        done
    }
}

impl Fixture {
    /// Listen as `service webhook ... listen` does, and what it noted.
    fn listen(&self) -> (SocketAddr, Receiver<Note>) {
        let listener = service_webhook::listen("127.0.0.1:0".parse().unwrap(), false).unwrap();
        let address = listener.local_addr().unwrap();
        let (told, notes) = mpsc::channel();
        let store = self.store.clone();
        thread::spawn(move || service_webhook::serve(&listener, &store, WAIT, move |note| drop(told.send(note))));
        assert_eq!(notes.recv_timeout(WAIT).unwrap(), Note::Admitted);
        (address, notes)
    }

    fn add(&self, name: &str, room: &str, places: &[&str]) -> String {
        let places: Vec<String> = places.iter().map(|place| (*place).to_owned()).collect();
        service_webhook::add(&self.store, name, room, &places).unwrap()
    }

    /// The texts in `room`, which the service may read.
    fn texts(&self, room: &str) -> Vec<String> {
        let (read, _) = service_cli::read_keeping(&self.store, room, 0, WAIT).unwrap();
        read.page.rows.iter().filter(|row| row.author == HELPER).map(|row| row.text.clone()).collect()
    }
}

/// Send these bytes and read all that comes back until the connection closes.
fn send_raw(to: SocketAddr, bytes: &[u8]) -> String {
    let mut stream = TcpStream::connect(to).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let _ = stream.write_all(bytes);
    let _ = stream.shutdown(Shutdown::Write);
    let mut answer = Vec::new();
    match stream.read_to_end(&mut answer) {
        Ok(_) => {}
        // Closed while something of the request was still unread.
        Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset),
    }
    String::from_utf8(answer).unwrap()
}

/// POST `body` to the address that ends in `end`: the status and what was said, or nothing when there is no answer.
fn post(to: SocketAddr, end: &str, headers: &str, body: &str) -> Option<(u16, Value)> {
    let answer = send_raw(to, format!("POST /{end} HTTP/1.1\r\nHost: x\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
    if answer.is_empty() {
        return None;
    }
    let (head, said) = answer.split_once("\r\n\r\n").unwrap();
    Some((head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(said).unwrap()))
}

fn status(answer: Option<(u16, Value)>) -> Option<u16> {
    answer.map(|(status, _)| status)
}

const JSON: &str = "Content-Type: application/json; charset=utf-8\r\n";

#[test]
fn what_is_sent_is_posted_in_the_webhooks_room() {
    let fixture = Fixture::new("sent");
    let (hours, lunch) = (fixture.add("hours", HOURS, &[]), fixture.add("lunch", LUNCH, &["/meal/name", "/meal/price", "/nothing"]));
    let (at, _notes) = fixture.listen();
    let (code, said) = post(at, &hours, "", "2h at Smith\n").unwrap();
    assert_eq!((code, &said["found"]), (200, &json!(false)));
    assert_eq!(status(post(at, &hours, JSON, &json!({ "text": "and 1h\nat Jones", "user": "x" }).to_string())), Some(200));
    let meal = json!({ "text": "not this", "meal": { "name": "Soup", "price": 4 } }).to_string();
    assert_eq!(status(post(at, &lunch, "Content-Type: application/vnd.meal+json\r\n", &meal)), Some(200));
    let chunks = format!("POST /{hours}?from=x HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nin c\r\n5\r\nhunks\r\n0\r\n\r\n");
    assert!(send_raw(at, chunks.as_bytes()).starts_with("HTTP/1.1 200 "));
    assert_eq!(fixture.texts(HOURS), ["2h at Smith", "and 1h\nat Jones", "in chunks"]);
    assert_eq!(fixture.texts(LUNCH), ["Soup\n4"]);
}

#[test]
fn only_the_address_that_was_made_is_answered() {
    let fixture = Fixture::new("dark");
    let end = fixture.add("hours", HOURS, &[]);
    let (at, _notes) = fixture.listen();
    let kept = fs::read_to_string(fixture.store.join("webhooks.json")).unwrap();
    assert!(kept.contains(HOURS) && !kept.contains(&end), "who reads the file cannot post");
    let hash = service_webhook_hash(&kept);
    let other_end: String = end.chars().rev().collect();
    for wrong in ["", "hours", hash.as_str(), &end[1..], &other_end, &format!("x/{end}")] {
        assert_eq!(post(at, wrong, "", "hello"), None, "{wrong}");
    }
    for page in ["Origin: https://example.org\r\n", "Sec-Fetch-Site: cross-site\r\n"] {
        assert_eq!(post(at, &end, page, "hello"), None, "{page}");
    }
    assert_eq!(send_raw(at, b"hello\r\n\r\n"), "");
    assert_eq!(send_raw(at, b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"), "");
    assert_eq!(fixture.texts(HOURS), [""; 0]);

    // One that sends nothing holds up nobody.
    let _quiet = TcpStream::connect(at).unwrap();
    assert_eq!(status(post(at, &end, "", "hello")), Some(200));
    service_webhook::remove(&fixture.store, "hours").unwrap();
    assert_eq!(post(at, &end, "", "again"), None, "removed while it is listened for");
    assert_eq!(fixture.texts(HOURS), ["hello"]);
}

fn service_webhook_hash(kept: &str) -> String {
    serde_json::from_str::<Value>(kept).unwrap()["webhooks"][0]["hash"].as_str().unwrap().to_owned()
}

#[test]
fn a_message_sent_again_with_its_key_is_there_once() {
    let mut fixture = Fixture::new("again");
    // Whoever starts it while the server is away is told at once, not with the first message that is lost.
    fixture.serving = None;
    let (told, early) = mpsc::channel();
    let (nobody, store) = (service_webhook::listen("127.0.0.1:0".parse().unwrap(), false).unwrap(), fixture.store.clone());
    thread::spawn(move || service_webhook::serve(&nobody, &store, WAIT, move |note| drop(told.send(note))));
    assert!(matches!(early.recv_timeout(WAIT).unwrap(), Note::NotAdmitted(_)));
    fixture.away(|_| ());
    let (one, other) = (fixture.add("one", HOURS, &[]), fixture.add("other", HOURS, &[]));
    let (at, notes) = fixture.listen();
    let key = "Idempotency-Key: build 7, a key that is longer than the sixty-four characters a service may use itself\r\n";
    fixture.serving = None;
    assert_eq!(status(post(at, &one, key, "failed")), Some(503));
    assert!(matches!(notes.recv_timeout(WAIT).unwrap(), Note::Used(name, Err(_)) if name == "one"));
    fixture.away(|_| ());
    let (code, first) = post(at, &one, key, "failed").unwrap();
    assert_eq!(code, 200);
    assert_eq!(post(at, &one, key, "failed"), Some((200, json!({ "message": first["message"], "found": true }))));
    assert_eq!(status(post(at, &one, key, "mended")), Some(409));
    assert_eq!(status(post(at, &other, key, "mended")), Some(200), "another webhook's key is another key");
    // Without one, or with an empty one, each is a message.
    for headers in ["", "", "Idempotency-Key: \r\n", "Idempotency-Key: \r\n"] {
        assert_eq!(status(post(at, &one, headers, "tick")), Some(200));
    }
    assert_eq!(fixture.texts(HOURS), ["failed", "mended", "tick", "tick", "tick", "tick"]);
}

#[test]
fn a_sender_learns_what_is_wrong_and_nothing_about_the_server() {
    let mut fixture = Fixture::new("wrong");
    let (hours, nowhere) = (fixture.add("hours", HOURS, &["/a/b"]), fixture.add("nowhere", "no-such-room", &[]));
    let (at, notes) = fixture.listen();
    let long = "x".repeat(20_000);
    let huge = "x".repeat(300_000);
    let cases = [
        (&hours, "", " \n", 400),
        (&hours, "", long.as_str(), 400),
        (&hours, "", huge.as_str(), 413),
        (&hours, "Content-Type: application/x-www-form-urlencoded\r\n", "text=hello", 415),
        (&hours, JSON, "{", 400),
        (&hours, JSON, "{\"text\":\"not there\"}", 400),
        (&hours, JSON, "{\"a\":{\"b\":{}}}", 400),
        (&nowhere, "", "hello", 403),
    ];
    for (end, headers, body, code) in cases {
        let (answered, said) = post(at, end, headers, body).unwrap();
        assert_eq!(answered, code, "{said}");
        assert!(!said["error"].as_str().unwrap().is_empty());
        assert!(matches!(notes.recv_timeout(WAIT).unwrap(), Note::Used(_, Err(_))));
    }
    let get = send_raw(at, format!("GET /{hours} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes());
    assert!(get.starts_with("HTTP/1.1 405 ") && get.contains("\r\nAllow: POST\r\n"), "{get}");
    fixture.serving = None;
    let (code, said) = post(at, &hours, "", "hello").unwrap();
    assert_eq!(code, 503);
    assert!(said["error"].as_str().unwrap().contains("send it again"), "{said}");
    fixture.away(|_| ());
    assert_eq!(fixture.texts(HOURS), [""; 0]);
}

#[test]
fn webhooks_are_kept_by_name_and_listened_for_on_this_computer_alone() {
    let store = Scratch::new("kept");
    let add = |name: &str, room: &str, place: Option<&str>| {
        let places: Vec<String> = place.iter().map(|place| (*place).to_owned()).collect();
        service_webhook::add(&store.0, name, room, &places)
    };
    let names = || -> Vec<String> { service_webhook::list(&store.0).unwrap().into_iter().map(|webhook| webhook.name).collect() };
    assert_eq!(names(), [""; 0]);
    let first = add("b", HOURS, None).unwrap();
    assert_ne!(add("a", HOURS, Some("/x")).unwrap(), first);
    assert_eq!(add("a", LUNCH, None), Err(WebhookError::Taken));
    for name in ["", "a b", "a/b", &"x".repeat(65)] {
        assert_eq!(add(name, HOURS, None), Err(WebhookError::BadName), "{name}");
    }
    assert_eq!(add("c", "", None), Err(WebhookError::BadRoom));
    assert_eq!(add("c", HOURS, Some("text")), Err(WebhookError::BadPlace));
    assert_eq!(names(), ["a", "b"]);
    assert_eq!(service_webhook::remove(&store.0, "c"), Err(WebhookError::NoneOfThatName));
    service_webhook::remove(&store.0, "a").unwrap();
    for n in 1..MAX_WEBHOOKS {
        add(&format!("n{n}"), HOURS, None).unwrap();
    }
    assert_eq!(add("one-more", HOURS, None), Err(WebhookError::TooMany));

    // A file that is not one is left as it is, and nothing is added to it.
    fs::write(store.0.join("webhooks.json"), "{}").unwrap();
    assert!(matches!(add("c", HOURS, None), Err(WebhookError::File(_))));
    assert_eq!(fs::read_to_string(store.0.join("webhooks.json")).unwrap(), "{}");
    assert!(service_webhook::list(&store.0.join("nowhere")).is_err());

    let everywhere = "0.0.0.0:0".parse().unwrap();
    assert!(matches!(service_webhook::listen(everywhere, false), Err(WebhookError::NotLocal)));
    assert!(service_webhook::listen(everywhere, true).is_ok());
}
