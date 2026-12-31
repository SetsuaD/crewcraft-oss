//! T531 end to end: meetings from the command line: schedule, change, cancel and join one, and decide who enters from the lobby.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use crewcraft::call_command;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::local_clock::clock;
use crewcraft::meeting_commands::{run, run_file};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::calendar::week_here;
use crewcraft_client_core::invitation::link::JoinLink;
use crewcraft_desktop_ui::dated_time;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Authority;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{
    FEATURE_CALLS, FEATURE_CREATE_ROOMS, FEATURE_GUEST_MEETINGS, FEATURE_LIST_ROOMS, FEATURE_MEETINGS, FEATURE_MORE, FEATURE_READ_STATE,
};
use crewcraft_server::guest_lab::{self, GuestLab};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::guests::GuestEntrance;
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::{DeadlineSocket, client_config, connect};
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::guest::{GuestCommand, GuestMeetingDraft, GuestUpdate, Person as Invited};
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, RootCertStore, StreamOwned};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic direct message password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";
const CY: &str = "cy@example.org";
/// Invited, but never joined: no account.
const DEE: &str = "dee@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn clock_now(clock: &AtomicU64) -> u64 {
    wall_ms().max(clock.load(Ordering::SeqCst))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("crewcraft-t531-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TestEnvironment {
    clock: Arc<AtomicU64>,
    secrets: VecDeque<[u8; 20]>,
}

impl Environment for TestEnvironment {
    fn now_ms(&self) -> u64 {
        clock_now(&self.clock)
    }

    fn totp_secret(&mut self) -> Option<[u8; 20]> {
        self.secrets.pop_front()
    }
}

struct Running {
    address: SocketAddr,
    clock: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Running {
    fn advance(&self, milliseconds: u64) {
        self.clock.store(clock_now(&self.clock).saturating_add(milliseconds), Ordering::SeqCst);
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap().unwrap();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn start(state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>) -> Running {
    start_at("127.0.0.1:0", state, now_ms, features, secrets)
}

/// As `start`, listening where a server that stopped was listening.
fn start_at(address: &str, state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>) -> Running {
    start_with(address, state, now_ms, features, secrets, None)
}

/// As `start_at`, with an entrance for guests.
fn start_with(address: &str, state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>, guests: Option<GuestLab>) -> Running {
    let options = LabOptions {
        address: address.parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "meetings test".into() },
    };
    let clock = Arc::new(AtomicU64::new(wall_ms()));
    let server_clock = clock.clone();
    let mut server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    if let Some(guests) = guests {
        server = server.with_guest_lab(guests);
    }
    let address = server.local_addr().unwrap();
    clock.store(now_ms, Ordering::SeqCst);
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::from(secrets) };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
    Running { address, clock, stop, thread: Some(thread) }
}

struct Person {
    email: &'static str,
    secret: [u8; 20],
    invitation: EnrollmentCode,
}

impl Person {
    fn code_at(&self, now_ms: u64) -> String {
        Totp::with_defaults(self.secret.to_vec()).unwrap().generate(now_ms / 1000)
    }

    fn enroll(&self, endpoint: &ServerEndpoint, clock: &AtomicU64) -> Arc<dyn ResolvesClientCert> {
        let key = KeyPair::generate().unwrap();
        let csr = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
        let spki = key.subject_public_key_info();
        let request = EnrollmentRequest { device_name: "Device", csr: csr.der().as_ref(), password: PASSWORD, expected_spki: &spki };
        let chain = endpoint
            .open_bootstrap(&self.invitation, WAIT)
            .unwrap()
            .enroll(request, |_, _| FirstTotpCode::parse(self.code_at(clock_now(clock))))
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(endpoint.root_der().to_vec())).unwrap();
        let identity = (vec![chain.leaf, chain.issuer], PrivatePkcs8KeyDer::from(key.serialize_der()).into());
        client_config(roots, Some(identity)).unwrap().client_auth_cert_resolver.clone()
    }
}

/// Three enrolled people (Alice, Bob, Cy), none of them in a room.
struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    people: [Person; 3],
    devices: Vec<Arc<dyn ResolvesClientCert>>,
}

impl Fixture {
    fn new(features: u32) -> (Self, Running) {
        let directory = Scratch::new();
        let setup_time = wall_ms();
        let mut state = LabInstallation::initialize(&directory.0.join("server"), setup_time).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let root_der = state.issuer.root_certificate().to_vec();
        let people = [
            Person { email: ALICE, secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]) },
            Person { email: BOB, secret: [19; 20], invitation: EnrollmentCode::from_bytes([2; 20]) },
            Person { email: CY, secret: [23; 20], invitation: EnrollmentCode::from_bytes([3; 20]) },
        ];
        let never = EnrollmentCode::from_bytes([4; 20]);
        let invited = people.iter().map(|person| (person.email, &person.invitation)).chain([(DEE, &never)]);
        for (email, invitation) in invited {
            let invite = Invite { email: email.into(), bootstrap_pub: invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
            state.accounts.issue_invite(invite, setup_time).unwrap();
        }
        let first = start(state, setup_time, features, people.iter().map(|person| person.secret).collect());
        let mut fixture = Self { directory, fingerprint, root_der, people, devices: Vec::new() };
        let endpoint = fixture.endpoint(&first);
        for index in 0..3 {
            let device = fixture.people[index].enroll(&endpoint, &first.clock);
            fixture.devices.push(device);
        }
        first.stop();
        let running = start(fixture.reopen(), wall_ms().saturating_add(STEP_MS), features, Vec::new());
        (fixture, running)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    fn credentials(&self, running: &Running, person: usize) -> Credentials {
        running.advance(STEP_MS);
        let code = self.people[person].code_at(clock_now(&running.clock));
        Credentials::new(self.people[person].email, PASSWORD, &code).unwrap()
    }

    fn sign_in(&self, running: &Running, person: usize) -> SignedInSession {
        self.endpoint(running).sign_in(self.devices[person].clone(), &self.credentials(running, person)).unwrap()
    }

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const OFFERED: u32 =
    FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MORE | FEATURE_READ_STATE | FEATURE_CALLS | FEATURE_MEETINGS | FEATURE_GUEST_MEETINGS;

/// Wednesday of next week at 14:00 here, as a person writes it.
fn next_wednesday() -> String {
    let clock = clock();
    let (monday, _) = week_here((clock.now_ms)(), clock.offset_seconds, 1).unwrap();
    dated_time(Some(clock), monday + (2 * 24 + 14) * 60 * 60 * 1000)
}

fn done(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).unwrap().unwrap()
}

fn refused(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).unwrap().unwrap_err()
}

#[test]
fn a_meeting_is_scheduled_changed_joined_and_cancelled() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    let mut cy = fixture.sign_in(&running, 2);
    let start = next_wednesday();

    let made = done(&mut alice, &room, &format!("meeting new {start} 45 Budget 2027 | north gate"));
    assert_eq!(made, format!("1.1 {start}, 45 min, {room}: Budget 2027 ({ALICE})\n  north gate"));
    // The week says too whether people come (T570).
    let asked = "\n  You have not answered. 1 yes.";
    assert_eq!(done(&mut bob, &room, "meetings 1"), format!("{made}{asked}"));
    assert_eq!(done(&mut bob, &room, "meetings"), "No meetings that week.");
    assert_eq!(done(&mut cy, &room, "meetings 1"), "No meetings that week.", "Cy is not in the room");

    let changed = done(&mut alice, &room, &format!("meeting change 1.1 {start} 60 Budget"));
    assert_eq!(changed, format!("1.2 {start}, 60 min, {room}: Budget ({ALICE})"));
    // What was seen before that change does not undo it.
    assert!(refused(&mut alice, &room, &format!("meeting change 1.1 {start} 45 Old")).starts_with("Someone changed this meeting"));
    assert!(refused(&mut bob, &room, "meeting cancel 1.2").contains("you may not change it"));
    for (command, why) in [
        (format!("meeting new {start} soon Budget"), "After the start comes how many minutes"),
        ("meeting new tomorrow 14:00 30 Budget".into(), "Write the start as "),
        (format!("meeting new {start} 30"), "Check the title"),
        ("meeting cancel 1".into(), "Name the meeting as meetings shows it"),
        ("meetings soon".into(), "Use meetings"),
        ("meeting".into(), "Use meetings"),
    ] {
        let said = refused(&mut alice, &room, &command);
        assert!(said.starts_with(why), "{command}: {said}");
    }
    assert_eq!(done(&mut bob, &room, "meetings 1"), format!("{changed}{asked}"));

    // Bob joins it, as `crewcraft lab call` with the meeting's number does.
    done(&mut alice, &room, &format!("meeting new {start} 15 Other"));
    drop(bob);
    let installed = Installed::kept_nowhere();
    let worker = Worker::start_installed(fixture.endpoint(&running), fixture.devices[1].clone(), WorkerConfig::default(), installed, || {}).unwrap();
    let credentials = fixture.credentials(&running, 1);
    let (lines, typed) = mpsc::channel();
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let (log, at) = (said.clone(), room.clone());
    let call =
        thread::spawn(move || call_command::join(&worker, credentials, &at, Some(1), &typed, &mut |line| log.lock().unwrap().push(line.to_owned())));
    let end = SystemTime::now() + 4 * WAIT;
    while !said.lock().unwrap().iter().any(|line| line.starts_with("You are in the call in")) {
        assert!(!call.is_finished() && SystemTime::now() < end, "{:?}", said.lock().unwrap());
        thread::sleep(Duration::from_millis(20));
    }
    let week = done(&mut alice, &room, "meetings 1");
    assert!(week.contains(&format!("Budget ({ALICE}, in progress)")) && week.contains(&format!("Other ({ALICE})")), "{week}");
    lines.send("leave".into()).unwrap();
    call.join().unwrap().unwrap();

    assert_eq!(done(&mut alice, &room, "meeting cancel 2.1"), "The meeting is cancelled.");
    let week = done(&mut alice, &room, "meetings 1");
    assert!(week.contains(&format!("Budget ({ALICE}, held)")) && week.contains(&format!("Other ({ALICE}, cancelled)")), "{week}");
    drop((alice, cy));
    running.stop();
}

#[test]
fn the_lobby_is_run_from_the_command_line() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let start = next_wednesday();
    let short = refused(&mut alice, &room, &format!("meeting guests {start} 30 1 Alice A. | Visit"));
    assert!(short.contains("before the meeting does"), "{short}");
    let made = done(&mut alice, &room, &format!("meeting guests {start} 30 9 Alice A. | Visit | bring the plan"));
    let code = made.split_once("shown again: ").unwrap().1.lines().next().unwrap().to_owned();
    assert!(made.ends_with("No guests have asked to join."), "{made}");
    assert!(done(&mut alice, &room, "meetings 1").contains(&format!("Visit ({ALICE}, with guests)\n  bring the plan")));
    assert!(!done(&mut alice, &room, "lobby 1").contains(&code), "the code is said once");
    drop(alice);

    // Two guests ask at the entrance when the meeting starts.
    let now = clock_now(&running.clock) + STEP_MS;
    running.stop();
    let mut state = fixture.reopen();
    for name in ["Vera", "Walt"] {
        let start = state.rooms.meeting(1).unwrap().start_ms;
        state.rooms.guest_entrance(|| start).knock([198, 51, 100, 1].into(), &code, name).unwrap();
    }
    let running = start_at("127.0.0.1:0", state, now, OFFERED, Vec::new());
    let mut alice = fixture.sign_in(&running, 0);
    let waiting = done(&mut alice, &room, "lobby 1");
    assert!(waiting.starts_with("Guests wait in the lobby") && waiting.ends_with("1 Vera (waiting)\n2 Walt (waiting)"), "{waiting}");

    // The number as `meetings` shows it does too.
    assert!(done(&mut alice, &room, "lobby 1.1 admit 1").ends_with("1 Vera (admitted)\n2 Walt (waiting)"));
    assert!(done(&mut alice, &room, "lobby 1 decline 2").ends_with("1 Vera (admitted)\n2 Walt (declined)"));
    assert!(done(&mut alice, &room, "lobby 1 remove 1").ends_with("1 Vera (removed)\n2 Walt (declined)"));
    assert_eq!(refused(&mut alice, &room, "lobby 1 admit 7"), "That guest or meeting is unavailable.");
    // Without a lobby anybody with the link gets in: that takes a second word.
    assert!(refused(&mut alice, &room, "lobby 1 off").contains("New guests will enter directly."));
    assert!(done(&mut alice, &room, "lobby 1").starts_with("Guests wait in the lobby"));
    assert!(done(&mut alice, &room, "lobby 1 off anyone").starts_with("Guests enter directly."));
    assert!(done(&mut alice, &room, "lobby 1 on").starts_with("Guests wait in the lobby"));
    assert!(done(&mut alice, &room, "lobby 1 close").starts_with("The guests' link is closed."));
    for (command, why) in [
        ("lobby 1 on", "This guest link has closed."),
        ("lobby 1 admit 1", "This guest link has closed."),
        ("lobby 9", "That guest or meeting is unavailable."),
        ("lobby", "Use lobby <meeting>"),
        ("lobby 1 open", "Use lobby <meeting>"),
    ] {
        let said = refused(&mut alice, &room, command);
        assert!(said.starts_with(why), "{command}: {said}");
    }
    drop(alice);
    running.stop();
}

/// T370k2: whoever is in the call from the command line reads the names of the guests in it.
#[test]
fn a_guest_in_the_call_goes_by_their_name() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let start = dated_time(Some(clock()), wall_ms());
    let made = done(&mut alice, &room, &format!("meeting guests {start} 30 9 Alice A. | Visit"));
    let code = made.split_once("shown again: ").unwrap().1.lines().next().unwrap().to_owned();
    drop(alice);
    let now = clock_now(&running.clock) + STEP_MS;
    running.stop();
    let mut state = fixture.reopen();
    let proof = state.rooms.guest_entrance(|| now).knock([198, 51, 100, 1].into(), &code, "Vera").unwrap().proof;
    let proof = [proof.meeting.to_be_bytes().as_slice(), &proof.guest.to_be_bytes(), &proof.bearer.0].concat();
    let ca = Authority::create_root("Entrance CA", wall_ms()).unwrap();
    let certificate = ca.server_certificate("localhost", wall_ms()).unwrap();
    let identity = (certificate.chain.into_iter().map(CertificateDer::from).collect(), PrivatePkcs8KeyDer::from(certificate.key_pkcs8).into());
    let entrance = GuestLab::bind("127.0.0.1:0".parse().unwrap(), "localhost", identity).unwrap();
    let door = entrance.local_addr().unwrap();
    let running = start_with("127.0.0.1:0", state, now, OFFERED, Vec::new(), Some(entrance));
    let mut alice = fixture.sign_in(&running, 0);
    done(&mut alice, &room, "lobby 1 admit 1");
    drop(alice);

    let installed = Installed::kept_nowhere();
    let worker = Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), installed, || {}).unwrap();
    let credentials = fixture.credentials(&running, 0);
    let (lines, typed) = mpsc::channel();
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let (log, at) = (said.clone(), room.clone());
    let call =
        thread::spawn(move || call_command::join(&worker, credentials, &at, Some(1), &typed, &mut |line| log.lock().unwrap().push(line.to_owned())));
    // Ask who is there until it is as `wanted`.
    let reads = |wanted: &str| {
        let end = SystemTime::now() + 4 * WAIT;
        while said.lock().unwrap().last().is_none_or(|line| line != wanted) {
            assert!(!call.is_finished() && SystemTime::now() < end, "{:?}", said.lock().unwrap());
            lines.send("who".into()).unwrap();
            thread::sleep(Duration::from_millis(50));
        }
    };
    reads(&format!("In the call: {ALICE}."));
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(ca.certificate().to_vec())).unwrap();
    let tls = client_config(roots, None).unwrap();
    let post = |route: &str, body: &str| {
        let stream = connect(TcpStream::connect(door).unwrap(), tls.clone(), "localhost".try_into().unwrap()).unwrap();
        let mut stream = StreamOwned::new(stream.conn, DeadlineSocket::new(stream.sock, Instant::now() + WAIT));
        let (host, proof) = (format!("localhost:{}", door.port()), URL_SAFE_NO_PAD.encode(&proof));
        let head = format!("POST /v1/guest/{route} HTTP/1.1\r\nHost: {host}\r\nOrigin: https://{host}\r\nContent-Type: application/json\r\n");
        let ask = format!("{head}Content-Length: {}\r\nAuthorization: Bearer {proof}\r\n\r\n{body}", body.len());
        stream.write_all(ask.as_bytes()).unwrap();
        let mut answer = Vec::new();
        // The end of the stream may come as an error; what counts is what was read.
        let _ = stream.read_to_end(&mut answer);
        assert!(answer.starts_with(b"HTTP/1.1 204"), "{}", String::from_utf8_lossy(&answer));
    };
    post("key", &format!("{{\"key\":\"{}\"}}", URL_SAFE_NO_PAD.encode([9; 32])));
    reads(&format!("In the call: {ALICE}, Guest Vera."));
    post("leave", "{}");
    reads(&format!("In the call: {ALICE}."));
    lines.send("leave".into()).unwrap();
    call.join().unwrap().unwrap();
    running.stop();
}

/// T532.
#[test]
fn a_meeting_is_saved_as_a_calendar_file() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[]).unwrap();
    let start = next_wednesday();
    for title in ["Budget", "Other"] {
        done(&mut alice, &room, &format!("meeting new {start} 45 {title}"));
    }
    done(&mut alice, &room, "meeting cancel 2.1");
    let folder = fixture.directory.0.join("my files");
    fs::create_dir(&folder).unwrap();
    let server = "chat.example.org";
    let mut save = |what: &str| run_file(&mut alice, server, &format!("meeting file {what}")).unwrap();

    // Twice: the second does not write over the first.
    for name in ["Meeting Budget.ics", "Meeting Budget (2).ics"] {
        let to = folder.join(name);
        let said = format!("Saved {}. It does not change when the meeting does.", to.display());
        assert_eq!(save(&format!("1.1 1 {}", folder.display())), Ok(said));
        let text = fs::read_to_string(to).unwrap();
        assert!(text.contains("SUMMARY:Budget\r\n") && text.contains(&format!("UID:meeting-1@{server}\r\n")), "{text}");
    }
    let folder = folder.display();
    for (what, why) in [
        (format!("1.1 0 {folder}"), "That meeting is not in that week"),
        (format!("1.2 1 {folder}"), "That meeting is not in that week"),
        (format!("2.2 1 {folder}"), "That meeting is cancelled."),
        (format!("1.1 1 {folder}/nowhere"), "The file could not be written"),
        ("1".into(), "Name the meeting as meetings shows it"),
        (String::new(), "Name the meeting as meetings shows it"),
    ] {
        let said = save(&what).unwrap_err();
        assert!(said.starts_with(why), "{what}: {said}");
    }
    assert!(run_file(&mut alice, server, "meeting files").is_none());
    drop(alice);
    running.stop();
}

/// An entrance as it faces the internet (T370p), and what trusts its certificate.
fn public_entrance(data: &Path) -> (GuestLab, Arc<ClientConfig>) {
    let ca = Authority::create_root("Entrance CA", wall_ms()).unwrap();
    let new = ca.server_certificate("meet.example.org", wall_ms()).unwrap();
    let pem = |label: &str, der: &[u8]| format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", STANDARD.encode(der));
    fs::create_dir_all(data.join("page/app")).unwrap();
    fs::write(data.join("page/index.html"), "<html lang=\"en\"><script src=\"app/app.js\"></script></html>").unwrap();
    fs::write(data.join("page/app/app.js.gz"), "program").unwrap();
    fs::write(data.join("guests.pem"), new.chain.iter().map(|der| pem("CERTIFICATE", der)).collect::<String>()).unwrap();
    fs::write(data.join("key.pem"), pem("PRIVATE KEY", &new.key_pkcs8)).unwrap();
    #[cfg(unix)]
    fs::set_permissions(data.join("key.pem"), std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let files = "certificate = \"guests.pem\"\nkey = \"key.pem\"\npage = \"page\"\n";
    let settings = format!("[guests]\nlisten = \"127.0.0.1:0\"\nhost = \"meet.example.org:8443\"\n{files}");
    fs::write(data.join("guests.toml"), settings).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(ca.certificate().to_vec())).unwrap();
    (guest_lab::load(data).unwrap().unwrap(), client_config(roots, None).unwrap())
}

/// T370r.
#[test]
fn guests_are_invited_with_a_link_that_leads_to_the_meeting() {
    let (fixture, running) = Fixture::new(OFFERED);
    running.stop();
    let folder = fixture.directory.0.join("entrance");
    let (entrance, tls) = public_entrance(&folder);
    let door = entrance.local_addr().unwrap();
    let running = start_with("127.0.0.1:0", fixture.reopen(), clock_now(&AtomicU64::new(0)) + STEP_MS, OFFERED, Vec::new(), Some(entrance));
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[]).unwrap();
    // What a guest's browser gets for what the link looks up.
    let looked_up = |link: &str| {
        let link = JoinLink::parse(link).unwrap();
        assert_eq!((link.host(), link.port()), ("meet.example.org", 8443));
        let stream = connect(TcpStream::connect(door).unwrap(), tls.clone(), "meet.example.org".try_into().unwrap()).unwrap();
        let mut stream = StreamOwned::new(stream.conn, DeadlineSocket::new(stream.sock, Instant::now() + WAIT));
        let (body, host) = (format!("{{\"code\":\"{}\"}}", link.code().0), "meet.example.org:8443");
        let head = format!("POST /m/{}/v1/guest/lookup HTTP/1.1\r\nHost: {host}\r\nOrigin: https://{host}\r\n", link.gate());
        let ask = format!("{head}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        stream.write_all(ask.as_bytes()).unwrap();
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        String::from_utf8(answer).unwrap()
    };

    let made = done(&mut alice, &room, &format!("meeting guests {} 30 9 Alice A. | Visit", next_wednesday()));
    let link = made.split_once("The link for guests, which is not shown again: ").unwrap().1.lines().next().unwrap().to_owned();
    running.advance(1_000);
    let found = looked_up(&link);
    assert!(found.starts_with("HTTP/1.1 200") && found.contains("Visit"), "{found}");
    let mut invite = |rest: &str| run_file(&mut alice, "chat.example.org", &format!("meeting invite {rest}")).unwrap();
    let said = invite(&format!("{link} 1 vera@example.com, walt@example.com | See you. | {}", folder.display())).unwrap();
    assert!(said.contains("look at it, and send it"), "{said}");
    let mail = fs::read_to_string(folder.join("Invitation Visit.eml")).unwrap();
    assert!(mail.contains("To: vera@example.com,\r\n walt@example.com\r\n") && mail.contains(&format!("From: {ALICE}\r\n")), "{mail}");
    for (rest, why) in [
        (format!("{link} vera@example.com"), "The meeting of that link is not in that week"),
        (format!("{link} 1 vera"), "vera is not an email address."),
        ("1.1 vera@example.com".into(), "Write the link"),
    ] {
        let said = invite(&rest).unwrap_err();
        assert!(said.starts_with(why), "{rest}: {said}");
    }
    drop(alice);

    let installed = Installed::kept_nowhere();
    let (worker, events) =
        Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), installed, || {}).unwrap();
    assert!(worker.sign_in(fixture.credentials(&running, 0)));
    let next = |wanted: &dyn Fn(&Event) -> bool| {
        let end = Instant::now() + WAIT;
        loop {
            let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
            if wanted(&event) {
                return event;
            }
        }
    };
    next(&|event| matches!(event, Event::GuestLobby(GuestUpdate::Available(true))));
    let now = clock_now(&running.clock);
    let draft = GuestMeetingDraft {
        room,
        start_ms: now + 60_000,
        duration: 30,
        title: "Review".into(),
        agenda: "private".into(),
        host_name: "Alice A.".into(),
        expires_ms: now + 9 * 24 * 60 * 60 * 1000,
        lobby: true,
        confirm_direct: false,
    };
    assert!(worker.send(Command::GuestLobby(GuestCommand::Create(draft))));
    let mut invitation = match next(&|event| matches!(event, Event::GuestLobby(GuestUpdate::Link(_)))) {
        Event::GuestLobby(GuestUpdate::Link(invitation)) => invitation,
        other => panic!("{other:?}"),
    };
    assert!(looked_up(&invitation.link).contains("Review"));
    assert_eq!(invitation.organizer, Invited { name: "Alice A.".into(), email: ALICE.into() });
    invitation.guests.push(Invited { name: String::new(), email: "vera@example.com".into() });
    let to = folder.join("mail.eml");
    assert!(worker.send(Command::GuestLobby(GuestCommand::SaveInvitation { invitation, to: Some(to.clone()) })));
    next(&|event| matches!(event, Event::InvitationFile { path } if *path == to));
    assert!(fs::read_to_string(to).unwrap().contains("To: vera@example.com\r\n"));
    drop(worker);
    running.stop();
}
