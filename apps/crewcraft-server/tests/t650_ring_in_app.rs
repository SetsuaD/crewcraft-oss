//! T650 end to end, over the real chat server: somebody is rung into a call, lets it ring or joins; a call goes on in a new
//! room with somebody who was not in the first; it is handed over; and the command line does it too.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::call_command;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_READ_STATE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::{Command, RingOutcome};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t650-{}-{nonce}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "meetings test".into() },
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

/// Three enrolled people (Alice, an administrator, Bob and Cy), none of them in a room.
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
        let mut state = fixture.reopen();
        assert_eq!(state.accounts.set_administrator(ALICE, true), Ok(true));
        let running = start(state, wall_ms().saturating_add(STEP_MS), features, Vec::new());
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

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MORE | FEATURE_READ_STATE | FEATURE_CALLS;

/// Somebody's app, and all it said.
struct App {
    worker: Worker,
    events: mpsc::Receiver<Event>,
}

impl App {
    fn next<T>(&self, what: &str, mut wanted: impl FnMut(Event) -> Option<T>) -> T {
        let end = Instant::now() + 2 * WAIT;
        loop {
            let event = self.events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("never: {what}"));
            if let Some(found) = wanted(event) {
                return found;
            }
        }
    }

    fn rings(&self, person: &str, new_room: bool, leave: bool) -> RingOutcome {
        assert!(self.worker.send(Command::CallRing { person: person.into(), new_room, leave }));
        self.outcome(person)
    }

    fn outcome(&self, of: &str) -> RingOutcome {
        self.next("what came of the ring", |event| match event {
            Event::CallRing { person, outcome } if person == of => Some(outcome),
            _ => None,
        })
    }

    /// Nothing of this kind is told for a while.
    fn says_not(&self, unwanted: impl Fn(&Event) -> bool) {
        thread::sleep(Duration::from_millis(1500));
        for event in self.events.try_iter() {
            assert!(!unwanted(&event), "{event:?}");
        }
    }

    /// Where this person is rung, and by whom.
    fn rung(&self) -> (String, u64, String) {
        self.next("the ring", |event| if let Event::Rung { room, call, by } = event { Some((room, call, by)) } else { None })
    }
}

/// The app of `person`, signed in.
fn start_app(fixture: &Fixture, running: &Running, person: usize) -> (Worker, mpsc::Receiver<Event>) {
    let every = WorkerConfig { poll_interval: Duration::from_millis(100), ..WorkerConfig::default() };
    Worker::start_installed(fixture.endpoint(running), fixture.devices[person].clone(), every, Installed::kept_nowhere(), || {}).unwrap()
}

fn app(fixture: &Fixture, running: &Running, person: usize) -> App {
    let (worker, events) = start_app(fixture, running, person);
    assert!(worker.sign_in(fixture.credentials(running, person)));
    let app = App { worker, events };
    app.next("signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    app
}

#[test]
fn a_call_gets_a_third_person_and_is_handed_over() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let pair = alice.create_room("Pair", &[BOB.to_owned()]).unwrap();
    drop(alice);
    let alice = app(&fixture, &running, 0);
    let bob = app(&fixture, &running, 1);
    let cy = app(&fixture, &running, 2);
    assert_eq!(alice.rings(BOB, false, false), RingOutcome::Not("You are in no call.".into()));
    assert!(alice.worker.send(Command::CallStart { room: pair.clone(), video: false }));
    let call = alice.next("her call", |event| if let Event::InCall { call, .. } = event { Some(call) } else { None });

    // Bob does not answer, and answers the second time.
    assert_eq!(alice.rings(BOB, false, false), RingOutcome::Rings);
    assert_eq!(bob.rung(), (pair.clone(), call, ALICE.to_owned()));
    bob.says_not(|event| matches!(event, Event::Rung { .. }));
    running.advance(31_000);
    assert_eq!(alice.outcome(BOB), RingOutcome::NoAnswer);
    assert_eq!(alice.rings(BOB, false, false), RingOutcome::Rings);
    bob.rung();
    assert!(bob.worker.send(Command::CallJoin { room: pair.clone(), call }));
    alice.next("he is in it", |event| match event {
        Event::Calls { open: Some(open), .. } => (open.participants.len() == 2).then_some(()),
        Event::CallRing { outcome, .. } => panic!("he answered: {outcome:?}"),
        _ => None,
    });
    alice.says_not(|event| matches!(event, Event::CallRing { .. }));
    assert_eq!(alice.rings(BOB, false, false), RingOutcome::Not(format!("{BOB} is in the call already.")));

    // Cy is not in the room. The call goes on in a new one, where both are rung, and she leaves it to them.
    assert_eq!(alice.rings(CY, false, true), RingOutcome::NotInRoom);
    assert!(alice.worker.send(Command::CallMute { on: true }));
    let RingOutcome::GoesOnIn(new) = alice.rings(CY, true, true) else { panic!("the new room") };
    let (room, call, by) = cy.rung();
    assert_eq!((room.as_str(), by.as_str()), (new.as_str(), ALICE));
    assert_eq!(bob.rung(), (new.clone(), call, ALICE.to_owned()));
    assert!(cy.worker.send(Command::CallJoin { room: new.clone(), call }));
    cy.next("he is in it", |event| matches!(event, Event::InCall { .. }).then_some(()));
    // Only she is there for him to talk to.
    alice.says_not(|event| matches!(event, Event::LeftCall { .. }));
    assert!(bob.worker.send(Command::CallJoin { room: new.clone(), call }));
    let reason = alice.next("she is out of it", |event| if let Event::LeftCall { reason, .. } = event { Some(reason) } else { None });
    assert_eq!(reason, Some(format!("{CY} is in the call now, and you have left it.")));
    bob.next("they are two", |event| match event {
        Event::Calls { room, open: Some(open), .. } if room == new => (open.participants == [BOB, CY]).then_some(()),
        _ => None,
    });
    drop((alice, bob, cy));
    running.stop();
}

#[test]
fn the_command_line_rings_and_goes_on_in_a_new_room() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let pair = alice.create_room("Pair", &[BOB.to_owned()]).unwrap();
    drop(alice);
    let cy = app(&fixture, &running, 2);
    let started = start_app(&fixture, &running, 0);
    let credentials = fixture.credentials(&running, 0);
    let (types, lines) = mpsc::channel();
    let (say, said) = mpsc::channel();
    let end = thread::spawn(move || call_command::run(&started, credentials, &pair, &lines, &mut |line| drop(say.send(line.to_owned()))));
    let says = |wanted: &str| {
        let end = Instant::now() + 2 * WAIT;
        while !said.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("never: {wanted}")).contains(wanted) {}
    };
    says("You are in the call in");
    types.send(format!("ring {BOB}")).unwrap();
    says(&format!("Ringing {BOB}."));
    types.send(format!("ring {CY}")).unwrap();
    says(&format!("{CY} is not in this room. Type bring {CY}"));
    types.send(format!("bring {CY}")).unwrap();
    says("The call goes on in the new room");
    let (room, call, _) = cy.rung();
    assert!(cy.worker.send(Command::CallJoin { room: room.clone(), call }));
    cy.next("he is in it", |event| matches!(event, Event::InCall { .. }).then_some(()));
    thread::sleep(Duration::from_secs(1));
    types.send("who".into()).unwrap();
    says(CY);
    types.send("leave".into()).unwrap();
    assert_eq!(end.join().unwrap(), Ok(()));
    cy.next("he is alone in it", |event| match event {
        Event::Calls { room: of, open: Some(open), .. } if of == room => (open.participants == [CY]).then_some(()),
        _ => None,
    });
    drop(cy);
    running.stop();
}
