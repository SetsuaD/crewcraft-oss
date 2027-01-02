//! T645: the tabs of a room against a real server over TLS: by the commands of the text interface, and from the app's worker.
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
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::tab_commands::run;
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::library::{Change, TOP};
use crewcraft_proto::request::{
    FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_READ_STATE, FEATURE_ROOM_DETAILS,
};
use crewcraft_proto::tabs::{TabAsk, Tabs, Target};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::tabs::{Ask, News};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t645-{}-{nonce}", std::process::id()));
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
const OFFERED: u32 = FEATURE_LIST_ROOMS
    | FEATURE_CREATE_ROOMS
    | FEATURE_DIRECT
    | FEATURE_MEMBERS
    | FEATURE_ROOM_DETAILS
    | FEATURE_FILES
    | FEATURE_READ_STATE
    | FEATURE_MORE;
fn news<T>(events: &Receiver<Event>, phase: &str, want: impl Fn(News) -> Option<T>) -> T {
    next(events, phase, |event| if let Event::Tabs(news) = event { want(news) } else { None })
}

fn all(events: &Receiver<Event>, phase: &str, names: &[&str]) -> Tabs {
    let same = |tabs: &Tabs| tabs.tabs.iter().map(|tab| tab.name.as_str()).eq(names.iter().copied());
    news(events, phase, |news| if let News::All { tabs, .. } = news { same(&tabs).then_some(tabs) } else { None })
}

#[test]
fn what_one_changes_the_others_see() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut session = fixture.sign_in(&running, 0);
    let yard = session.create_room("Yard", &[BOB.into()]).unwrap();
    let file = session.upload_bytes(&yard, "gate.txt", b"plain words").unwrap().file;
    session.change_library(&yard, Change::NewDocument { folder: TOP, name: "Gate.txt".into(), file }).unwrap();

    let (bob, sees) = fixture.app(&running, 1, POLL);
    news(&sees, "that there are tabs", |news| (news == News::Offered(true)).then_some(()));
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(bob.send(Command::Sync { room: yard.clone() }));
    assert!(all(&sees, "a room without tabs", &[]).may_change);

    let mut told = |command: &str| run(&mut session, &yard, command).unwrap();
    assert_eq!(told("tabs").unwrap(), "This room has no tabs.");
    assert!(told("tab page Map | not an address").unwrap_err().contains("not the address"));
    assert_eq!(told("tab page Map | example.org/map").unwrap(), "Added.");
    assert_eq!(told("tab document Gate | gate.txt").unwrap(), "Added.");
    assert_eq!(told("tab notes Snags").unwrap(), "Added.");
    assert!(told("tab read Map").unwrap_err().contains("no notes"));
    assert_eq!(told("tab line snags | Hinge").unwrap(), "Saved.");
    let listed = told("tabs").unwrap();
    assert!(listed.starts_with("1 Map: https://example.org/map\n2 Gate: Gate.txt, ") && listed.ends_with("\n3 Snags: notes"), "{listed}");
    let tabs = all(&sees, "the three tabs", &["Map", "Gate", "Snags"]);

    // What the app and the text interface write at the same time is kept of both.
    let (snags, room) = (tabs.tabs[2].id, || yard.clone());
    let ask = |ask| assert!(bob.send(Command::Tabs(ask)));
    ask(Ask::Notes { room: room(), tab: snags });
    let notes = news(&sees, "the notes", |news| if let News::Notes { answer, .. } = news { answer.ok() } else { None });
    assert_eq!(notes.text, "Hinge");
    assert_eq!(told("tab line Snags | Lock").unwrap(), "Saved.");
    news(&sees, "the notes with another line", |news| {
        matches!(news, News::Notes { answer: Ok(notes), .. } if notes.text == "Hinge\nLock").then_some(())
    });
    ask(Ask::SaveNotes { room: room(), tab: snags, version: notes.version, text: "Hinges".into() });
    news(&sees, "that somebody was faster", |news| matches!(news, News::NotesSaved { answer: Err(None), .. }).then_some(()));
    let newer = news(&sees, "the notes again", |news| if let News::Notes { answer, .. } = news { answer.ok() } else { None });
    ask(Ask::SaveNotes { room: room(), tab: snags, version: newer.version, text: "Hinges\nLock".into() });
    news(&sees, "that they are saved", |news| matches!(news, News::NotesSaved { answer: Ok(_), .. }).then_some(()));
    assert!(told("tab read Snags").unwrap().starts_with(&format!("Hinges\nLock\nSaved by {BOB}")));
    ask(Ask::CloseNotes);

    let change = TabAsk::Move { tab: snags, place: 0 };
    ask(Ask::Change { room: room(), change });
    all(&sees, "the new order", &["Snags", "Map", "Gate"]);
    news(&sees, "that it is done", |news| matches!(news, News::Changed { answer: Ok(()), .. }).then_some(()));
    ask(Ask::Change { room: room(), change: TabAsk::Add { name: "Gone".into(), target: Target::Document(99) } });
    let why = news(&sees, "why not", |news| if let News::Changed { answer, .. } = news { answer.err() } else { None });
    assert!(why.contains("not there any more"), "{why}");
    assert_eq!(told("tab rename map | Plan").unwrap(), "Renamed.");
    all(&sees, "the other name", &["Snags", "Plan", "Gate"]);
    // Nobody is told of another order in the conversation.
    assert_eq!(told("tab move Snags | 2").unwrap(), "Moved.");
    all(&sees, "the order again", &["Plan", "Snags", "Gate"]);
    assert_eq!(told("tab remove Gate").unwrap(), "Removed.");
    all(&sees, "what is left", &["Plan", "Snags"]);
    // Nothing changes: the list is not told again.
    let until = Instant::now() + 12 * POLL;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        assert!(!matches!(sees.recv_timeout(left), Ok(Event::Tabs(News::All { .. }))));
    }
    drop((bob, session));
    running.stop();
}
