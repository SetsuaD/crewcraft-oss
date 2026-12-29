//! T487 end to end: a person hands the server a message to send later and closes the app; the server sends it at its time, also
//! when it was restarted in between; and the command line hands in, lists, sends and takes back.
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

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::room_view::Shown;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::later::{Act, Draft, Waiting};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_ROOM_DETAILS};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t487-{}-{nonce}", std::process::id()));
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
const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_ROOM_DETAILS | FEATURE_MORE;

const HOUR: u64 = 3_600_000;

fn signed_in(events: &Receiver<Event>) {
    next(events, "being signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
}

/// What waits, the next time the app says so.
#[track_caller]
fn waits(events: &Receiver<Event>, phase: &str) -> Vec<Waiting> {
    next(events, phase, |event| if let Event::Waiting(waiting) = event { Some(waiting) } else { None })
}

/// Every message of `room` that says something, as `session` reads it, once there are `count`.
#[track_caller]
fn said(session: &mut SignedInSession, room: &str, count: usize) -> Vec<String> {
    let end = Instant::now() + WAIT;
    loop {
        let shown = session.sync(room).unwrap().1;
        let said: Vec<String> = shown.into_iter().filter_map(|shown| if let Shown::Line(line) = shown { Some(line.html) } else { None }).collect();
        if said.len() >= count {
            return said;
        }
        assert!(Instant::now() < end, "{said:?}");
        thread::sleep(POLL);
    }
}

#[test]
fn the_server_sends_it_while_the_app_is_closed() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    drop(alice);
    let (app, sees) = fixture.app(&running, 0, POLL);
    assert!(next(&sees, "that it can", |event| if let Event::LaterOffered(offered) = event { Some(offered) } else { None }));
    signed_in(&sees);
    let at_ms = clock_now(&running.clock) + HOUR;
    let draft = |text: &str, at_ms| Draft { room: room.clone(), at_ms, importance: None, quoted: None, text: text.into(), files: Vec::new() };
    let answer = |event| if let Event::KeptForLater(answer) = event { Some(answer) } else { None };
    assert!(app.send(Command::SendLater { draft: draft("later", at_ms) }));
    assert_eq!(next(&sees, "that it is kept", answer), Ok(()));
    let number = waits(&sees, "that it waits")[0].number;
    assert!(app.send(Command::SendLater { draft: draft("", at_ms) }));
    assert!(next(&sees, "that an empty one is not", answer).is_err());
    assert!(app.send(Command::SendLater { draft: draft("never", at_ms + 1) }));
    let never = waits(&sees, "both")[1].number;
    assert!(app.send(Command::Waiting { act: Act::Change { number, at_ms, text: "changed".into() } }));
    assert_eq!(waits(&sees, "the change")[0].text, "changed");
    assert!(app.send(Command::Waiting { act: Act::Remove(never) }));
    assert_eq!(waits(&sees, "that one is gone").len(), 1);
    assert!(app.send(Command::Waiting { act: Act::Remove(never) }));
    let why = next(&sees, "that it is gone already", |event| if let Event::WaitingFailed(why) = event { Some(why) } else { None });
    assert!(why.contains("does not wait any more"), "{why}");
    // One that is sent now leaves the list by itself.
    assert!(app.send(Command::SendLater { draft: draft("at once", at_ms) }));
    let number = waits(&sees, "one more")[1].number;
    assert!(app.send(Command::Waiting { act: Act::Change { number, at_ms: 0, text: "at once".into() } }));
    assert_eq!(waits(&sees, "that it is to be sent").len(), 2);
    assert_eq!(waits(&sees, "that it was sent").len(), 1);
    drop(app);
    running.stop();

    // Its time comes while the server is not running: it is sent when the server runs again.
    let running = start(fixture.reopen(), at_ms + 1, OFFERED, Vec::new());
    let mut bob = fixture.sign_in(&running, 1);
    bob.list_rooms().unwrap();
    assert_eq!(said(&mut bob, &room, 2), ["at once", "changed"]);

    // The same on the command line.
    let mut alice = fixture.sign_in(&running, 0);
    alice.list_rooms().unwrap();
    let say = |session: &mut SignedInSession, command: &str| crewcraft::room_commands::run(session, &room, command).unwrap();
    assert!(say(&mut alice, "waiting").unwrap().contains("No message waits"));
    assert!(say(&mut alice, "later 2001-01-01 08:00 too late").unwrap_err().contains("has passed"));
    assert!(say(&mut alice, "later 08:00 tomorrow").is_err());
    let tomorrow = crewcraft_desktop_ui::utc_time(clock_now(&running.clock) + 48 * HOUR);
    let tomorrow = &tomorrow[..16];
    say(&mut alice, &format!("later {tomorrow} from the terminal")).unwrap();
    say(&mut alice, &format!("later {tomorrow} not this")).unwrap();
    let listed = say(&mut alice, "waiting").unwrap();
    assert!(listed.lines().count() == 2 && listed.contains(&room) && listed.contains("from the terminal"), "{listed}");
    let numbers: Vec<&str> = listed.lines().filter_map(|line| line.split(' ').next()).collect();
    assert!(say(&mut bob, "waiting").unwrap().contains("No message waits"), "nobody else's");
    assert_eq!(say(&mut alice, &format!("waiting delete {}", numbers[1])).unwrap().lines().count(), 1);
    say(&mut alice, &format!("waiting now {}", numbers[0])).unwrap();
    assert_eq!(said(&mut bob, &room, 3), ["at once", "changed", "from the terminal"]);
    assert!(say(&mut alice, "waiting").unwrap().contains("No message waits"));
    drop((alice, bob));
    running.stop();
}

/// Somebody who cannot use the server any more says nothing on it, whatever they wrote before.
#[test]
fn a_removed_persons_message_is_not_sent() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    bob.list_rooms().unwrap();
    let at_ms = clock_now(&running.clock) + HOUR;
    let draft = |text: &str| Draft { room: room.clone(), at_ms, importance: None, quoted: None, text: text.into(), files: Vec::new() };
    bob.send_later(draft("from Bob")).unwrap();
    alice.send_later(draft("from Alice")).unwrap();
    drop((alice, bob));
    running.stop();
    let mut state = fixture.reopen();
    state.accounts.reset_person(BOB).unwrap();
    let running = start(state, at_ms + 1, OFFERED, Vec::new());
    let mut alice = fixture.sign_in(&running, 0);
    alice.list_rooms().unwrap();
    assert_eq!(said(&mut alice, &room, 1), ["from Alice"]);
    drop(alice);
    running.stop();
}
