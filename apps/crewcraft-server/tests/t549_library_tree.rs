//! T549 end to end: the libraries of a person's rooms are folders of their computer, which programs read, save into and put in
//! order.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::library_tree::{LibraryTree, Shown, serve};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_dav::tree::{Refused, Tree};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{
    FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_READ_STATE, FEATURE_ROOM_DETAILS, MAX_CHUNK,
};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::teams::TeamAsk;
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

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
        let path = std::env::temp_dir().join(format!("crewcraft-t549-{}-{nonce}", std::process::id()));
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
    let options = LabOptions {
        address: address.parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "library tree test".into() },
    };
    let clock = Arc::new(AtomicU64::new(wall_ms()));
    let server_clock = clock.clone();
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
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

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_ROOM_DETAILS | FEATURE_MORE;

/// The libraries of whoever `session` is signed in as, and a thread that does the steps they take.
struct Computer {
    tree: LibraryTree,
    session: Option<JoinHandle<SignedInSession>>,
}

impl Computer {
    fn new(mut session: SignedInSession) -> Self {
        let (tree, jobs) = LibraryTree::new(7);
        let session = thread::spawn(move || {
            serve(&mut session, &jobs, &mut || false).unwrap();
            session
        });
        Self { tree, session: Some(session) }
    }

    /// The names in a folder, a folder's with a slash.
    fn list(&mut self, path: &str) -> Vec<String> {
        let nodes = self.tree.list(&names(path)).unwrap();
        nodes.into_iter().map(|node| if node.file.is_none() { format!("{}/", node.name) } else { node.name }).collect()
    }

    fn read(&mut self, path: &str) -> Result<String, Refused> {
        let mut text = String::new();
        self.tree.read(&names(path))?.read_to_string(&mut text).unwrap();
        Ok(text)
    }

    fn write(&mut self, path: &str, text: &str) -> Result<(), Refused> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::SeqCst);
        let file = std::env::temp_dir().join(format!("crewcraft-t549-{}-{number}", std::process::id()));
        fs::write(&file, text).unwrap();
        let done = self.tree.write(&names(path), &file, text.len() as u64);
        fs::remove_file(&file).unwrap();
        done
    }

    fn go(&mut self, from: &str, to: &str) -> Result<(), Refused> {
        self.tree.move_to(&names(from), &names(to))
    }

    fn copy(&mut self, from: &str, to: &str) -> Result<(), Refused> {
        self.tree.copy_to(&names(from), &names(to))
    }

    fn close(self) -> SignedInSession {
        let Self { tree, session } = self;
        drop(tree);
        session.unwrap().join().unwrap()
    }
}

fn names(path: &str) -> Vec<String> {
    path.split('/').filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

fn command(session: &mut SignedInSession, room: &str, command: &str) -> String {
    crewcraft::library_commands::run(session, room, command).unwrap().unwrap()
}

/// How many versions a document has.
fn versions(session: &mut SignedInSession, room: &str, path: &str) -> usize {
    command(session, room, &format!("library versions {path}")).lines().count()
}

const ALL: u32 = OFFERED | FEATURE_FILES | FEATURE_READ_STATE;

/// Things sorted by time are not of the same moment, and nobody waits for the server's limits.
fn later(running: &Running) {
    running.advance(60_000);
}

#[test]
fn each_room_is_a_folder_with_its_name() {
    let (fixture, running) = Fixture::new(ALL);
    let mut alice = fixture.sign_in(&running, 0);
    alice.create_room("Plans", &[]).unwrap();
    alice.create_room("Plans", &[]).unwrap();
    alice.create_room("In/Out", &[]).unwrap();
    let old = alice.create_room("Old", &[]).unwrap();
    alice.describe_room(&old, Detail::Archived, ARCHIVED).unwrap();
    alice.open_direct(BOB).unwrap();
    alice.open_direct("").unwrap();
    alice.team(&TeamAsk::Create { name: "Gate crew".into(), people: Vec::new() }).unwrap();

    let mut computer = Computer::new(alice);
    let mut rooms = computer.list("");
    rooms.sort();
    assert_eq!(rooms, ["Gate crew - General/", "In_Out/", "Plans (2)/", "Plans/", "Your files/", &format!("{BOB}/")]);
    computer.write("your files/Mine.txt", "mine").unwrap();
    assert_eq!(computer.list("Your files"), ["Mine.txt"]);
    // They are the app's to make and to remove.
    assert_eq!(computer.tree.make_folder(&names("Other")), Err(Refused::NotAllowed));
    assert_eq!(computer.tree.remove(&names("Plans")), Err(Refused::NotAllowed));
    assert_eq!(computer.go("Plans", "Other"), Err(Refused::NotAllowed));
    assert_eq!(computer.write("loose.txt", "x"), Err(Refused::NotAllowed));
    assert_eq!(computer.tree.list(&names("Old")).unwrap_err(), Refused::NotThere);
    drop(computer.close());
    running.stop();
}

#[test]
fn what_a_program_saves_is_the_next_version_and_never_over_what_it_has_not_seen() {
    let (fixture, running) = Fixture::new(ALL);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    let mut computer = Computer::new(alice);
    computer.write("Plans/Gate.txt", "north").unwrap();
    assert_eq!(computer.read("plans/GATE.txt").unwrap(), "north");
    computer.write("Plans/Gate.txt", "north and south").unwrap();
    computer.write("Plans/Gate.txt", "south").unwrap();
    assert_eq!((versions(&mut bob, &room, "gate.txt"), computer.list("Plans")), (3, vec!["Gate.txt".to_owned()]));

    // Bob saves one that no program here has read: whatever is saved here now is of the one before.
    later(&running);
    let mine = fixture.directory.0.join("Gate.txt");
    fs::write(&mine, "no gate").unwrap();
    command(&mut bob, &room, &format!("library put {}", mine.display()));
    assert_eq!(computer.write("Plans/Gate.txt", "south again"), Err(Refused::Conflict));
    // Also when it is made from another document.
    computer.write("Plans/New.txt", "new").unwrap();
    assert_eq!(computer.copy("Plans/New.txt", "Plans/Gate.txt"), Err(Refused::Conflict));
    assert_eq!(computer.go("Plans/New.txt", "Plans/Gate.txt"), Err(Refused::Conflict));
    assert_eq!(computer.list("Plans"), ["Gate.txt", "New.txt"]);
    // Once it was opened, it can be written over.
    let wait = Instant::now();
    while computer.read("Plans/Gate.txt").unwrap() != "no gate" {
        assert!(wait.elapsed() < WAIT);
        thread::sleep(Duration::from_millis(50));
    }
    later(&running);
    computer.go("Plans/New.txt", "Plans/Gate.txt").unwrap();
    assert_eq!((computer.read("Plans/Gate.txt").unwrap().as_str(), computer.list("Plans").len()), ("new", 1));
    assert_eq!(versions(&mut bob, &room, "gate.txt"), 5);
    drop((computer.close(), bob));
    running.stop();
}

#[test]
fn a_large_file_is_read_from_anywhere_in_it() {
    let (fixture, running) = Fixture::new(ALL);
    let mut alice = fixture.sign_in(&running, 0);
    alice.create_room("Plans", &[]).unwrap();
    let mut computer = Computer::new(alice);
    let text: String = (0..90_000).map(|number| format!("{number:06}\n")).collect();
    assert!(text.len() > 2 * MAX_CHUNK);
    computer.write("Plans/Numbers.txt", &text).unwrap();
    assert!(computer.read("Plans/Numbers.txt").unwrap() == text);
    let mut file = computer.tree.read(&names("Plans/Numbers.txt")).unwrap();
    let mut line = [0; 6];
    for number in [89_999u64, 0, 40_000, 40_002, 39_999] {
        file.seek(SeekFrom::Start(number * 7)).unwrap();
        file.read_exact(&mut line).unwrap();
        assert_eq!(line, *format!("{number:06}").as_bytes());
    }
    assert_eq!(file.seek(SeekFrom::End(0)).unwrap(), text.len() as u64);
    assert_eq!(file.read(&mut line).unwrap(), 0);
    drop(file);
    drop(computer.close());
    running.stop();
}

#[test]
fn things_are_moved_and_copied_in_a_library_and_to_another() {
    let (fixture, running) = Fixture::new(ALL);
    let mut alice = fixture.sign_in(&running, 0);
    let plans = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    alice.create_room("Office", &[]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    let mut computer = Computer::new(alice);
    computer.tree.make_folder(&names("Plans/Site")).unwrap();
    computer.tree.make_folder(&names("Plans/Site/North")).unwrap();
    computer.write("Plans/Site/North/Gate.txt", "one").unwrap();
    computer.write("Plans/Site/North/Gate.txt", "two").unwrap();
    computer.write("Plans/Gate.txt", "other").unwrap();

    // With its versions, also where its old name is taken.
    computer.go("Plans/Site/North/Gate.txt", "Plans/Wall.txt").unwrap();
    assert_eq!((versions(&mut bob, &plans, "wall.txt"), computer.list("Plans")), (2, vec!["Site/".into(), "Gate.txt".into(), "Wall.txt".into()]));
    computer.go("Plans/Wall.txt", "Plans/WALL.txt").unwrap();
    assert_eq!(computer.list("Plans")[2], "WALL.txt");
    later(&running);
    // Neither is moved when only one of the two steps can be done.
    assert_eq!(computer.go("Plans/Gate.txt", "Plans/Site/North/a\u{1}b"), Err(Refused::BadName));
    assert_eq!((computer.list("Plans").len(), computer.list("Plans/Site/North").len()), (3, 0));
    assert_eq!(computer.go("Plans/Site", "Plans/Site/North/Site"), Err(Refused::NotAllowed));
    assert_eq!(computer.go("Plans/Gate.txt", "Plans/None/Gate.txt"), Err(Refused::NoFolder));
    assert_eq!(computer.tree.make_folder(&names("Plans/Site")), Err(Refused::Taken));

    // To the library of another room, with what is in it.
    computer.go("Plans/WALL.txt", "Plans/Site/North/WALL.txt").unwrap();
    later(&running);
    computer.copy("Plans/Site", "Office/Site").unwrap();
    assert_eq!((computer.list("Office/Site"), computer.list("Plans").len()), (vec!["North/".to_owned()], 2));
    computer.go("Plans/Site", "Office/Old").unwrap();
    later(&running);
    assert_eq!((computer.read("Office/Old/North/WALL.txt").unwrap().as_str(), computer.list("Plans")), ("two", vec!["Gate.txt".to_owned()]));
    computer.go("Plans/Gate.txt", "Office/Gate.txt").unwrap();
    assert_eq!((computer.read("Office/Gate.txt").unwrap().as_str(), computer.list("Plans").len()), ("other", 0));
    computer.tree.remove(&names("Office/Old")).unwrap();
    assert_eq!(computer.list("Office"), ["Site/", "Gate.txt"]);
    // What was moved away can be had back.
    assert_eq!(command(&mut bob, &plans, "library bin").lines().count(), 2);
    drop((computer.close(), bob));
    running.stop();
}

#[test]
fn more_than_the_server_takes_at_once_is_done_in_its_time() {
    let (fixture, running) = Fixture::new(ALL);
    let mut alice = fixture.sign_in(&running, 0);
    alice.create_room("Plans", &[]).unwrap();
    let mut computer = Computer::new(alice);
    let (clock, is_done) = (running.clock.clone(), Arc::new(AtomicBool::new(false)));
    let watch = is_done.clone();
    let ticks = thread::spawn(move || {
        while !watch.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(50));
            clock.store(clock_now(&clock) + 1_000, Ordering::SeqCst);
        }
    });
    for number in 0..40 {
        computer.tree.make_folder(&names(&format!("Plans/{number}"))).unwrap();
    }
    is_done.store(true, Ordering::SeqCst);
    ticks.join().unwrap();
    assert_eq!(computer.list("Plans").len(), 40);
    drop(computer.close());
    running.stop();
}

#[test]
fn a_program_uses_them_at_their_address_while_they_are_shown() {
    let (fixture, running) = Fixture::new(ALL);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[]).unwrap();
    let shown = Shown::start(7).unwrap();
    let address = shown.address();
    let (at, top) = address.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let place = shown.place();
    assert!(place.contains(top.trim_end_matches('/')) && place.contains(at.rsplit_once(':').unwrap().1), "{place}");
    let (at, top) = (at.to_owned(), top.to_owned());
    let program = thread::spawn(move || {
        let ask = |head: &str, body: &str| {
            let mut stream = TcpStream::connect(&at).unwrap();
            write!(stream, "{head} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        };
        let put = ask(&format!("PUT /{top}Plans/Gate.txt"), "north");
        let got = ask(&format!("GET /{top}Plans/Gate.txt"), "");
        (put.starts_with("HTTP/1.1 201 "), got.ends_with("\r\n\r\nnorth"))
    });
    serve(&mut alice, &shown.jobs, &mut || program.is_finished()).unwrap();
    let (is_put, is_read) = program.join().unwrap();
    assert!(is_put && is_read);
    assert!(command(&mut alice, &room, "library").starts_with("Gate.txt (5 B), version 1, "));

    drop(shown);

    // A program that waits for an answer is not in the way of the end.
    let shown = Shown::start(7).unwrap();
    let address = shown.address();
    let at = address.split('/').nth(2).unwrap().to_owned();
    let waits = thread::spawn(move || {
        let mut stream = TcpStream::connect(&at).unwrap();
        write!(stream, "PROPFIND /{}Plans HTTP/1.1\r\nHost: {at}\r\nDepth: 1\r\n\r\n", address.rsplit_once(&at).unwrap().1.trim_start_matches('/'))
            .unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        (answer.starts_with("HTTP/1.1 207 "), at)
    });
    thread::sleep(Duration::from_millis(300));
    drop(shown);
    let (is_answered, at) = waits.join().unwrap();
    assert!(!is_answered && TcpStream::connect(at).is_err());
    drop(alice);
    running.stop();
}
