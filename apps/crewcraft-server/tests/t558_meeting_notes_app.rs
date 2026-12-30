//! T558 end to end: the notes of a meeting from the command line and through the app's worker, which tells the window when
//! somebody else changed them, and when somebody else was faster.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::meeting_commands::run;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_MEETINGS, FEATURE_MORE, FEATURE_READ_STATE};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t558-{}-{nonce}", std::process::id()));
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

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MORE | FEATURE_READ_STATE | FEATURE_CALLS | FEATURE_MEETINGS;

fn done(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).unwrap().unwrap()
}

fn refused(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).unwrap().unwrap_err()
}

#[test]
fn notes_are_written_by_two_people_from_the_app_and_the_command_line() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    done(&mut alice, &room, "meeting new 2999-01-02 14:00 45 Budget");
    assert_eq!(done(&mut bob, &room, "meeting notes 1.1"), "This meeting has no notes.");
    done(&mut bob, &room, "meeting notes 1.1 add Paint: Ann");
    done(&mut alice, &room, "meeting notes 1.1 add Doors: Bo");
    let told = done(&mut alice, &room, "meeting notes 1.1");
    assert!(told.starts_with(&format!("Saved by {ALICE}, ")) && told.ends_with(":\nPaint: Ann\nDoors: Bo"), "{told}");

    // The window's way.
    let (worker, events) =
        Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), Installed::kept_nowhere(), || {})
            .unwrap();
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
    let read = || match next(&|event| matches!(event, Event::Notes { .. })) {
        Event::Notes { meeting: 1, answer: Ok(notes) } => notes,
        other => panic!("{other:?}"),
    };
    let saved = || match next(&|event| matches!(event, Event::NotesSaved { .. })) {
        Event::NotesSaved { meeting: 1, answer } => answer,
        other => panic!("{other:?}"),
    };
    assert!(matches!(next(&|event| matches!(event, Event::NotesOffered(_))), Event::NotesOffered(true)));
    assert!(worker.send(Command::Notes { meeting: 1 }));
    let notes = read();
    assert_eq!((notes.version, notes.text.as_str()), (2, "Paint: Ann\nDoors: Bo"));
    // Bob changes them while they are on the screen, and the worker says so by itself.
    done(&mut bob, &room, "meeting notes 1.1 add Roof: Cy");
    let notes = read();
    assert_eq!((notes.version, notes.by.as_str()), (3, BOB));
    assert!(notes.text.ends_with("\nRoof: Cy"));
    assert!(worker.send(Command::SaveNotes { meeting: 1, version: 3, text: "All done".into() }));
    let mine = saved().unwrap();
    assert_eq!((mine.version, mine.by.as_str(), mine.text.as_str()), (4, ALICE, "All done"));
    // A save in the place of what is no longer there: nothing is changed, and what is there follows, also when nothing reads
    // the notes at that moment.
    assert!(worker.send(Command::CloseNotes));
    done(&mut bob, &room, "meeting notes 1.1 add Not quite");
    assert!(worker.send(Command::SaveNotes { meeting: 1, version: 4, text: "x".into() }));
    let mut answer = None;
    let mut newer = None;
    while answer.is_none() || newer.is_none() {
        match next(&|event| matches!(event, Event::NotesSaved { .. } | Event::Notes { .. })) {
            Event::NotesSaved { answer: Err(why), .. } => answer = Some(why),
            Event::Notes { answer: Ok(notes), .. } => newer = Some(notes),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((answer, newer.map(|notes| notes.text)), (Some(None), Some("All done\nNot quite".to_owned())));
    assert!(worker.send(Command::Notes { meeting: 9 }));
    let Event::Notes { meeting: 9, answer: Err(why) } = next(&|event| matches!(event, Event::Notes { .. })) else { panic!() };
    assert_eq!(why, "That meeting was not found.");

    // A file in the place of the notes, and what cannot be done.
    let file = fixture.directory.0.join("notes.txt");
    fs::write(&file, "One\r\nTwo").unwrap();
    done(&mut bob, &room, &format!("meeting notes 1.1 from {}", file.display()));
    assert!(done(&mut bob, &room, "meeting notes 1.1").ends_with(":\nOne\nTwo"));
    fs::write(&file, "x".repeat(20_000)).unwrap();
    let mut cy = fixture.sign_in(&running, 2);
    for (is_cy, command, why) in [
        (false, format!("meeting notes 1.1 from {}", file.display()), "Notes can be up to"),
        (false, "meeting notes 1.1 from /nowhere/at/all".to_owned(), "The file could not be read"),
        (false, "meeting notes 1.1 add".to_owned(), "Say what to add"),
        (false, "meeting notes 1.1 wipe".to_owned(), "After the meeting's number comes"),
        (false, "meeting notes 1.1 add bell\u{7}".to_owned(), "The notes are too long, or they have a character"),
        (true, "meeting notes 1.1".to_owned(), "That meeting was not found."),
    ] {
        let said = refused(if is_cy { &mut cy } else { &mut bob }, &room, &command);
        assert!(said.starts_with(why), "{command}: {said}");
    }
    done(&mut alice, &room, "meeting cancel 1.1");
    assert!(refused(&mut alice, &room, "meeting notes 1.1 add x").starts_with("You cannot change these notes"));
    drop((worker, alice, bob, cy));
    running.stop();
}

#[test]
fn a_server_without_them_says_so() {
    let (fixture, running) = Fixture::new(OFFERED & !FEATURE_MORE);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[]).unwrap();
    done(&mut alice, &room, "meeting new 2999-01-02 14:00 45 Budget");
    assert_eq!(refused(&mut alice, &room, "meeting notes 1.1"), "This server does not keep notes for meetings.");
    drop(alice);
    running.stop();
}
