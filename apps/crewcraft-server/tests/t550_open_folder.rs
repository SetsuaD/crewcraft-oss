//! T550: a folder of a library opened in the computer's file manager, from the app's worker to a real server and back: which
//! folder it is, that programs can use it while messages go on, and that nothing of it is left at the end.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::file_manager::FileManager;
use crewcraft::library_commands::run;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::library::{Page, TOP, Where};
use crewcraft_proto::request::{
    FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_ROOM_DETAILS,
};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, News};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t542-{}-{nonce}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "members test".into() },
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

    /// The app's connection for `person`, signed in.
    fn app(&self, running: &Running, person: usize, poll_interval: Duration) -> (Worker, Receiver<Event>) {
        let config = WorkerConfig { poll_interval, first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
        let (worker, events) = Worker::start(self.endpoint(running), self.devices[person].clone(), config, || {}).unwrap();
        assert!(worker.sign_in(self.credentials(running, person)));
        (worker, events)
    }

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

/// What `want` finds in the first event it finds something in.
#[track_caller]
fn next<T>(events: &Receiver<Event>, phase: &str, want: impl Fn(Event) -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    loop {
        let left = end.checked_duration_since(Instant::now());
        let event = left.and_then(|left| events.recv_timeout(left).ok());
        assert!(event.is_some(), "no {phase} in time");
        if let Some(found) = event.and_then(&want) {
            return found;
        }
    }
}

/// Fast enough that a test does not wait for it.
const POLL: Duration = Duration::from_millis(50);
const WITHOUT: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS | FEATURE_ROOM_DETAILS | FEATURE_FILES;
const OFFERED: u32 = WITHOUT | FEATURE_MORE;
const HOME: Where = Where::Folder(TOP);

fn news<T>(events: &Receiver<Event>, phase: &str, want: impl Fn(News) -> Option<T>) -> T {
    next(events, phase, |event| if let Event::Library(news) = event { want(news) } else { None })
}

/// The next first page the window is told of.
fn page(events: &Receiver<Event>) -> Result<Page, String> {
    news(events, "a page", |news| if let News::Page { after: None, answer, .. } = news { Some(answer) } else { None })
}

fn names(page: &Page) -> Vec<&str> {
    page.entries.iter().map(|entry| entry.name.as_str()).collect()
}

fn ask(app: &Worker, ask: Ask) {
    assert!(app.send(Command::Library(ask)));
}

/// What a program at `address` is answered when it asks for `path`.
fn program(address: &str, method: &str, path: &str, body: &str) -> String {
    let (at, top) = address.trim_start_matches("http://").split_once('/').unwrap();
    let Ok(mut stream) = TcpStream::connect(at) else { return "nobody".to_owned() };
    let length = body.len();
    write!(stream, "{method} /{top}{path} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\nDepth: 1\r\nContent-Length: {length}\r\n\r\n{body}")
        .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

/// Asks for a folder before it says that it shows it, as file managers do.
#[derive(Default)]
struct Shelf {
    refuses: AtomicBool,
    /// Where, the names of the folder, and what was there.
    opened: Mutex<Vec<(String, Vec<String>, String)>>,
    /// Where, and what a program was answered while it ended.
    ended: Mutex<Vec<(String, String)>>,
}

impl FileManager for Shelf {
    fn open(&self, address: &str, names: &[String]) -> io::Result<()> {
        let there = program(address, "PROPFIND", &names.join("/"), "");
        self.opened.lock().unwrap().push((address.to_owned(), names.to_vec(), there));
        if self.refuses.load(Ordering::SeqCst) { Err(io::Error::other("No window.")) } else { Ok(()) }
    }

    fn end(&self, address: &str) {
        // What is in a file is not kept, so the server would have to be asked.
        let answer = program(address, "PUT", "Site/Late.txt", "late");
        self.ended.lock().unwrap().push((address.to_owned(), answer));
    }
}

fn opened(events: &Receiver<Event>) -> Result<(), String> {
    news(events, "what came of opening it", |news| if let News::Opened(answer) = news { Some(answer) } else { None })
}

fn shut(events: &Receiver<Event>) {
    news(events, "that it was shut", |news| matches!(news, News::Shut).then_some(()));
}

fn ends(shelf: &Shelf) -> usize {
    shelf.ended.lock().unwrap().len()
}

#[test]
fn a_folder_opens_and_programs_use_it_while_messages_go_on() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut session = fixture.sign_in(&running, 0);
    let room = session.create_room("Site", &[BOB.into()]).unwrap();
    for command in ["library new Plans", "library new Plans/North"] {
        run(&mut session, &room, command).unwrap().unwrap();
    }
    let (bob, sees) = fixture.app(&running, 1, POLL);
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    ask(&bob, Ask::Show { room: room.clone(), at: HOME });
    let plans = page(&sees).unwrap().entries[0].entry;

    let shelf = Arc::new(Shelf::default());
    assert!(bob.open_folder(room.clone(), plans, shelf.clone()));
    assert_eq!(opened(&sees), Ok(()));
    let (address, names_shown, there) = shelf.opened.lock().unwrap()[0].clone();
    assert_eq!(names_shown, ["Site", "Plans"]);
    assert!(there.starts_with("HTTP/1.1 207 ") && there.contains("North"), "{there}");

    // What a program saves is in the library, and the window hears of it.
    assert!(program(&address, "PUT", "Site/Gates.txt", "north").starts_with("HTTP/1.1 201 "));
    assert_eq!(names(&page(&sees).unwrap()), ["Plans", "Gates.txt"]);

    // Programs that ask without a pause are not in the way of a message.
    let asks = Arc::new(AtomicBool::new(true));
    let programs: Vec<_> = (0..4)
        .map(|_| {
            let (asks, address) = (asks.clone(), address.clone());
            thread::spawn(move || {
                while asks.load(Ordering::SeqCst) {
                    program(&address, "GET", "Site/Gates.txt", "");
                }
            })
        })
        .collect();
    session.post(&room, "The gates are open.").unwrap();
    next(&sees, "the message", |event| matches!(event, Event::Newest { .. }).then_some(()));
    asks.store(false, Ordering::SeqCst);
    programs.into_iter().for_each(|program| program.join().unwrap());

    // Another folder is at the same place, and one that does not open takes nothing away.
    shelf.refuses.store(true, Ordering::SeqCst);
    let north = session.library_page(&room, Where::Folder(plans), None).unwrap().entries[0].entry;
    assert!(bob.open_folder(room.clone(), north, shelf.clone()));
    assert_eq!(opened(&sees), Err("No window.".to_owned()));
    let (same, names_shown, _) = shelf.opened.lock().unwrap()[1].clone();
    assert_eq!((same, names_shown), (address.clone(), ["Site", "Plans", "North"].map(str::to_owned).to_vec()));
    assert!(program(&address, "GET", "Site/Gates.txt", "").ends_with("north"));

    // Asked back: whoever still wants something is told so at once, and then nobody is there.
    assert_eq!(ends(&shelf), 0);
    ask(&bob, Ask::ShutFolders);
    shut(&sees);
    let (ended, answer) = shelf.ended.lock().unwrap()[0].clone();
    assert!(ended == address && answer.starts_with("HTTP/1.1 503 "), "{answer}");
    assert_eq!(program(&address, "GET", "Site/Gates.txt", ""), "nobody");
    drop((bob, session));
    running.stop();
}

#[test]
fn nothing_is_left_when_it_does_not_open_or_the_person_is_gone() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut session = fixture.sign_in(&running, 0);
    let room = session.create_room("Site", &[BOB.into()]).unwrap();
    let old = session.create_room("Old", &[BOB.into()]).unwrap();
    session.describe_room(&old, Detail::Archived, ARCHIVED).unwrap();
    let (bob, sees) = fixture.app(&running, 1, POLL);
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));

    // Without a file manager, a room that is not shown, a folder that is not there: nothing is begun.
    let shelf = Arc::new(Shelf::default());
    ask(&bob, Ask::OpenFolder { room: room.clone(), folder: TOP });
    assert!(opened(&sees).is_err());
    for (room, folder) in [(&old, TOP), (&room, 9)] {
        assert!(bob.open_folder(room.clone(), folder, shelf.clone()));
        assert!(opened(&sees).is_err());
    }
    assert_eq!((shelf.opened.lock().unwrap().len(), ends(&shelf)), (0, 0));

    shelf.refuses.store(true, Ordering::SeqCst);
    assert!(bob.open_folder(room.clone(), TOP, shelf.clone()));
    assert_eq!(opened(&sees), Err("No window.".to_owned()));
    assert_eq!(ends(&shelf), 1);

    // Signing out ends it, and so do closing the app and a session that has run out. A server that is away does not.
    shelf.refuses.store(false, Ordering::SeqCst);
    assert!(bob.open_folder(room.clone(), TOP, shelf.clone()));
    assert_eq!(opened(&sees), Ok(()));
    assert!(bob.sign_out());
    shut(&sees);
    assert_eq!(ends(&shelf), 2);
    let bobs = fixture.credentials(&running, 1);
    assert!(bob.sign_in(bobs));
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(bob.open_folder(room.clone(), TOP, shelf.clone()));
    assert_eq!(opened(&sees), Ok(()));
    drop(bob);
    assert_eq!(ends(&shelf), 3);
    let (bob, sees) = fixture.app(&running, 1, POLL);
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(bob.open_folder(room, TOP, shelf.clone()));
    assert_eq!(opened(&sees), Ok(()));
    drop(session);
    let signed_in = |event| matches!(event, Event::SignedIn { .. }).then_some(());
    let (address, was) = (running.address.to_string(), clock_now(&running.clock));
    running.stop();
    let running = start_at(&address, fixture.reopen(), was.saturating_add(STEP_MS), OFFERED, Vec::new());
    next(&sees, "session resumed", signed_in);
    let at = shelf.opened.lock().unwrap().last().unwrap().0.clone();
    assert!(program(&at, "PROPFIND", "Site/", "").starts_with("HTTP/1.1 207 "));
    assert_eq!(ends(&shelf), 3);
    let was = clock_now(&running.clock);
    running.stop();
    let running = start_at(&address, fixture.reopen(), was.saturating_add(13 * 60 * 60 * 1000), OFFERED, Vec::new());
    shut(&sees);
    let ended = shelf.ended.lock().unwrap().clone();
    assert_eq!(ended.len(), 4);
    assert!(ended.iter().all(|(address, _)| program(address, "GET", "", "") == "nobody"));
    drop(bob);
    running.stop();
}
