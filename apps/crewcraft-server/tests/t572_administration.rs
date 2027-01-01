//! T572: an administrator looks after the people of the server, from the command line and through the app's worker; nobody else
//! can, nobody with a role of their own is touched, and the audit log says who did what.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::people_commands::run;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::administration::{AdminAct, Standing};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_enroll::{EnrollmentCode, InvitationLink};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_MORE};
use crewcraft_server::administration::{Administered as Done, Asking, administer};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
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
const EVE: &str = "eve@example.org";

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
        let path = std::env::temp_dir().join(format!("crewcraft-t572-{}-{nonce}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "people test".into() },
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

/// Three enrolled people: Alice, an administrator, Bob, a moderator, and Cy.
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
        assert_eq!(state.accounts.set_moderator(BOB, true), Ok(true));
        let running = start(state, wall_ms().saturating_add(STEP_MS), features, vec![[29; 20]]);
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

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_MORE;

/// What the audit log has, and whose name is on it.
fn audited(fixture: &Fixture) -> Vec<(String, String)> {
    let entries = crewcraft_server::audit_file::read(&fixture.directory.0.join("server")).unwrap();
    entries.into_iter().filter(|entry| entry.actor == ALICE).map(|entry| (entry.actor, entry.action)).collect()
}

#[test]
fn an_administrator_looks_after_people_from_the_command_line() {
    let (fixture, running) = Fixture::new(OFFERED);
    let endpoint = fixture.endpoint(&running);
    let (mut alice, mut cy) = (fixture.sign_in(&running, 0), fixture.sign_in(&running, 2));
    let say = |session: &mut SignedInSession, command: &str| run(session, &endpoint, command).unwrap();
    let mut done = |command: &str| say(&mut alice, command);

    let all = format!("{ALICE}: 1 device, administrator\n{BOB}: 1 device, moderator\n{CY}: 1 device\n{DEE}: has not joined yet");
    assert_eq!(done("server-people"), Ok(all));
    assert_eq!(done("server-people CY@"), Ok(format!("{CY}: 1 device")));
    assert_eq!(done("server-people zed"), Ok("Nobody.".into()));

    // Somebody new is added, and let in with the link.
    assert!(done("server-person add Eve@Example.org").unwrap().starts_with("Added."));
    assert_eq!(done("server-person add eve@example.org"), Ok("They were added already.".into()));
    assert_eq!(done(&format!("server-person add {CY}")), Err("They have an account already.".into()));
    assert_eq!(done("server-person add nobody"), Err("That is not an address people can have.".into()));
    let said = done(&format!("server-person invite {EVE}")).unwrap();
    let link = InvitationLink::parse(said.lines().next().unwrap()).unwrap();
    assert_eq!((link.server(), link.signin()), (format!("localhost:{}", running.address.port()), None));
    assert_eq!(link.root_sha256(), RootFingerprint::from_der(&fixture.root_der));
    let eve = Person { email: EVE, secret: [29; 20], invitation: EnrollmentCode::from_bytes(*link.code().as_bytes()) };
    eve.enroll(&endpoint, &running.clock);
    assert_eq!(done("server-people eve"), Ok(format!("{EVE}: 1 device")));

    // Cy's device is lost: it is out at once.
    let device = done(&format!("server-person {CY}")).unwrap();
    assert!(device.contains(" Device: signed in, last known use "), "{device}");
    let number = device.split(' ').next().unwrap();
    assert!(cy.list_devices().is_ok());
    let remove = format!("server-person remove-device {CY} {number}");
    assert_eq!(done(&format!("server-person remove-device {EVE} {number}")), Err("That device is not there any more.".into()), "it is Cy's");
    assert_eq!(done(&remove), Ok("Removed. It is never let in again.".into()));
    assert!(cy.list_devices().is_err());
    assert_eq!(done(&remove), Err("That device is not there any more.".into()));
    assert_eq!(done("server-people cy"), Ok(format!("{CY}: no device")));

    assert!(done(&format!("server-person start-over {EVE}")).unwrap().starts_with("They start over: 1 of their devices"));
    assert_eq!(done(&format!("server-person start-over {EVE}")), Err("There is nobody with this address.".into()));

    // Nobody with a role, and not oneself.
    for who in [ALICE, BOB] {
        for command in [format!("invite {who}"), format!("start-over {who}"), format!("remove-device {who} 1")] {
            assert!(done(&format!("server-person {command}")).unwrap_err().starts_with("That is not allowed."), "{command}");
        }
    }
    for wrong in ["server-person", "server-person cy", "server-people a b", "server-person remove-device a@example.org x"] {
        assert!(done(wrong).unwrap_err().starts_with("Use server-people"), "{wrong}");
    }
    let did = [format!("person.add {EVE}"), format!("person.invite {EVE}"), format!("device.revoke {CY} {number}"), format!("person.reset {EVE}")];
    assert_eq!(audited(&fixture), did.map(|action| (ALICE.to_owned(), action)));

    let mut bob = fixture.sign_in(&running, 1);
    assert_eq!(say(&mut bob, "server-people"), Err("You are no administrator of this server.".into()));
    drop((alice, bob, cy));
    running.stop();
}

#[test]
fn the_app_is_told_and_the_role_is_looked_up_each_time() {
    let (fixture, running) = Fixture::new(OFFERED);
    let start = |person: usize| {
        let installed = Installed::kept_nowhere();
        let started = Worker::start_installed(fixture.endpoint(&running), fixture.devices[person].clone(), WorkerConfig::default(), installed, || {});
        let (worker, events) = started.unwrap();
        assert!(worker.sign_in(fixture.credentials(&running, person)));
        (worker, events)
    };
    let next = |events: &std::sync::mpsc::Receiver<Event>, wanted: &dyn Fn(&Event) -> bool| {
        let end = Instant::now() + WAIT;
        loop {
            let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
            if wanted(&event) {
                return event;
            }
        }
    };
    let offered = |event: &Event| matches!(event, Event::AdministrationOffered(_));
    let (_bob, bobs) = start(1);
    assert!(matches!(next(&bobs, &offered), Event::AdministrationOffered(false)));
    let (worker, events) = start(0);
    assert!(matches!(next(&events, &offered), Event::AdministrationOffered(true)));
    let told = |act: AdminAct| {
        assert!(worker.send(Command::Administer(act.clone())));
        match next(&events, &|event| matches!(event, Event::Administered { .. })) {
            Event::Administered { act: asked, answer } if asked == act => answer,
            other => panic!("{other:?}"),
        }
    };
    let Ok(Administered::People { people, more: false }) = told(AdminAct::People { contains: "dee".into(), after: String::new() }) else { panic!() };
    assert_eq!(people.iter().map(|one| (one.address.as_str(), one.standing)).collect::<Vec<_>>(), [(DEE, Standing::ToCome)]);
    let Ok(Administered::Invited(invited)) = told(AdminAct::Invite { person: DEE.into() }) else { panic!() };
    assert!(InvitationLink::parse(&invited.link).is_ok() && invited.expires_ms > clock_now(&running.clock));
    assert!(!format!("{invited:?}").contains("CC1"));
    assert!(told(AdminAct::StartOver { person: BOB.into() }).unwrap_err().starts_with("That is not allowed."));
    assert_eq!(told(AdminAct::Add { person: "x".repeat(400) }).unwrap_err(), "That is not an address people can have.");
    assert!(matches!(told(AdminAct::Devices { person: CY.into() }), Ok(Administered::Devices(devices)) if devices.len() == 1));
    drop(worker);
    running.stop();

    // What the server does for each request, whatever the app was told when it signed in.
    let mut state = fixture.reopen();
    let rooms = Mutex::new(state.rooms);
    let audit = crewcraft_server::audit_file::Audit::open(&fixture.directory.0.join("server"));
    let asking = Asking { user: ALICE, authorizer: false, organization: true, audit: Some(&audit), rooms: &rooms, look: None, now_ms: wall_ms() };
    let invite = AdminAct::Invite { person: CY.into() };
    let unrecorded = Asking { audit: None, ..asking };
    for act in [AdminAct::StartOver { person: CY.into() }, AdminAct::Add { person: EVE.into() }, invite.clone()] {
        assert_eq!(administer(&mut state.accounts, &unrecorded, &act), Done::Refused(99), "nothing is done that cannot be recorded");
    }
    assert!(state.accounts.knows(CY) && !state.accounts.knows(EVE) && !state.accounts.invited(CY));
    let asking = Asking { audit: Some(&audit), ..unrecorded };
    let answer = administer(&mut state.accounts, &asking, &invite);
    let Done::Answer(crewcraft_client_core::administration::AdminAnswer::Invitation(invitation)) = answer else { panic!("{answer:?}") };
    assert!(invitation.organization);
    state.accounts.set_administrator(ALICE, false).unwrap();
    let list = AdminAct::People { contains: String::new(), after: String::new() };
    assert_eq!(administer(&mut state.accounts, &asking, &list), Done::Refused(3));
}

#[test]
fn many_people_come_in_pages() {
    let (fixture, running) = Fixture::new(OFFERED);
    running.stop();
    let mut state = fixture.reopen();
    for n in 0..60 {
        state.accounts.expect_person(&format!("p{n:02}@example.org")).unwrap();
    }
    // Added and invited, and still one person.
    let twice = Invite { email: "p07@example.org".into(), bootstrap_pub: [9; 32], expires_ms: wall_ms() + 600_000 };
    state.accounts.issue_invite(twice, wall_ms()).unwrap();
    let running = start(state, wall_ms().saturating_add(2 * STEP_MS), OFFERED, Vec::new());
    let mut alice = fixture.sign_in(&running, 0);
    let all = run(&mut alice, &fixture.endpoint(&running), "server-people").unwrap().unwrap();
    let all: Vec<&str> = all.lines().collect();
    assert_eq!(all.len(), 64);
    assert!(all.is_sorted(), "each once, by address: {all:?}");
    drop(alice);
    running.stop();
}
