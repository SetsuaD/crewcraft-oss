//! T539: a channel shared by two teams, from the app's worker and the command line to a real server over TLS and back: the
//! other team has it at once, whoever may not is told why, and a server without it is not asked.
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
use crewcraft_proto::teams::{SharedChannel, TeamAsk};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t540-{}-{nonce}", std::process::id()));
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
const WITHOUT: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS | FEATURE_ROOM_DETAILS;
const OFFERED: u32 = WITHOUT | FEATURE_MORE;

/// Alice's team Crew with Bob and its channel Site, and her team Office with Cy.
fn two(session: &mut SignedInSession) -> String {
    let made = |session: &mut SignedInSession, ask: &TeamAsk| session.team(ask).unwrap().unwrap();
    made(session, &TeamAsk::Create { name: "Crew".into(), people: vec![BOB.into()] });
    made(session, &TeamAsk::Create { name: "Office".into(), people: vec![CY.into()] });
    made(session, &TeamAsk::AddChannel { team: "crew".into(), name: "Site".into(), private: false })
}

fn shared(events: &Receiver<Event>) -> (bool, Vec<SharedChannel>) {
    next(events, "shared channels", |event| if let Event::SharedChannels { offered, channels } = event { Some((offered, channels)) } else { None })
}

/// Ask for it, and wait for the one answer: why not, if it was not done.
fn share(app: &Worker, events: &Receiver<Event>, room: &str, on: bool) -> Option<String> {
    assert!(app.send(Command::ShareChannel { room: room.to_owned(), team: "office".into(), on }));
    next(events, "the answer", |event| match event {
        Event::ChannelShared { room: of, team, on: is } => Some((of == room && team == "office" && is == on).then_some(None).unwrap()),
        Event::ChannelNotShared { reason, .. } => Some(Some(reason)),
        _ => None,
    })
}

#[test]
fn a_channel_is_shared_from_the_window_and_the_other_team_has_it_at_once() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut session = fixture.sign_in(&running, 0);
    let site = two(&mut session);
    let (alice, sees) = fixture.app(&running, 0, POLL);
    assert_eq!(shared(&sees), (true, Vec::new()));
    let (cy, cy_sees) = fixture.app(&running, 2, POLL);
    next(&cy_sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(alice.send(Command::ShareChannel { room: site.clone(), team: "office".into(), on: true }));
    // The window knows which teams share it before it is told that it is done.
    let teams = [("crew", "Crew"), ("office", "Office")].map(|(team, name)| (team.to_owned(), name.to_owned())).to_vec();
    let now = SharedChannel { room: site.clone(), teams };
    assert_eq!(shared(&sees), (true, vec![now.clone()]));
    next(&sees, "the answer", |event| matches!(event, Event::ChannelShared { on: true, .. }).then_some(()));
    let added = |event| if let Event::RoomsAdded { rooms } = event { Some(rooms) } else { None };
    assert_eq!(next(&cy_sees, "the channel", added), [site.as_str()]);
    let refused = share(&cy, &cy_sees, &site, false);
    assert_eq!(refused.as_deref(), Some("Only an admin or an owner of one of the two teams can stop sharing the channel."));

    // Cy leads Office from here on, takes his team out of the channel, and so himself.
    session.change_member("office-general", CY, MemberChange::MakeAdmin, MemberRole::Member).unwrap();
    assert_eq!(share(&cy, &cy_sees, &site, false), None);
    let gone = |event| if let Event::RoomGone { room } = event { Some(room) } else { None };
    assert_eq!(next(&cy_sees, "that the room is gone", gone), site);
    assert_eq!(shared(&sees), (true, Vec::new()));
    let refused = share(&cy, &cy_sees, &site, true);
    assert_eq!(refused.as_deref(), Some("You are no longer in this channel, or not in that team."));
    drop((alice, cy, session));
    running.stop();
}

#[test]
fn it_is_shared_and_stopped_from_the_command_line() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let site = two(&mut alice);
    let mut say = |room: &str, command: &str| run(&mut alice, room, command).unwrap();
    assert_eq!(say(&site, "channel share Shop").unwrap_err(), "You are in no team called Shop.");
    assert_eq!(say(&site, "channel unshare Office").unwrap_err(), "This channel is not shared with a team called Office.");
    assert_eq!(say(&site, "channel share OFFICE").unwrap(), "Everyone in Office is in this channel now.");
    assert!(say("", "teams").unwrap().contains(&format!("\n  {site}  Site (shared)")));
    let general = "Only a channel that everyone in its team is in can be shared: not General, and no private one.";
    assert_eq!(say("crew-general", "channel share Office").unwrap_err(), general);
    let mut cy = fixture.sign_in(&running, 2);
    cy.post(&site, "hello from the office").unwrap();
    let listed = run(&mut cy, "", "teams").unwrap().unwrap();
    assert!(listed.starts_with("Office (member)") && listed.contains("Site (shared)"), "{listed}");
    assert_eq!(say(&site, "channel unshare office").unwrap(), "This channel is no longer shared with Office.");
    assert!(cy.post(&site, "still here?").is_err());
    // Two teams of one name are told apart by neither.
    say("", "team new Office").unwrap();
    let two = "There is more than one team called Office. Rename one of them first.";
    assert_eq!(say(&site, "channel share Office").unwrap_err(), two);
    drop((alice, cy));
    running.stop();
}

#[test]
fn a_server_without_it_is_not_asked() {
    let (fixture, running) = Fixture::new(WITHOUT);
    let mut session = fixture.sign_in(&running, 0);
    let ask = TeamAsk::Share { room: "crew-site".into(), team: "office".into(), on: true };
    assert!(matches!(session.team(&ask), Err(LabError::Chat(ChatError::Unsupported))));
    drop(session);
    let (alice, sees) = fixture.app(&running, 0, POLL);
    assert_eq!(shared(&sees), (false, Vec::new()));
    next(&sees, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert_eq!(share(&alice, &sees, "crew-site", true).as_deref(), Some("This server does not share channels between teams."));
    drop(alice);
    running.stop();
}
