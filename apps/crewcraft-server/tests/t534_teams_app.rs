//! T534 end to end: the app's connection makes a team and a channel, tells the window of both before it opens them, names
//! the team, and says why something was not made. The fixture is T533's own.
#![allow(clippy::unwrap_used, clippy::expect_used)]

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
use crewcraft::signed_in::Credentials;
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_ROOM_DETAILS};
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::teams::{ChannelKind, Team};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t534-{}-{nonce}", std::process::id()));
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

/// The answer to what was asked: the room that was made, or why none was, with the teams the window was told of until then.
#[track_caller]
fn answered(events: &Receiver<Event>, teams: &mut Vec<Team>) -> Result<String, String> {
    loop {
        let event = next(events, "answer", |event| {
            matches!(event, Event::Teams { .. } | Event::RoomMade { .. } | Event::RoomNotMade { .. }).then_some(event)
        });
        match event {
            Event::Teams { teams: now, .. } => *teams = now,
            Event::RoomMade { room } => return Ok(room),
            Event::RoomNotMade { reason } => return Err(reason),
            _ => {}
        }
    }
}

fn channels(teams: &[Team]) -> Vec<(&str, Vec<&str>)> {
    teams.iter().map(|team| (team.name.as_str(), team.channels.iter().map(|(room, _)| room.as_str()).collect())).collect()
}

#[test]
fn a_team_and_a_channel_are_made_and_the_team_is_named_from_the_window() {
    let (fixture, running) = Fixture::new(OFFERED);
    let (alice, sees) = fixture.app(&running, 0, Duration::from_millis(50));
    let mut teams = next(&sees, "teams", |event| if let Event::Teams { offered: true, teams } = event { Some(teams) } else { None });
    assert!(teams.is_empty());
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(alice.send(Command::CreateTeam { name: "Crew".into(), people: vec![BOB.into()] }));
    let general = answered(&sees, &mut teams).unwrap();
    // The window knows the team before it opens its room.
    assert_eq!(channels(&teams), [("Crew", vec![general.as_str()])]);
    let team = teams[0].team.clone();
    let add = |team: &str, name: &str| assert!(alice.send(Command::AddChannel { team: team.to_owned(), name: name.to_owned(), private: false }));
    add(&team, "Site");
    let site = answered(&sees, &mut teams).unwrap();
    assert_eq!(channels(&teams), [("Crew", vec![general.as_str(), site.as_str()])]);
    add(&team, "SITE");
    assert_eq!(answered(&sees, &mut teams).unwrap_err(), "This team has a channel with that name. No channel was made.");
    add("elsewhere", "Site");
    assert_eq!(answered(&sees, &mut teams).unwrap_err(), "You are no longer in this team.");
    add(&team, "\u{200b}");
    let bad = "A channel name is 1 to 64 characters on one line, none of them invisible. No channel was made.";
    assert_eq!(answered(&sees, &mut teams).unwrap_err(), bad);
    assert!(alice.send(Command::CreateTeam { name: "Other".into(), people: vec![DEE.into()] }));
    let gone = format!("{DEE} cannot be put in a team any more, so no team was made. Take them out and try again.");
    assert_eq!(answered(&sees, &mut teams).unwrap_err(), gone);

    // Bob has both, and cannot add to them.
    let (bob, bob_sees) = fixture.app(&running, 1, Duration::from_millis(50));
    let his = next(&bob_sees, "teams", |event| if let Event::Teams { teams, .. } = event { Some(teams) } else { None });
    assert_eq!(channels(&his), channels(&teams));
    next(&bob_sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(bob.send(Command::AddChannel { team: team.clone(), name: "Mine".into(), private: false }));
    assert_eq!(answered(&bob_sees, &mut Vec::new()).unwrap_err(), "Only an admin or an owner of the team can add a channel.");

    // A private channel is Alice's alone until she adds somebody, who has to be in the team (task T536).
    assert!(alice.send(Command::AddChannel { team: team.clone(), name: "Pay".into(), private: true }));
    let pay = answered(&sees, &mut teams).unwrap();
    assert!(teams[0].channels.contains(&(pay.clone(), ChannelKind::Private)));
    let put = |person: &str| {
        let (room, person) = (pay.clone(), person.to_owned());
        assert!(alice.send(Command::ChangeMember { room, person, change: MemberChange::Add, seen: MemberRole::Member }));
    };
    put(CY);
    let why = next(&sees, "refusal", |event| if let Event::MemberNotChanged { reason, .. } = event { Some(reason) } else { None });
    assert_eq!(why, format!("{CY} cannot be added: only people in Crew can be in this channel. Add them to Crew first."));
    put(BOB);
    let told =
        |event| if let Event::Teams { teams, .. } = event { teams[0].channels.iter().any(|(room, _)| *room == pay).then_some(()) } else { None };
    next(&bob_sees, "the private channel", told);

    // The name of General is the team's, and Bob's window hears of it.
    let name = |name: &str| assert!(alice.send(Command::DescribeRoom { room: general.clone(), what: Detail::Name, text: name.to_owned() }));
    name("Field crew");
    next(&sees, "the change", |event| matches!(event, Event::RoomDescribed { what: Detail::Name, .. }).then_some(()));
    let renamed = |event| if let Event::Teams { teams, .. } = event { Some(teams[0].name.clone()) } else { None };
    assert_eq!(next(&bob_sees, "the new name", renamed), "Field crew");
    name("\u{200b}");
    let why = next(&sees, "refusal", |event| if let Event::RoomNotDescribed { reason, .. } = event { Some(reason) } else { None });
    assert_eq!(why, "A team name is 1 to 64 characters on one line, none of them invisible. The team was not renamed.");
    drop((alice, bob));
    running.stop();
}

#[test]
fn a_server_without_teams_makes_none() {
    let (fixture, running) = Fixture::new(WITHOUT);
    let (alice, sees) = fixture.app(&running, 0, Duration::from_millis(50));
    assert!(next(&sees, "teams", |event| if let Event::Teams { offered, .. } = event { Some(!offered) } else { None }));
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(alice.send(Command::CreateTeam { name: "Crew".into(), people: Vec::new() }));
    assert_eq!(answered(&sees, &mut Vec::new()).unwrap_err(), "This server has no teams.");
    drop(alice);
    running.stop();
}
