//! T646 end to end: a series goes on differently from one of its meetings on, from the command line, and those to come are one
//! calendar file, from there and through the app's worker.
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
        let path = std::env::temp_dir().join(format!("crewcraft-t646-{}-{nonce}", std::process::id()));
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

/// The time that is `days` from now, as a person here writes it.
fn written(days: u64) -> String {
    let clock = crewcraft::local_clock::clock();
    crewcraft_desktop_ui::dated_time(Some(clock), wall_ms() + days * DAY)
}

fn day(days: u64) -> String {
    written(days).split(' ').next().unwrap().to_owned()
}

const DAY: u64 = 24 * 60 * 60 * 1000;

/// The ids, starts and titles in a calendar file.
fn entries(text: &str) -> Vec<(String, String, String)> {
    let all = text.split("BEGIN:VEVENT").skip(1);
    let value = |one: &str, name: &str| one.lines().find_map(|line| line.strip_prefix(name)).unwrap().to_owned();
    all.map(|one| (value(one, "UID:"), value(one, "DTSTART:"), value(one, "SUMMARY:"))).collect()
}

#[test]
fn a_series_goes_on_differently_from_one_of_its_meetings_on() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    done(&mut alice, &room, &format!("meeting every week until {} {} 45 Round", day(36), written(7)));
    let again = |name: &str, how: &str| format!("meeting repeat-following {name} {how} {} 30 Late round | News", written(14));
    assert_eq!(done(&mut alice, &room, &again("2.1", &format!("2weeks until {}", day(44)))), "2 stay, 2 cancelled, 1 new.");
    assert!(done(&mut bob, &room, "meetings 1").contains(&format!("1.1 {}, 45 min, every week, ", written(7))));
    let week = done(&mut bob, &room, "meetings 6");
    assert!(week.contains(&format!("6.1 {}, 30 min, every 2 weeks, ", written(42))) && week.contains("News"), "{week}");
    for (command, why) in [
        (again("2.1", "day"), "Someone changed this meeting"),
        (again("2.2", &format!("day until {}", day(10))), "The last day is before this meeting."),
        (again("2.2", "sometimes"), "After the meeting say how often"),
        (again("9.1", "day"), "That meeting was not found."),
    ] {
        let said = refused(&mut alice, &room, &command);
        assert!(said.starts_with(why), "{command}: {said}");
    }
    assert!(refused(&mut bob, &room, &again("2.2", "week")).starts_with("This meeting can no longer be changed, or you may not"));
    drop((alice, bob));
    running.stop();
}

#[test]
fn those_to_come_are_one_calendar_file() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    // Two weeks are more than the server tells at once.
    done(&mut alice, &room, &format!("meeting every 2weeks until {} {} 45 Round", day(50), written(7)));
    done(&mut alice, &room, &format!("meeting new {} 45 Budget", written(21)));
    done(&mut alice, &room, &format!("meeting change 3.1 {} 45 Long round", written(36)));
    done(&mut alice, &room, "meeting cancel 4.1");
    let folder = fixture.directory.0.join("files");
    fs::create_dir(&folder).unwrap();
    let mut file = |command: &str| run_file(&mut alice, "chat.example.org", &format!("{command} {}", folder.display())).unwrap();
    let said = file("meeting file-following 1.1 1").unwrap();
    assert!(said.contains("Meeting Round.ics"), "{said}");
    let first = entries(&fs::read_to_string(folder.join("Meeting Round.ics")).unwrap());
    let named: Vec<_> = first.iter().map(|(id, _, title)| (id.as_str(), title.as_str())).collect();
    let id = |meeting: u64| format!("meeting-{meeting}@chat.example.org");
    assert_eq!(named, [(id(1).as_str(), "Round"), (id(2).as_str(), "Round"), (id(3).as_str(), "Long round")]);
    assert!(first[0].1 < first[1].1 && first[1].1 < first[2].1, "{first:?}");
    let week = |days: u64| {
        let clock = crewcraft::local_clock::clock();
        (-1..9).find(|weeks| {
            let (from_ms, to_ms) = crewcraft_client_core::calendar::week_here(wall_ms(), clock.offset_seconds, *weeks).unwrap();
            (from_ms..to_ms).contains(&(wall_ms() + days * DAY))
        })
    };
    assert_eq!(
        file(&format!("meeting file-following 5.1 {}", week(21).unwrap())),
        Err("That meeting was not found.".to_owned()),
        "it does not repeat"
    );

    // The same in the app, from the second on.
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
    next(&|event| matches!(event, Event::SeriesPlansOffered(true)));
    next(&|event| matches!(event, Event::SignedIn { .. }));
    let page = alice.meeting_list(wall_ms() + 20 * DAY, wall_ms() + 22 * DAY).unwrap();
    let meeting = page.meetings.into_iter().find(|one| one.title == "Round").unwrap();
    let to = folder.join("app.ics");
    assert!(worker.send(Command::SeriesFile { meeting, place: "Plans".into(), to: Some(to.clone()) }));
    next(&|event| matches!(event, Event::MeetingFile { path } if *path == to));
    let text = fs::read_to_string(&to).unwrap();
    assert_eq!(entries(&text).into_iter().map(|one| one.0).collect::<Vec<_>>(), ["meeting-2@localhost", "meeting-3@localhost"]);
    assert_eq!(text.matches("LOCATION:CrewCraft\\, Plans").count(), 2, "{text}");
    drop((worker, alice));
    running.stop();
}
