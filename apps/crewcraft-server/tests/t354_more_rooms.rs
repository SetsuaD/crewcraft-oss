//! T354: the app follows every room its person is in, not only the first 64, and one request in each poll tells it
//! which of them changed. Real parts: the network server with its journal, people enrolled through the bootstrap with
//! TOTP confirmation, and the app's signed-in sessions and connection worker.
//! Synthetic fixture provenance: CrewCraft's own T318 fixture. Real Argon2, certificate issuance, enrollment and network
//! setup make each case take more than a second (testing standard F5).
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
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
use crewcraft::worker::{Event, MAX_FOLLOWED, Problem, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_ROOM_SETTINGS, FEATURE_ROOM_STAMPS};
use crewcraft_proto::room_settings::RoomSetting;
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

/// Also how long the server waits for a quiet connection: Alice says nothing while the app reads hundreds of rooms, which
/// takes more than ten seconds on a busy machine.
const WAIT: Duration = Duration::from_secs(60);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic many rooms password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn clock_now(clock: &AtomicU64) -> u64 {
    wall_ms().max(clock.load(Ordering::SeqCst))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("crewcraft-t354-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "many rooms test".into() },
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

/// Two enrolled people (Alice and Bob), in rooms that were there before either signed in, as after an import: one
/// person may make only so many rooms a day.
struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    people: [Person; 2],
    /// In the order the server lists them.
    rooms: Vec<String>,
    devices: Vec<Arc<dyn ResolvesClientCert>>,
}

impl Fixture {
    fn new(features: u32, rooms: usize) -> (Self, Running) {
        let directory = Scratch::new();
        let setup_time = wall_ms();
        let mut state = LabInstallation::initialize(&directory.0.join("server"), setup_time).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let root_der = state.issuer.root_certificate().to_vec();
        let people = [
            Person { email: ALICE, secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]) },
            Person { email: BOB, secret: [19; 20], invitation: EnrollmentCode::from_bytes([2; 20]) },
        ];
        for person in &people {
            let (email, invitation) = (person.email, &person.invitation);
            let invite = Invite { email: email.into(), bootstrap_pub: invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
            state.accounts.issue_invite(invite, setup_time).unwrap();
        }
        let mut rooms: Vec<String> = (0..rooms).map(|n| state.rooms.create_room(ALICE, &format!("Room {n:03}")).unwrap()).collect();
        for room in &rooms {
            state.rooms.add_member(room, ALICE, BOB, Role::Member).unwrap();
        }
        rooms.sort();
        let first = start(state, setup_time, features, people.iter().map(|person| person.secret).collect());
        let mut fixture = Self { directory, fingerprint, root_der, people, rooms, devices: Vec::new() };
        let endpoint = fixture.endpoint(&first);
        for index in 0..2 {
            let device = fixture.people[index].enroll(&endpoint, &first.clock);
            fixture.devices.push(device);
        }
        first.stop();
        let running = start(fixture.reopen(), wall_ms().saturating_add(STEP_MS), features, Vec::new());
        (fixture, running)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        self.endpoint_at(running.address)
    }

    fn endpoint_at(&self, address: SocketAddr) -> ServerEndpoint {
        ServerEndpoint::new(&address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    fn credentials(&self, running: &Running, person: usize) -> Credentials {
        running.advance(STEP_MS);
        let code = self.people[person].code_at(clock_now(&running.clock));
        Credentials::new(self.people[person].email, PASSWORD, &code).unwrap()
    }

    fn sign_in(&self, running: &Running, person: usize) -> SignedInSession {
        self.endpoint(running).sign_in(self.devices[person].clone(), &self.credentials(running, person)).unwrap()
    }

    /// The app's connection for `person`, signed in through `address`.
    fn app(&self, running: &Running, address: SocketAddr, person: usize) -> (Worker, Receiver<Event>) {
        let config = WorkerConfig { poll_interval: POLL, first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
        let (worker, events) = Worker::start(self.endpoint_at(address), self.devices[person].clone(), config, || {}).unwrap();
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

/// Long enough that the quiet between two polls is plain to see, short enough that a test does not wait for it.
const POLL: Duration = Duration::from_millis(400);
/// No bytes for this long: the app is between two polls.
const QUIET: Duration = Duration::from_millis(150);
/// The bytes of the smallest Sync request, before its room name: the frame's length, the tag, the request id, the
/// name's length and the cursor.
const SYNC_REQUEST: u64 = 4 + 1 + 4 + 2 + 8;
const OLDER: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_ROOM_SETTINGS;

/// Passes connections on to `server` and counts the bytes the app sends.
fn counted(server: SocketAddr) -> (SocketAddr, Arc<AtomicU64>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let sent = Arc::new(AtomicU64::new(0));
    let count = sent.clone();
    thread::spawn(move || {
        for app in listener.incoming() {
            let (Ok(app), Ok(upstream)) = (app, TcpStream::connect(server)) else { return };
            let (Ok(mut from_app), Ok(mut to_server)) = (app.try_clone(), upstream.try_clone()) else { return };
            let count = count.clone();
            thread::spawn(move || {
                let mut bytes = [0u8; 4096];
                while let Ok(read) = from_app.read(&mut bytes) {
                    if read == 0 || to_server.write_all(&bytes[..read]).is_err() {
                        break;
                    }
                    count.fetch_add(read as u64, Ordering::SeqCst);
                }
                let _ = to_server.shutdown(Shutdown::Both);
            });
            thread::spawn(move || {
                let (mut from_server, mut to_app) = (upstream, app);
                let _ = io::copy(&mut from_server, &mut to_app);
                let _ = to_app.shutdown(Shutdown::Both);
            });
        }
    });
    (address, sent)
}

/// The count once the app has sent nothing for `QUIET`.
#[track_caller]
fn settled(sent: &AtomicU64) -> u64 {
    let end = Instant::now() + WAIT;
    loop {
        let before = sent.load(Ordering::SeqCst);
        thread::sleep(QUIET);
        if sent.load(Ordering::SeqCst) == before {
            return before;
        }
        assert!(Instant::now() < end, "the app never stopped sending");
    }
}

/// The bytes the app sends in one poll in which nothing happened: from one quiet moment to the next.
#[track_caller]
fn idle_poll(sent: &AtomicU64) -> u64 {
    let before = settled(sent);
    let end = Instant::now() + WAIT;
    while sent.load(Ordering::SeqCst) == before {
        assert!(Instant::now() < end, "the app stopped polling");
        thread::sleep(Duration::from_millis(5));
    }
    settled(sent) - before
}

fn signed_in(event: Event) -> Option<BTreeSet<String>> {
    if let Event::SignedIn { rooms, .. } = event { Some(rooms.into_iter().collect()) } else { None }
}

fn unread_in(room: &str) -> impl Fn(Event) -> Option<()> + '_ {
    move |event| matches!(event, Event::Unread { room: of, count: 1 } if of == room).then_some(())
}

#[test]
fn the_app_follows_every_room_and_asks_once_for_all_of_them() {
    let (fixture, running) = Fixture::new(OLDER | FEATURE_ROOM_STAMPS, MAX_FOLLOWED + 6);
    let mut alice = fixture.sign_in(&running, 0);
    let rooms = &fixture.rooms;
    let (first, last) = (rooms[0].clone(), rooms[rooms.len() - 1].clone());

    let (through, sent) = counted(running.address);
    let (bob, bob_sees) = fixture.app(&running, through, 1);
    assert_eq!(next(&bob_sees, "sign-in", signed_in), rooms.iter().cloned().collect(), "every room, past the old limit");

    // Nothing happens: a poll costs less than it would take to ask for each room. On a busy machine the app can still be
    // starting, with a pause that looks like the quiet between two polls, so the first few may cost more.
    let each = rooms.len() as u64 * SYNC_REQUEST;
    let polls: Vec<u64> = (0..5).map(|_| idle_poll(&sent)).collect();
    assert!(polls.iter().any(|idle| *idle < each), "idle polls sent {polls:?} bytes; asking for every room takes more than {each}");

    // A message in the room the old limit left out, and one in the first.
    for room in [&last, &first] {
        alice.post(room, "hello").unwrap();
        next(&bob_sees, "unread message", unread_in(room));
    }

    // His own setting, changed on his other device: no message moved, and the app still hears of it.
    let mut other_device = fixture.sign_in(&running, 1);
    other_device.set_room_setting(&last, RoomSetting::Muted, true).unwrap();
    next(&bob_sees, "setting", |event| matches!(event, Event::RoomSettings { room, settings } if room == last && settings.muted).then_some(()));

    // A room made later is followed too, although he already follows more than the old limit.
    let later = alice.create_room("Later", &[BOB.to_owned()]).unwrap();
    let added = next(&bob_sees, "new room", |event| if let Event::RoomsAdded { rooms } = event { Some(rooms) } else { None });
    assert_eq!(added, [later.as_str()]);
    alice.post(&later, "hello").unwrap();
    next(&bob_sees, "unread message", unread_in(&later));
    drop((alice, other_device, bob));
    running.stop();
}

/// The app follows `MAX_FOLLOWED` rooms and asks for each of them, as it did before, on a server with `features`, and says
/// how many it leaves out.
fn the_app_keeps_its_limit(features: u32) {
    let (fixture, running) = Fixture::new(features, MAX_FOLLOWED + 2);
    let mut alice = fixture.sign_in(&running, 0);
    let rooms = &fixture.rooms;
    assert_eq!(fixture.sign_in(&running, 1).room_stamps().unwrap(), None, "the server is not asked");

    let (bob, bob_sees) = fixture.app(&running, running.address, 1);
    let followed = next(&bob_sees, "sign-in", signed_in);
    assert_eq!(followed.len(), MAX_FOLLOWED);
    assert!(followed.contains(&rooms[0]) && !followed.contains(&rooms[rooms.len() - 1]));
    let left_out = |event| if let Event::Failed(Problem::RoomsLeftOut(rooms)) = event { Some(rooms) } else { None };
    assert_eq!(next(&bob_sees, "word of the rooms left out", left_out), 2);
    alice.post(&rooms[0], "hello").unwrap();
    next(&bob_sees, "unread message", unread_in(&rooms[0]));
    drop((alice, bob));
    running.stop();
}

#[test]
fn with_a_server_that_cannot_say_which_rooms_changed_the_app_keeps_its_limit() {
    the_app_keeps_its_limit(OLDER);
}

/// Nothing ends the answer to a Sync here, so the app cannot know it has read a room whole and reads each again.
#[test]
fn with_a_server_whose_sync_answers_have_no_end_the_app_keeps_its_limit() {
    the_app_keeps_its_limit(FEATURE_LIST_ROOMS | FEATURE_ROOM_STAMPS);
}
