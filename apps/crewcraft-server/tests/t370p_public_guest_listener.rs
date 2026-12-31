//! T370p: the guests' entrance that faces the internet, over real TLS from a `guests.toml`. Who shows no gate of a live link
//! gets no byte; whoever does gets the page and the API behind it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::STANDARD};
use crewcraft_pki::Authority;
use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_server::guest_lab::public::Entrance;
use crewcraft_server::guest_lab::{self, GuestLab};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guest_gate::GateKey;
use crewcraft_server_core::guests::MIN_LINK_MS;
use crewcraft_tls::{DeadlineSocket, client_config, connect};
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

const NAME: &str = "meet.example.org";
const HOST: &str = "host@example.org";
const DAY: i64 = 86_400;
const WAIT: Duration = Duration::from_secs(20);
const MINUTE: u64 = 60_000;

type Stream = StreamOwned<ClientConnection, DeadlineSocket>;

fn pem(label: &str, der: &[u8]) -> String {
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", STANDARD.encode(der))
}

struct Lab {
    folder: PathBuf,
    ca: Authority,
    tls: Arc<ClientConfig>,
    rooms: Arc<Mutex<DurableServer>>,
    room: String,
    clock: Arc<AtomicU64>,
}

/// The entrance while it runs.
struct Open {
    address: SocketAddr,
    entrance: Arc<Entrance>,
    stop: Arc<AtomicBool>,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.task.take().unwrap().join().unwrap().unwrap();
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn private(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

impl Lab {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let now = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
        let folder = std::env::temp_dir().join(format!("crewcraft-t370p-{}-{now}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(folder.join("page/app")).unwrap();
        fs::write(folder.join("page/index.html"), "<html lang=\"en\"><script src=\"app/app.js\"></script></html>").unwrap();
        fs::write(folder.join("page/app/app.js.gz"), "program").unwrap();
        let mut rooms = DurableServer::open(&folder.join("rooms.journal")).unwrap();
        let room = rooms.create_room(HOST, "Planning").unwrap();
        let ca = Authority::create_root("Lab CA", now).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(ca.certificate().to_vec())).unwrap();
        let lab = Self {
            folder,
            ca,
            tls: client_config(roots, None).unwrap(),
            rooms: Arc::new(Mutex::new(rooms)),
            room,
            clock: Arc::new(AtomicU64::new(now)),
        };
        lab.certificate(NAME, 90 * DAY);
        lab.settings("");
        lab
    }

    fn now(&self) -> u64 {
        self.clock.load(Ordering::Acquire)
    }

    fn later(&self, by_ms: u64) {
        self.clock.fetch_add(by_ms, Ordering::AcqRel);
    }

    fn settings(&self, more: &str) {
        let text = format!(
            "[guests]\nlisten = \"127.0.0.1:0\"\nhost = \"{NAME}\"\ncertificate = \"guests.pem\"\nkey = \"guests-key.pem\"\npage = \"page\"\n{more}"
        );
        fs::write(self.folder.join("guests.toml"), text).unwrap();
    }

    fn certificate(&self, name: &str, life: i64) {
        let new = self.ca.server_certificate_for(name, self.now(), life).unwrap();
        fs::write(self.folder.join("guests.pem"), new.chain.iter().map(|der| pem("CERTIFICATE", der)).collect::<String>()).unwrap();
        private(&self.folder.join("guests-key.pem"), &pem("PRIVATE KEY", &new.key_pkcs8));
    }

    fn load(&self) -> io::Result<Option<GuestLab>> {
        guest_lab::load(&self.folder)
    }

    fn open(&self) -> Open {
        let listener = self.load().unwrap().unwrap();
        let (address, entrance) = (listener.local_addr().unwrap(), listener.entrance().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, rooms, clock) = (stop.clone(), self.rooms.clone(), self.clock.clone());
        let task = thread::spawn(move || listener.serve(&stopped, rooms, move || clock.load(Ordering::Acquire)));
        Open { address, entrance, stop, task: Some(task) }
    }

    /// A meeting with a link: its number, when the link ends, and its code.
    fn meeting(&self) -> (u64, u64, String) {
        self.meeting_in(0, MIN_LINK_MS)
    }

    /// The same for one that starts in so long.
    fn meeting_in(&self, start_ms: u64, life_ms: u64) -> (u64, u64, String) {
        let expires_ms = self.now() + life_ms;
        let draft = GuestMeetingDraft {
            room: self.room.clone(),
            start_ms: self.now() + start_ms,
            duration: 30,
            title: "Planning".into(),
            agenda: String::new(),
            host_name: "Your host".into(),
            expires_ms,
            lobby: true,
            confirm_direct: false,
        };
        let mut rooms = self.rooms.lock().unwrap();
        let GuestReply::Created { lobby, code } = rooms.guest_meeting_save(HOST, &GuestMeetingChange::Create(draft), self.now()).unwrap() else {
            panic!("expected a new meeting");
        };
        // Nobody noticed that there is one now for a moment.
        self.clock.fetch_add(1_000, Ordering::AcqRel);
        (lobby.meeting, expires_ms, code.0.clone())
    }

    fn close(&self, meeting: u64) {
        let mut rooms = self.rooms.lock().unwrap();
        let revision = rooms.guest_lobby(HOST, meeting, self.now()).unwrap().revision;
        rooms.guest_link_close(HOST, meeting, revision, self.now()).unwrap();
    }
}

impl Open {
    fn connect(&self, lab: &Lab, name: &'static str) -> io::Result<Stream> {
        let tcp = TcpStream::connect_timeout(&self.address, WAIT).unwrap();
        let stream = connect(tcp, lab.tls.clone(), name.try_into().unwrap()).unwrap();
        let mut stream = StreamOwned::new(stream.conn, DeadlineSocket::new(stream.sock, Instant::now() + WAIT));
        stream.conn.complete_io(&mut stream.sock)?;
        Ok(stream)
    }

    /// Everything that comes back for `wire`.
    fn send(&self, lab: &Lab, wire: &str) -> String {
        let mut stream = self.connect(lab, NAME).unwrap();
        let _ = stream.write_all(wire.as_bytes()).and_then(|()| stream.flush());
        rest(&mut stream)
    }

    fn get(&self, lab: &Lab, path: &str) -> String {
        self.send(lab, &format!("GET {path} HTTP/1.1\r\nHost: {NAME}\r\n\r\n"))
    }

    fn post(&self, lab: &Lab, path: &str, body: &str) -> String {
        self.send(lab, &wire(path, body, ""))
    }
}

fn wire(path: &str, body: &str, more: &str) -> String {
    let length = body.len();
    format!(
        "POST {path} HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://{NAME}\r\nContent-Type: application/json\r\n{more}Content-Length: {length}\r\n\r\n{body}"
    )
}

/// What still comes, until the connection ends. That it goes on for ever is a failure.
fn rest(stream: &mut Stream) -> String {
    let (mut all, mut part) = (Vec::new(), [0; 4096]);
    loop {
        match stream.read(&mut part) {
            Ok(0) => break,
            Ok(count) => all.extend_from_slice(&part[..count]),
            Err(error) if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => panic!("the connection stays open"),
            Err(_) => break,
        }
    }
    String::from_utf8(all).unwrap()
}

#[test]
fn only_a_gate_of_a_live_link_gets_an_answer() {
    let lab = Lab::new();
    let open = lab.open();
    let (meeting, expires, code) = lab.meeting();
    let gate = open.entrance.gate(meeting, expires);

    let page = open.get(&lab, &format!("/m/{gate}"));
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("no-store"), "{page}");
    let program = page.split('"').find(|part| part.ends_with("/app.js")).unwrap();
    // As a browser reads it: beside the page's own address.
    let program = open.get(&lab, &format!("/m/{program}"));
    assert!(program.starts_with("HTTP/1.1 200") && program.ends_with("program"), "{program}");
    assert!(program.contains("no-store") && !program.contains("immutable"), "the gate stays in no browser's store");
    assert!(open.get(&lab, &format!("/m/{gate}?utm=mail")).starts_with("HTTP/1.1 200"), "a mail program added something");
    let asked = open.post(&lab, &format!("/m/{gate}/v1/guest/lookup"), &format!("{{\"code\":\"{code}\"}}"));
    assert!(asked.starts_with("HTTP/1.1 200") && asked.contains("Planning"), "{asked}");
    let wrong = open.post(&lab, &format!("/m/{gate}/v1/guest/lookup"), &format!("{{\"code\":\"{}\"}}", "A".repeat(24)));
    assert!(wrong.starts_with("HTTP/1.1 404"), "{wrong}");

    let changed = format!("{}{}", if gate.starts_with('B') { "C" } else { "B" }, &gate[1..]);
    let of_another = GateKey::generate().mint(meeting, expires);
    let nothing = |what: &str, said: String| assert_eq!(said, "", "{what}");
    for path in [
        "/",
        "/guest/",
        "/m/",
        "/m",
        "/robots.txt",
        "/v1/guest/lookup",
        &format!("/m/{changed}"),
        &format!("/m/{of_another}"),
        &format!("/m/{gate}A"),
        &format!("/x/{gate}"),
        &format!("//m/{gate}"),
        &format!("/m/{}", &gate[1..]),
        &format!("/m/{}", open.entrance.gate(meeting, lab.now() - 1)),
        &format!("/m/{}", open.entrance.gate(meeting + 1, expires)),
    ] {
        nothing(path, open.get(&lab, path));
        nothing(path, open.post(&lab, path, &format!("{{\"code\":\"{code}\"}}")));
    }
    for garbage in ["\r\n\r\n", "GET\r\n\r\n", &format!("/m/{gate}\r\n\r\n"), &"x".repeat(9_000), "\u{16}\u{3}\u{1}\n"] {
        nothing(garbage, open.send(&lab, garbage));
    }
    // Whoever shows it hears what is wrong with the rest.
    assert!(open.send(&lab, &format!("GET /m/{gate} HTTP/1.1\r\nHost: other.example.org\r\n\r\n")).starts_with("HTTP/1.1 400"));
    assert!(open.get(&lab, &format!("/m/{gate}/")).starts_with("HTTP/1.1 404"));

    let (other, ends, _) = lab.meeting();
    lab.close(meeting);
    nothing("a closed link", open.get(&lab, &format!("/m/{gate}")));
    nothing("a closed link", open.post(&lab, &format!("/m/{gate}/v1/guest/lookup"), &format!("{{\"code\":\"{code}\"}}")));
    assert!(open.get(&lab, &format!("/m/{}", open.entrance.gate(other, ends))).starts_with("HTTP/1.1 200"), "the other link still works");
}

/// Task T370s.
#[test]
fn a_guest_who_is_early_is_told_when_and_one_who_is_late_nothing() {
    let lab = Lab::new();
    let open = lab.open();
    let (meeting, expires, code) = lab.meeting_in(120 * MINUTE, 24 * 60 * MINUTE);
    let gate = open.entrance.gate(meeting, expires);
    let look = || open.post(&lab, &format!("/m/{gate}/v1/guest/lookup"), &format!("{{\"code\":\"{code}\"}}"));
    let early = look();
    assert!(early.starts_with("HTTP/1.1 200") && early.contains("\"opens\":{\"atMs\":") && early.contains("\"inMs\":"), "{early}");
    assert!(open.get(&lab, &format!("/m/{gate}")).starts_with("HTTP/1.1 200"), "the page says so");
    lab.later(120 * MINUTE);
    let now = look();
    assert!(now.starts_with("HTTP/1.1 200") && !now.contains("opens"), "{now}");
    lab.later(120 * MINUTE);
    assert_eq!(look(), "");
    assert_eq!(open.get(&lab, &format!("/m/{gate}")), "");
}

#[test]
fn without_a_live_link_nobody_is_even_listened_to() {
    let lab = Lab::new();
    let open = lab.open();
    let ends_at_once = || {
        let mut stream = open.connect(&lab, NAME).unwrap();
        let asked = Instant::now();
        assert_eq!(rest(&mut stream), "");
        asked.elapsed() < Duration::from_secs(3)
    };
    assert!(ends_at_once());
    let (meeting, expires, _) = lab.meeting();
    assert!(!ends_at_once(), "now a request is waited for");
    lab.close(meeting);
    lab.later(1_000);
    assert!(ends_at_once());
    let _ = lab.meeting();
    lab.clock.store(expires + MINUTE, Ordering::Release);
    assert!(ends_at_once(), "the last one ended");
}

#[test]
fn the_gates_of_a_server_stay_its_own() {
    let lab = Lab::new();
    let (meeting, expires, _) = lab.meeting();
    let gate = lab.open().entrance.gate(meeting, expires);
    let path = lab.folder.join(guest_lab::public::GATE_KEY_FILE);
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);
    assert!(lab.open().get(&lab, &format!("/m/{gate}")).starts_with("HTTP/1.1 200"), "after a start");
    fs::remove_file(&path).unwrap();
    assert_eq!(lab.open().get(&lab, &format!("/m/{gate}")), "", "a new key turns every link away");
    private(&path, "short");
    assert!(lab.load().is_err());
}

#[test]
fn a_new_certificate_is_taken_while_the_server_runs() {
    let lab = Lab::new();
    let open = lab.open();
    let _ = lab.meeting();
    let shown = || open.connect(&lab, NAME).map(|stream| stream.conn.peer_certificates().unwrap()[0].to_vec());
    let check = || open.entrance.certificate().check(lab.now());
    let first = shown().unwrap();
    assert_eq!(check(), Ok(()));
    let refused = open.connect(&lab, "localhost").unwrap_err().to_string();
    assert!(refused.contains("alert"), "whoever does not know the name does not learn it: {refused}");

    lab.certificate("other.example.org", 90 * DAY);
    lab.later(MINUTE);
    assert_eq!(shown().unwrap(), first, "it is for somebody else");
    assert!(check().is_err());

    lab.certificate(NAME, 90 * DAY);
    assert_eq!(shown().unwrap(), first);
    lab.later(MINUTE);
    assert_ne!(shown().unwrap(), first);
    assert_eq!(check(), Ok(()));
    lab.later(u64::try_from(86 * DAY).unwrap() * 1_000);
    assert!(check().unwrap_err().contains("ends in"));
}

/// Guests who wait for news hold their connections, up to what one address may have.
#[test]
fn one_address_has_its_share() {
    let lab = Lab::new();
    lab.settings("connections = 8\nconnections-per-address = 1\n");
    let open = lab.open();
    let (meeting, expires, code) = lab.meeting();
    let gate = open.entrance.gate(meeting, expires);
    let knocked = open.post(&lab, &format!("/m/{gate}/v1/guest/knock"), &format!("{{\"code\":\"{code}\",\"name\":\"Gus\"}}"));
    let proof = knocked.split("\"proof\":\"").nth(1).unwrap().split('"').next().unwrap();
    let events = |cursor: &str| {
        wire(&format!("/m/{gate}/v1/guest/events"), &format!("{{\"cursor\":\"{cursor}\"}}"), &format!("Authorization: Bearer {proof}\r\n"))
    };
    let told = open.send(&lab, &events(""));
    let cursor = told.split("\"cursor\":\"").nth(1).unwrap().split('"').next().unwrap();
    let mut waits = open.connect(&lab, NAME).unwrap();
    waits.write_all(events(cursor).as_bytes()).unwrap();
    waits.flush().unwrap();
    let page = format!("/m/{gate}");
    let until = |wanted: bool| {
        let end = Instant::now() + WAIT;
        while open.get(&lab, &page).is_empty() != wanted {
            assert!(Instant::now() < end, "silent: {wanted}");
            thread::sleep(Duration::from_millis(20));
        }
    };
    until(true);
    // Connections that show nothing take no place of it.
    let idle: Vec<_> = (0..4).map(|_| open.connect(&lab, NAME).unwrap()).collect();
    drop(waits);
    until(false);
    drop(idle);
}

#[test]
fn settings_that_cannot_work_stop_the_start() {
    let lab = Lab::new();
    assert!(lab.load().unwrap().is_some());
    let file = lab.folder.join("guests.toml");
    let good = fs::read_to_string(&file).unwrap();
    for (from, to) in [
        ("page = \"page\"\n", ""),
        ("\"page\"", "\"missing\""),
        (NAME, "192.0.2.7"),
        (NAME, "meet.example.org:0"),
        (NAME, "other.example.org"),
        ("127.0.0.1:0", "127.0.0.1"),
        ("[guests]\n", "[guests]\nconnections = 0\n"),
        ("[guests]\n", "[guests]\nconnections = 4\nconnections-per-address = 5\n"),
        ("[guests]\n", "[guests]\nother = 1\n"),
    ] {
        assert!(good.contains(from));
        fs::write(&file, good.replace(from, to)).unwrap();
        assert!(lab.load().is_err(), "{to}");
    }
    fs::write(&file, good.replace(NAME, "Meet.example.org:8443")).unwrap();
    assert_eq!(lab.load().unwrap().unwrap().authority(), "meet.example.org:8443");
    fs::write(lab.folder.join(guest_lab::CONFIG_FILE), "[guest-lab]\n").unwrap();
    assert!(lab.load().is_err(), "both at once");
}
