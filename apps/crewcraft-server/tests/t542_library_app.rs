//! T542: a room's library from the app's worker to a real server over TLS and back: what is shown follows what others do, a
//! file goes into the folder or is offered as the next version of the one there, and a server without libraries is not asked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::library_commands::run;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::library::{Change, Page, TOP, Where};
use crewcraft_proto::request::{
    FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_ROOM_DETAILS,
};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::library::{Ask, News, NotPut, Put};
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

fn put(events: &Receiver<Event>) -> (String, Result<(), NotPut>) {
    news(events, "what came of the file", |news| if let News::Put { name, answer, .. } = news { Some((name, answer)) } else { None })
}

fn changed(events: &Receiver<Event>) -> Result<(), String> {
    news(events, "what came of the change", |news| if let News::Changed { answer, .. } = news { Some(answer) } else { None })
}

fn ask(app: &Worker, ask: Ask) {
    assert!(app.send(Command::Library(ask)));
}

#[test]
fn the_window_follows_the_library_and_fills_it() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut session = fixture.sign_in(&running, 0);
    let room = session.create_room("Site", &[BOB.into()]).unwrap();
    let (bob, sees) = fixture.app(&running, 1, POLL);
    assert!(news(&sees, "whether it is offered", |news| if let News::Offered(offered) = news { Some(offered) } else { None }));
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    ask(&bob, Ask::Show { room: room.clone(), at: HOME });
    assert_eq!(names(&page(&sees).unwrap()), [""; 0]);
    // What somebody else does there is told by itself, and nothing while nobody does anything.
    thread::sleep(POLL * 12);
    run(&mut session, &room, "library new Plans").unwrap().unwrap();
    assert_eq!(names(&page(&sees).unwrap()), ["Plans"]);

    let file = fixture.directory.0.join("Gates.txt");
    fs::write(&file, "north gate").unwrap();
    let add = |to, path: &PathBuf| ask(&bob, Ask::Put { room: room.clone(), put: to, path: path.clone() });
    add(Put::New { folder: TOP }, &file);
    assert_eq!(put(&sees), ("Gates.txt".to_owned(), Ok(())));
    let there = page(&sees).unwrap();
    assert_eq!(names(&there), ["Plans", "Gates.txt"]);
    let gates = there.entries[1].entry;

    // The same name again: the file is on the server, to be taken for the next version.
    fs::write(&file, "both gates").unwrap();
    add(Put::New { folder: TOP }, &file);
    let (_, answer) = put(&sees);
    let Err(NotPut::Taken { entry, seen, file: sent }) = answer else { panic!("{answer:?}") };
    assert_eq!((entry, seen), (gates, 1));
    ask(&bob, Ask::Change { room: room.clone(), change: Change::NewVersion { entry, seen, file: sent } });
    assert_eq!(changed(&sees), Ok(()));
    assert_eq!(page(&sees).unwrap().entries[1].document.unwrap().version, 2);
    // The window waits for the page after each change, also after one that comes to nothing.
    ask(&bob, Ask::Change { room: room.clone(), change: Change::Rename { entry, name: "Gates.txt".into() } });
    assert_eq!(changed(&sees), Ok(()));
    page(&sees).unwrap();
    // Somebody who has seen only the first one writes over nothing.
    add(Put::Version { entry: gates, seen: 1 }, &file);
    let (name, answer) = put(&sees);
    assert!(name == "Gates.txt" && matches!(&answer, Err(NotPut::Refused(why)) if why.contains("version")), "{answer:?}");
    ask(&bob, Ask::Versions { room: room.clone(), entry: gates });
    let versions = news(&sees, "the versions", |news| if let News::Versions { answer, .. } = news { Some(answer) } else { None }).unwrap();
    assert_eq!(versions.iter().map(|version| version.number).collect::<Vec<_>>(), [2, 1]);

    // A file that is not there is said by its name; one the phone's picker made goes away once it was sent.
    add(Put::New { folder: TOP }, &fixture.directory.0.join("none.txt"));
    let (name, answer) = put(&sees);
    assert!(name == "none.txt" && matches!(answer, Err(NotPut::Refused(_))), "{answer:?}");
    let copy = fixture.directory.0.join("photo.jpg");
    fs::write(&copy, "a photo").unwrap();
    assert!(bob.send_copy(room.clone(), copy.clone(), Some(Put::New { folder: there.entries[0].entry })));
    assert_eq!(put(&sees), ("photo.jpg".to_owned(), Ok(())));
    assert!(!copy.exists());

    // A refusal says why, and the folder that is shown going away is told once.
    ask(&bob, Ask::Change { room: room.clone(), change: Change::NewFolder { folder: TOP, name: "plans".into() } });
    assert_eq!(changed(&sees).unwrap_err(), "The folder has something with that name.");
    ask(&bob, Ask::Show { room: room.clone(), at: Where::Folder(there.entries[0].entry) });
    let shown = next(&sees, "the folder", |event| match event {
        Event::Library(News::Page { at, answer: Ok(page), .. }) if at != HOME => Some(page),
        _ => None,
    });
    assert_eq!((names(&shown), shown.path.len()), (vec!["photo.jpg"], 1));
    run(&mut session, &room, "library delete Plans").unwrap().unwrap();
    assert!(page(&sees).is_err());
    ask(&bob, Ask::Show { room, at: Where::Bin });
    assert_eq!(names(&page(&sees).unwrap()), ["Plans"]);
    drop((bob, session));
    running.stop();
}

#[test]
fn a_server_without_libraries_is_not_asked() {
    let (fixture, running) = Fixture::new(WITHOUT);
    let (alice, sees) = fixture.app(&running, 0, POLL);
    assert!(!news(&sees, "whether it is offered", |news| if let News::Offered(offered) = news { Some(offered) } else { None }));
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    ask(&alice, Ask::Show { room: "crew-site".into(), at: HOME });
    assert_eq!(page(&sees).unwrap_err(), "This server has no libraries.");
    // And the connection is as good as before.
    ask(&alice, Ask::Change { room: "crew-site".into(), change: Change::NewFolder { folder: TOP, name: "Plans".into() } });
    assert!(changed(&sees).is_err());
    drop(alice);
    running.stop();
}
