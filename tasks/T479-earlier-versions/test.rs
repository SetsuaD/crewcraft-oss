//! T479 end to end: what a message said before each edit is there for its author and for an admin or an owner of the room,
//! also after a restart of the server and however often it was edited; not for others; and the audit log names who read
//! someone else's.
#![allow(clippy::unwrap_used)]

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

use crewcraft::chat_session::ChatError;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::lab_client::LabError;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t319a-{}-{nonce}", std::process::id()));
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
const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS | FEATURE_MORE;

/// What the audit log says was done to messages, and by whom.
fn done_to_messages(fixture: &Fixture) -> Vec<(String, String)> {
    let entries = crewcraft_server::audit_file::read(&fixture.directory.0.join("server")).unwrap();
    entries.into_iter().filter(|entry| entry.action.starts_with("message.")).map(|entry| (entry.actor, entry.action)).collect()
}

/// The words of the earlier versions of the message at `target`, newest first.
fn earlier(session: &mut SignedInSession, room: &str, target: u64) -> Vec<String> {
    let (versions, older) = session.earlier_versions(room, target).unwrap();
    assert!(!older);
    versions.into_iter().map(|version| version.html).collect()
}

/// Whether the server refuses to tell the earlier versions, with this code.
fn refused(session: &mut SignedInSession, room: &str, target: u64, code: u16) -> bool {
    matches!(session.earlier_versions(room, target), Err(LabError::Chat(ChatError::Rejected(answer))) if answer == code)
}

#[test]
fn its_author_and_an_admin_read_what_a_message_said_before() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let mut bob = fixture.sign_in(&running, 1);
    let mut cy = fixture.sign_in(&running, 2);
    let room = alice.create_room("Plans", &[BOB.to_owned(), CY.to_owned()]).unwrap();
    alice.change_member(&room, BOB, MemberChange::MakeAdmin, MemberRole::Member).unwrap();
    let plain = cy.post(&room, "never changed").unwrap();
    let target = cy.post(&room, "at nine").unwrap();
    bob.post(&room, "in between").unwrap();
    cy.edit(&room, target, "at **ten**").unwrap();
    let changed = clock_now(&running.clock);
    running.advance(STEP_MS);
    cy.edit(&room, target, "at eleven").unwrap();

    let before = ["at <strong>ten</strong>", "at nine"];
    assert_eq!(earlier(&mut cy, &room, target), before);
    assert_eq!(earlier(&mut cy, &room, plain), [""; 0]);
    let (versions, _) = cy.earlier_versions(&room, target).unwrap();
    let until: Vec<u64> = versions.iter().filter_map(|version| version.until_ms).collect();
    assert!(until.len() == 2 && until[0] > changed && until[1] <= changed, "{until:?} {changed}");
    assert_eq!(done_to_messages(&fixture), [], "their own words are nobody's business but theirs");

    assert_eq!(earlier(&mut bob, &room, target), before);
    let read = |who: &str| (who.to_owned(), format!("message.versions {room} {target} by {CY}"));
    assert_eq!(done_to_messages(&fixture), [read(BOB)]);
    // A message that was never edited says nothing about anyone.
    assert_eq!(earlier(&mut bob, &room, plain), [""; 0]);
    assert_eq!(done_to_messages(&fixture).len(), 1);

    let theirs = bob.post(&room, "not for Cy").unwrap();
    bob.edit(&room, theirs, "for Cy").unwrap();
    assert!(refused(&mut cy, &room, theirs, 3));

    drop((alice, bob, cy));
    running.stop();
    let running = start(fixture.reopen(), wall_ms().saturating_add(4 * STEP_MS), OFFERED, Vec::new());
    let mut cy = fixture.sign_in(&running, 2);
    assert_eq!(cy.earlier_versions(&room, target).unwrap(), (versions, false), "the same after a restart");
    cy.delete(&room, target).unwrap();
    assert!(refused(&mut cy, &room, target, 5), "deleted with all it ever said");
    drop(cy);
    running.stop();
}

#[test]
fn a_message_edited_many_times_has_them_all() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[]).unwrap();
    let target = alice.post(&room, "text 0").unwrap();
    for edit in 1..=40 {
        running.advance(STEP_MS);
        alice.edit(&room, target, &format!("text {edit}")).unwrap();
    }
    let want: Vec<String> = (0..40).rev().map(|edit| format!("text {edit}")).collect();
    assert_eq!(earlier(&mut alice, &room, target), want);
    for edit in 41..=100 {
        running.advance(STEP_MS);
        alice.edit(&room, target, &format!("text {edit}")).unwrap();
    }
    let (versions, older) = alice.earlier_versions(&room, target).unwrap();
    assert!(older && versions.len() < 100);
    assert_eq!(versions[0].html, "text 99");
    drop(alice);
    running.stop();
}

#[test]
fn in_a_direct_message_only_the_author_reads_them_and_the_app_says_why_not() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.open_direct(BOB).unwrap();
    let target = alice.post(&room, "a hasty word").unwrap();
    alice.edit(&room, target, "a kind word").unwrap();
    assert_eq!(earlier(&mut alice, &room, target), ["a hasty word"]);

    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    assert!(next(&bob_sees, "whether versions are offered", |event| if let Event::VersionsOffered(offered) = event { Some(offered) } else { None }));
    assert!(bob.send(Command::ListVersions { room: room.clone(), target }));
    let answer = next(&bob_sees, "the answer", |event| match event {
        Event::Versions { room: of, target: at, answer } if of == room && at == target => Some(answer),
        _ => None,
    });
    assert_eq!(answer, Err("You may not read its earlier versions any more.".to_owned()));
    assert_eq!(done_to_messages(&fixture), []);

    // The command line reads them too.
    let said = crewcraft::room_commands::run(&mut alice, &room, &format!("versions {target}")).unwrap().unwrap();
    assert!(said.starts_with("Until ") && said.ends_with(": a hasty word"), "{said}");
    drop((alice, bob));
    running.stop();
}
