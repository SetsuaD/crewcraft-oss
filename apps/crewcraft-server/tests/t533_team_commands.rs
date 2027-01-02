//! T533 end to end: teams from the command line, against a server with its journal: make a team and a channel, name them,
//! list them, and what is refused. And what the app says when a channel cannot have a name. The fixture is T521's own.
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

use crewcraft::chat_session::ChatError;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::lab_client::LabError;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::team_commands::run;
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_ROOM_DETAILS};
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::teams::TeamAsk;
use crewcraft_server::audit_file::Audit;
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::room_admin;
use crewcraft_server::service_admin::Record;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::new_room::Accounts;
use crewcraft_server_core::teams::Done;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t533-{}-{nonce}", std::process::id()));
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

const WITHOUT: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS | FEATURE_ROOM_DETAILS;
const OFFERED: u32 = WITHOUT | FEATURE_MORE;

#[track_caller]
fn done(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).expect(command).unwrap()
}

#[track_caller]
fn refused(session: &mut SignedInSession, room: &str, command: &str) -> String {
    run(session, room, command).expect(command).unwrap_err()
}

#[test]
fn a_team_and_its_channels_are_made_named_and_listed_from_the_command_line() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    assert_eq!(done(&mut alice, "", "teams"), "You are in no team.");
    assert_eq!(done(&mut alice, "", "team new Field crew"), "The team is made. Its room is field-crew-general.");
    let general = "field-crew-general";
    assert_eq!(done(&mut alice, general, "channel new Site visits"), "The channel is made. Its room is field-crew-site-visits.");
    alice.change_member(general, BOB, MemberChange::Add, MemberRole::Member).unwrap();
    // Bob reads and writes in the channel at once, and cannot change the team.
    let mut bob = fixture.sign_in(&running, 1);
    bob.post("field-crew-site-visits", "on my way").unwrap();
    assert_eq!(refused(&mut bob, general, "channel new Mine"), "Only the team's owners and admins can do that.");
    assert_eq!(refused(&mut alice, general, "channel new SITE visits"), "The team has a channel with that name.");
    assert_eq!(done(&mut alice, "field-crew-site-visits", "team rename Outdoor crew"), "Done.");
    let listed = "Outdoor crew (member)\n  field-crew-general  General\n  field-crew-site-visits  Site visits";
    assert_eq!(done(&mut bob, "", "teams"), listed);
    // A private channel is listed for the people in it (task T536).
    assert_eq!(done(&mut alice, general, "channel private Pay"), "The private channel is made. Its room is field-crew-pay.");
    assert!(done(&mut alice, "", "teams").contains("\n  field-crew-pay  Pay (private)\n"));
    assert_eq!(done(&mut bob, "", "teams"), listed);
    // The whole team is archived and restored from any of its channels (task T538).
    let site = "field-crew-site-visits";
    assert_eq!(refused(&mut bob, site, "team archive"), "Only the team's owners and admins can do that.");
    assert!(done(&mut alice, site, "team archive").contains("nobody can write"));
    assert!(bob.post(site, "still here").is_err());
    assert!(done(&mut bob, "", "teams").ends_with("General (archived)\n  field-crew-site-visits  Site visits (archived)"));
    assert_eq!(refused(&mut alice, general, "channel new More"), "The team is archived. Restore it first.");
    assert_eq!(done(&mut alice, site, "team restore"), "The team is restored.");
    bob.post(site, "back at work").unwrap();
    let plans = alice.create_room("Plans", &[]).unwrap();
    assert_eq!(refused(&mut alice, &plans, "channel new More"), "This room is in no team.");
    assert!(run(&mut alice, general, "team").unwrap().is_err() && run(&mut alice, general, "post hello").is_none());
    drop((alice, bob));
    running.stop();
}

#[test]
fn the_app_says_why_a_channel_was_not_renamed() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut session = fixture.sign_in(&running, 0);
    let made = |session: &mut SignedInSession, ask: &TeamAsk| session.team(ask).unwrap().unwrap();
    let general = made(&mut session, &TeamAsk::Create { name: "Crew".into(), people: vec![BOB.into(), CY.into()] });
    let site = made(&mut session, &TeamAsk::AddChannel { team: "crew".into(), name: "Site".into(), private: false });
    drop(session);
    let (alice, sees) = fixture.app(&running, 0, Duration::from_millis(50));
    let names = next(&sees, "names", |event| if let Event::RoomDetails { details, .. } = event { Some(details) } else { None });
    assert_eq!((names[&general].0.as_str(), names[&site].0.as_str()), ("General", "Site"));
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    let change = |room: &str, what: Detail, text: &str| {
        assert!(alice.send(Command::DescribeRoom { room: room.to_owned(), what, text: text.to_owned() }));
        next(&sees, "refusal", |event| if let Event::RoomNotDescribed { reason, .. } = event { Some(reason) } else { None })
    };
    assert_eq!(change(&site, Detail::Name, "general"), "Another channel of this team has that name. The channel was not renamed.");
    assert!(alice.send(Command::DescribeRoom { room: general.clone(), what: Detail::Archived, text: "yes".into() }));
    // The window learns of every channel before it is told that the team is archived.
    let away = next(&sees, "archived rooms", |event| match event {
        Event::ArchivedRooms { rooms, .. } if !rooms.is_empty() => Some(rooms),
        Event::RoomDescribed { .. } => Some(Default::default()),
        _ => None,
    });
    assert_eq!(away, [general.clone(), site.clone()].into());
    let with_team = "This channel is archived with its team. It is restored with the team, in the General channel.";
    assert_eq!(change(&site, Detail::Archived, ""), with_team);
    assert!(alice.send(Command::DescribeRoom { room: general.clone(), what: Detail::Archived, text: String::new() }));
    next(&sees, "restored rooms", |event| matches!(event, Event::ArchivedRooms { rooms, .. } if rooms.is_empty()).then_some(()));
    drop(alice);
    running.stop();

    // The operator is told where a channel's people are changed.
    let mut state = fixture.reopen();
    let audit = Audit::open(&fixture.directory.0.join("server"));
    let record = || Record { audit: &audit, now_ms: wall_ms() };
    let added = room_admin::add(&mut state.rooms, record(), &site, ALICE, DEE).unwrap_err();
    let removed = room_admin::remove(&state.accounts, &mut state.rooms, record(), &site, ALICE, CY).unwrap_err();
    assert!([added, removed].iter().all(|why| why.contains(&general)), "the room to use is named");
    let ask = TeamAsk::AddChannel { team: "crew".into(), name: "Pay".into(), private: true };
    let Ok(Done::Made(pay)) = state.rooms.team(ALICE, &ask, &Accounts { store: &state.accounts, authorizer: false }, wall_ms()) else {
        panic!("a private channel")
    };
    room_admin::add(&mut state.rooms, record(), &pay, ALICE, CY).unwrap();
    assert!(room_admin::remove(&state.accounts, &mut state.rooms, record(), &pay, ALICE, CY).unwrap());
    let outside = room_admin::add(&mut state.rooms, record(), &pay, ALICE, DEE).unwrap_err();
    assert!(outside.contains(&general), "where to add them first: {outside}");
}

#[test]
fn a_server_without_teams_is_not_asked() {
    let (fixture, running) = Fixture::new(WITHOUT);
    let mut session = fixture.sign_in(&running, 0);
    assert_eq!(refused(&mut session, "", "team new Crew"), "This server has no teams.");
    let ask = TeamAsk::Create { name: "Crew".into(), people: Vec::new() };
    assert!(matches!(session.team(&ask), Err(LabError::Chat(ChatError::Unsupported))));
    drop(session);
    running.stop();
}
