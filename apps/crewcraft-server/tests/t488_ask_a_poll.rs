//! T488 end to end: a poll asked in one app shows in another, where a choice counts at once in both; who chose what, the end of a
//! poll, what is refused; and all of it on the command line.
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
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::polls::{NewPoll, Polls};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t488-{}-{nonce}", std::process::id()));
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

fn signed_in(events: &Receiver<Event>) {
    next(events, "being signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
}

/// The polls of the open room, the next time the app says so and `wanted` holds.
#[track_caller]
fn polls(events: &Receiver<Event>, phase: &str, wanted: impl Fn(&Polls) -> bool) -> Polls {
    next(events, phase, |event| if let Event::Polls { polls, .. } = event { Some(polls).filter(&wanted) } else { None })
}

fn poll(question: &str, several: bool, named: bool) -> NewPoll {
    NewPoll { question: question.into(), choices: ["Monday", "Friday"].map(String::from).into(), several, named }
}

#[test]
fn a_poll_is_asked_answered_and_closed() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    drop(alice);
    let (asker, asks) = fixture.app(&running, 0, POLL);
    assert!(next(&asks, "that it can", |event| if let Event::PollsOffered(offered) = event { Some(offered) } else { None }));
    signed_in(&asks);
    let (voter, votes) = fixture.app(&running, 1, POLL);
    signed_in(&votes);
    for app in [&asker, &voter] {
        assert!(app.send(Command::Sync { room: room.clone() }));
    }
    polls(&votes, "that there is none", |told| told.polls.is_empty());

    let answer = |event| if let Event::PollPosted(answer) = event { Some(answer) } else { None };
    assert!(asker.send(Command::PostPoll { room: room.clone(), poll: poll("When?", false, true) }));
    assert_eq!(next(&asks, "that it is asked", answer), Ok(()));
    let told = polls(&votes, "the poll", |told| !told.polls.is_empty());
    let cursor = told.polls[0].cursor;
    assert!(told.polls[0].question == "When?" && !told.polls[0].may_close);

    // One change shows in both apps; the names only where they were asked for.
    assert!(asker.send(Command::PollNames { room: room.clone(), cursor: Some(cursor) }));
    assert!(voter.send(Command::Vote { room: room.clone(), cursor, choices: 0b10 }));
    let mine = polls(&votes, "his own choice", |told| told.polls[0].people == 1);
    assert!(mine.polls[0].mine == 0b10 && mine.names.is_empty());
    let told = polls(&asks, "the choice, with the name", |told| told.polls.first().is_some_and(|poll| poll.people == 1));
    assert_eq!((told.polls[0].choices[1].1, told.names), (1, vec![(1, BOB.to_owned())]));

    let failed = |event| if let Event::PollFailed(why) = event { Some(why) } else { None };
    assert!(voter.send(Command::ClosePoll { room: room.clone(), cursor }));
    next(&votes, "that he cannot close it", failed);
    polls(&votes, "how it is, again", |told| !told.polls[0].closed);
    assert!(asker.send(Command::ClosePoll { room: room.clone(), cursor }));
    polls(&votes, "that it is closed", |told| told.polls[0].closed);
    assert!(voter.send(Command::Vote { room: room.clone(), cursor, choices: 0b01 }));
    let why = next(&votes, "that he is late", failed);
    assert!(why.contains("closed"), "{why}");
    assert_eq!(polls(&votes, "what counts", |_| true).polls[0].mine, 0b10);

    let bad = NewPoll { choices: vec!["Monday".into()], ..poll("When?", false, false) };
    assert!(asker.send(Command::PostPoll { room: room.clone(), poll: bad }));
    assert!(next(&asks, "that one choice is none", answer).is_err());
    drop((asker, voter));

    // The same on the command line.
    let [mut alice, mut bob] = [0, 1].map(|person| fixture.sign_in(&running, person));
    let run = |session: &mut SignedInSession, command: &str| crewcraft::room_commands::run(session, &room, command).unwrap();
    let old = run(&mut bob, "polls").unwrap();
    assert!(old.contains("When? (Closed. 1 person voted; everybody here can see who chose what.)") && old.contains("*2. Friday: 1"), "{old}");
    assert!(!old.contains(BOB) && run(&mut alice, &format!("polls {cursor}")).unwrap().contains(&format!("Friday: 1 {BOB}")));
    for (wrong, says) in
        [("poll Who?", "2 to 10 choices"), ("poll  | A | B", "question"), ("poll --secret Who? | A | B", "--secret"), ("poll Who? | A | A", "same")]
    {
        let why = run(&mut alice, wrong).unwrap_err();
        assert!(why.contains(says), "{wrong}: {why}");
    }
    let said = run(&mut alice, "poll --several Who comes? | Ana | Bo | Cy").unwrap();
    let cursor = said.trim_end_matches('.').rsplit(' ').next().unwrap().to_owned();
    let voted = run(&mut bob, &format!("vote {cursor} 1 3")).unwrap();
    assert!(voted.contains("*1. Ana: 1") && voted.contains(" 2. Bo: 0") && voted.contains("*3. Cy: 1"), "{voted}");
    assert!(voted.contains("nobody here sees who chose what") && !voted.contains("When?") && !voted.contains(BOB), "{voted}");
    assert!(run(&mut bob, &format!("vote {cursor} none")).unwrap().contains("Nobody has voted"));
    for wrong in ["vote", "vote 1", "vote x 1", "poll-close x", "polls x"] {
        assert!(run(&mut bob, wrong).is_err(), "{wrong}");
    }
    for wrong in [format!("vote {cursor} 4"), format!("vote {cursor} 0"), format!("vote {cursor} 17")] {
        assert!(run(&mut bob, &wrong).is_err(), "{wrong}");
    }
    assert!(run(&mut alice, &format!("poll-close {cursor}")).unwrap().contains("Closed."));
    drop((alice, bob));
    running.stop();
}
