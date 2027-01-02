//! T648 end to end: places to meet, listed and booked from the command line and through the app's worker, and in a calendar file.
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
use crewcraft::meeting_commands::{run, run_file};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::venues::{Venue, VenueAnswer, VenueAsk};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t648-{}-{nonce}", std::process::id()));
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

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MORE | FEATURE_READ_STATE | FEATURE_CALLS | FEATURE_MEETINGS;

fn done(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).unwrap().unwrap()
}

fn refused(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).unwrap().unwrap_err()
}

/// The time that is `days` from now, as a person here writes it.
fn written(days: u64) -> String {
    let clock = crewcraft::local_clock::clock();
    crewcraft_desktop_ui::dated_time(Some(clock), wall_ms() + days * DAY)
}

const DAY: u64 = 24 * 60 * 60 * 1000;

#[test]
fn a_place_is_booked_from_the_command_line_and_in_the_app() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned(), CY.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    assert_eq!(done(&mut bob, &room, "meeting places"), "There are no places to meet yet.");
    assert_eq!(done(&mut alice, &room, "meeting places add North room | 8"), "1 North room, 8 seats, no meetings to come");
    done(&mut alice, &room, "meeting places add Attic");
    assert_eq!(
        done(&mut alice, &room, "meeting places change 2 South room | 1"),
        "1 North room, 8 seats, no meetings to come\n2 South room, 1 seat, no meetings to come"
    );
    assert_eq!(refused(&mut bob, &room, "meeting places add Cellar"), "Only an administrator of the server changes the places to meet.");
    assert_eq!(refused(&mut alice, &room, "meeting places add north room"), "Another place has that name.");
    for wrong in ["add", "add Cellar | many", "change Cellar", "remove 0", "sell 1"] {
        assert!(refused(&mut alice, &room, &format!("meeting places {wrong}")).starts_with("Use meeting places"), "{wrong}");
    }

    done(&mut bob, &room, &format!("meeting every week until {} {} 45 Round", &written(15)[..10], written(7)));
    done(&mut bob, &room, &format!("meeting new {} 45 Budget", written(7)));
    assert_eq!(done(&mut bob, &room, "meeting place 3.1 1"), "The meeting is in North room.");
    assert_eq!(refused(&mut bob, &room, "meeting place 1.1 1"), "That place is taken at that time.");
    assert_eq!(done(&mut bob, &room, "meeting place 1.1"), "1 North room, 8 seats: taken\n2 South room, 1 seat: free");
    assert_eq!(done(&mut bob, &room, "meeting place-following 1.1"), "1 North room, 8 seats: free for 1 of 2\n2 South room, 1 seat: free");
    assert_eq!(done(&mut bob, &room, "meeting place-following 1.1 1"), "1 of 2 meetings are in North room.");
    assert_eq!(done(&mut bob, &room, "meeting place-following 1.1 2"), "2 of 2 meetings are in South room.");
    let week = done(&mut alice, &room, "meetings 1");
    assert_eq!((week.matches("Place: North room").count(), week.matches("Place: South room").count()), (1, 1), "{week}");
    assert_eq!(done(&mut bob, &room, "meeting place 1.1 none"), "The meeting has no place.");
    assert!(refused(&mut bob, &room, "meeting place 1.1 North").starts_with("Name the place by its number"));
    assert_eq!(refused(&mut bob, &room, "meeting place 1.1 9"), "That place is not there any more.");
    let mut cy = fixture.sign_in(&running, 2);
    assert!(refused(&mut cy, &room, "meeting place 1.1 2").starts_with("You cannot book a place for this meeting: you may not change it"));

    let folder = fixture.directory.0.clone();
    run_file(&mut bob, "localhost", &format!("meeting file 3.1 1 {}", folder.display())).unwrap().unwrap();
    let text = fs::read_to_string(folder.join(crewcraft_client_core::invitation::file_name("Budget"))).unwrap();
    assert!(text.contains("LOCATION:North room (CrewCraft\\, "), "{text}");

    let (worker, events) =
        Worker::start_installed(fixture.endpoint(&running), fixture.devices[1].clone(), WorkerConfig::default(), Installed::kept_nowhere(), || {})
            .unwrap();
    assert!(worker.sign_in(fixture.credentials(&running, 1)));
    let end = Instant::now() + WAIT;
    let next = |wanted: &dyn Fn(&Event) -> bool| loop {
        let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
        if wanted(&event) {
            return event;
        }
    };
    let answer = |wanted: &dyn Fn(&VenueAsk) -> bool| {
        let Event::Venues { answer, .. } = next(&|event| matches!(event, Event::Venues { ask, .. } if wanted(ask))) else { panic!() };
        answer
    };
    next(&|event| matches!(event, Event::VenuesOffered(true)));
    assert!(worker.send(Command::ListMeetings { weeks: 1 }));
    let Ok(VenueAnswer::All { venues, may_change: false }) = answer(&|ask| *ask == VenueAsk::List) else { panic!("the places") };
    let venue = |id, name: &str, seats| Venue { id, name: name.into(), seats, booked: 1 };
    assert_eq!(venues, [venue(1, "North room", 8), venue(2, "South room", 1)]);
    assert_eq!(answer(&|ask| matches!(ask, VenueAsk::Between { .. })), Ok(VenueAnswer::Booked(vec![(3, 1)])));
    let book = |venue| VenueAsk::Book { venue: Some(venue), meetings: vec![1] };
    assert!(worker.send(Command::Venues { ask: book(1) }));
    assert_eq!(answer(&|ask| *ask == book(1)), Err("That place is taken at that time.".into()));
    assert!(worker.send(Command::Venues { ask: book(2) }));
    assert_eq!(answer(&|ask| *ask == book(2)), Ok(VenueAnswer::Booked(vec![(1, 2)])));
    let meeting = bob.meeting_list(wall_ms() + 6 * DAY, wall_ms() + 8 * DAY).unwrap().meetings.into_iter().find(|one| one.id == 1).unwrap();
    let to = folder.join("app.ics");
    assert!(worker.send(Command::SeriesFile { meeting, place: "Plans".into(), to: Some(to.clone()) }));
    next(&|event| matches!(event, Event::MeetingFile { path } if *path == to));
    let text = fs::read_to_string(&to).unwrap();
    assert_eq!(text.matches("LOCATION:South room (CrewCraft\\, Plans)").count(), 2, "{text}");
    drop((worker, alice, bob, cy));
    running.stop();
}

#[test]
fn a_server_without_them_says_so() {
    let (fixture, running) = Fixture::new(OFFERED & !FEATURE_MORE);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[]).unwrap();
    for command in ["meeting places", "meeting place 1.1 none"] {
        assert_eq!(refused(&mut alice, &room, command), "This server has no places to meet.");
    }
    drop(alice);
    running.stop();
}
