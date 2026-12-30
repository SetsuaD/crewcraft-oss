//! T547: links to a document from the app's worker to a real server over TLS and back: making one, opening it, saving a new
//! version by it, and what is said when that does not work.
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
use crewcraft_proto::library::{TOP, Where};
use crewcraft_proto::library_shares::Ask as Links;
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
use crewcraft_ui_model::library::{Ask, LinkAnswer, News, Put};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t547-{}-{nonce}", std::process::id()));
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

fn news<T>(events: &Receiver<Event>, phase: &str, want: impl Fn(News) -> Option<T>) -> T {
    next(events, phase, |event| if let Event::Library(news) = event { want(news) } else { None })
}

fn link(events: &Receiver<Event>, phase: &str) -> (Links, Result<LinkAnswer, String>) {
    news(events, phase, |news| if let News::Share { ask, answer } = news { Some((ask, answer)) } else { None })
}

fn ask(app: &Worker, ask: Ask) {
    assert!(app.send(Command::Library(ask)));
}

#[test]
fn a_document_is_shared_and_changed_by_a_link() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut session = fixture.sign_in(&running, 0);
    let room = session.create_room("Site", &[]).unwrap();
    let file = fixture.directory.0.join("Gates.txt");
    fs::write(&file, "north gate").unwrap();
    run(&mut session, &room, &format!("library put {}", file.display())).unwrap().unwrap();
    let entry = session.library_page(&room, Where::Folder(TOP), None).unwrap().entries[0].entry;
    drop(session);

    let (alice, hers) = fixture.app(&running, 0, POLL);
    next(&hers, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    let make = |may_save| Links::Make { room: room.clone(), entry, may_save, days: 7 };
    let made = |may_save| {
        running.advance(1000);
        ask(&alice, Ask::Share(make(may_save)));
        let (asked, answer) = link(&hers, "the link");
        assert_eq!(asked, make(may_save));
        let Ok(LinkAnswer::Made(share)) = answer else { panic!("{answer:?}") };
        share
    };
    let (reads, saves) = (made(false), made(true));

    // Bob is in no room with her. He sends through a room of his own.
    let (bob, his) = fixture.app(&running, 1, POLL);
    next(&his, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    let own = fixture.sign_in(&running, 1).create_room("Bob's", &[]).unwrap();
    let open = |share| {
        ask(&bob, Ask::Share(Links::Open { share }));
        link(&his, "what it leads to").1
    };
    assert_eq!(open([9; 16]), Err("This link does not work, or not any more.".to_owned()));
    let Ok(LinkAnswer::Shared(shared)) = open(saves) else { panic!() };
    assert_eq!((shared.name.as_str(), shared.document.version, shared.may_save), ("Gates.txt", 1, true));
    let to = fixture.directory.0.join("copy.txt");
    let save = Command::Save { file: shared.document.file, size: shared.document.size, name: shared.name.clone(), to: Some(to.clone()) };
    assert!(bob.send(save));
    next(&his, "the file", |event| matches!(event, Event::Saved { .. }).then_some(()));
    assert_eq!(fs::read_to_string(&to).unwrap(), "north gate");

    fs::write(&to, "both gates").unwrap();
    let put = |share, seen, path: &PathBuf| ask(&bob, Ask::Put { room: own.clone(), put: Put::Share { share, seen }, path: path.clone() });
    put(saves, 1, &to);
    let (asked, answer) = link(&his, "the version");
    assert!(matches!(asked, Links::Save { share, seen: 1, .. } if share == saves), "{asked:?}");
    assert_eq!(answer, Ok(LinkAnswer::Saved(2)));
    // One who has not seen it writes over nothing, and one that was not sent is said for the same link.
    put(saves, 1, &to);
    assert!(link(&his, "the refusal").1.unwrap_err().contains("version"));
    put(saves, 2, &fixture.directory.0.join("none.txt"));
    let (asked, answer) = link(&his, "that it was not sent");
    assert!(matches!(asked, Links::Save { share, .. } if share == saves) && answer.is_err(), "{asked:?}");
    assert!(open(reads).is_ok());
    put(reads, 2, &to);
    assert_eq!(link(&his, "that he may not").1.unwrap_err(), "With this link you can open the document, but not save it.");

    ask(&alice, Ask::Share(Links::List { room: room.clone(), entry }));
    let Ok(LinkAnswer::Links(links)) = link(&hers, "the links").1 else { panic!() };
    assert_eq!(links.iter().map(|link| (link.share, link.opened.len())).collect::<Vec<_>>(), [(saves, 1), (reads, 1)]);
    ask(&alice, Ask::Share(Links::End { room: room.clone(), share: saves }));
    assert_eq!(link(&hers, "its end").1, Ok(LinkAnswer::Ended));
    assert!(open(saves).is_err());
    put(saves, 2, &to);
    assert_eq!(link(&his, "that it ended").1.unwrap_err(), "The link does not work any more.");
    for _ in 0..9 {
        made(false);
    }
    ask(&alice, Ask::Share(make(false)));
    assert!(link(&hers, "that there are enough").1.unwrap_err().contains("End one first."));
    drop((alice, bob));
    running.stop();
}
