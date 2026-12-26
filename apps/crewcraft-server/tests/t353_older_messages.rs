//! T353: people read a room's whole history, not only the newest messages the server sends when its events are gone
//! (docs/GAP-REPLAY.md "Older windows"). A real enrolled session loads older messages until it holds every live one, as
//! they are now; an old search result brings the messages around it, and a reply the message it answers. The network
//! setup comes from CrewCraft's own T345 test: real enrollment, TOTP, certificates, storage and sessions, so it may
//! exceed one second (testing standard F5).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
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
use crewcraft_client_core::room_view::{Shown, Unloaded};
use crewcraft_client_core::timeline::Line;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::current::MAX_CURRENT_MESSAGES;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{
    FEATURE_GAP_REPLAY, FEATURE_LIST_ROOMS, FEATURE_OLDER_MESSAGES, FEATURE_PINS_SAVED, FEATURE_REACTIONS, FEATURE_READ_STATE, FEATURE_THREADS,
};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::journal::{Journal, MAX_RECORD};
use crewcraft_server_core::op::{Op, encode_op};
use crewcraft_server_core::room::Role;
use crewcraft_server_core::server::ROOM_LOG_CAPACITY;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";
const PASSWORD: &str = "synthetic older messages password";
const FEATURES: u32 =
    FEATURE_LIST_ROOMS | FEATURE_THREADS | FEATURE_REACTIONS | FEATURE_PINS_SAVED | FEATURE_READ_STATE | FEATURE_GAP_REPLAY | FEATURE_OLDER_MESSAGES;

/// A room's messages: more than three windows of them, some changed since they were posted.
struct History {
    /// Every live message, oldest first.
    live: Vec<u64>,
    edited: u64,
    deleted: u64,
    reacted: u64,
    /// A reply, and the much earlier message it answers.
    reply: u64,
    parent: u64,
}

impl History {
    fn write(state: &mut LabInstallation) -> (String, Self) {
        let rooms = &mut state.rooms;
        let room = rooms.create_room(ALICE, "Project").unwrap();
        rooms.add_member(&room, ALICE, BOB, Role::Member).unwrap();
        let count = 3 * MAX_CURRENT_MESSAGES + 20;
        let mut live = Vec::new();
        for n in 0..count {
            let now_ms = n as u64 * STEP_MS;
            live.push(if n == 95 {
                rooms.reply(&room, ALICE, live[4], "an answer to an early plan", now_ms).unwrap()
            } else {
                rooms.post(&room, ALICE, &format!("plan {n}"), now_ms).unwrap()
            });
        }
        let (edited, deleted, reacted, reply, parent) = (live[10], live[20], live[30], live[95], live[4]);
        let now_ms = count as u64 * STEP_MS;
        rooms.edit(&room, ALICE, edited, "the plan we kept", now_ms).unwrap();
        rooms.delete(&room, ALICE, deleted).unwrap();
        rooms.react(&room, BOB, reacted, 1, true, now_ms).unwrap();
        live.retain(|cursor| *cursor != deleted);
        (room, Self { live, edited, deleted, reacted, reply, parent })
    }
}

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
        // The clock is too coarse to tell two tests apart that start together.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let nth = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("crewcraft-t353-{}-{nonce}-{nth}", std::process::id()));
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

fn start(state: LabInstallation, now_ms: u64, secrets: Vec<[u8; 20]>, features: u32) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "older messages test".into() },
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
        let request = EnrollmentRequest { device_name: "Older Messages Device", csr: csr.der().as_ref(), password: PASSWORD, expected_spki: &spki };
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

struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    room: String,
    history: History,
    people: [Person; 2],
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
        ];
        for person in &people {
            state
                .accounts
                .issue_invite(
                    Invite { email: person.email.into(), bootstrap_pub: person.invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 },
                    setup_time,
                )
                .unwrap();
        }
        let (room, history) = History::write(&mut state);
        let running = start(state, setup_time, people.iter().map(|person| person.secret).collect(), FEATURES);
        let mut fixture = Self { directory, fingerprint, root_der, room, history, people, devices: Vec::new() };
        let endpoint = fixture.endpoint(&running);
        fixture.devices = fixture.people.iter().map(|person| person.enroll(&endpoint, &running.clock)).collect();
        // Restarted with its history gone from the retained events, as after a long time or a large import.
        let now = clock_now(&running.clock) + STEP_MS;
        running.stop();
        age_out_retained_events(&fixture.directory.0.join("server/rooms.journal"), &fixture.room);
        let running = start(fixture.reopen(), now, Vec::new(), features);
        (fixture, running)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    fn sign_in(&self, running: &Running, person: usize) -> SignedInSession {
        self.endpoint(running).sign_in(self.devices[person].clone(), &self.credentials(running, person)).unwrap()
    }

    fn credentials(&self, running: &Running, person: usize) -> Credentials {
        let person = &self.people[person];
        Credentials::new(person.email, PASSWORD, &person.code_at(clock_now(&running.clock))).unwrap()
    }

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

/// A bounded fixture sequence using the production operation codec and journal reader, with one filesystem sync.
fn age_out_retained_events(path: &Path, room: &str) {
    let (_, before) = Journal::open(path).unwrap();
    let mut bytes = Vec::new();
    let pairs = ROOM_LOG_CAPACITY / 2 + 1;
    for _ in 0..pairs {
        for operation in [
            Op::AddMember { slug: room.into(), actor: ALICE.into(), user: "visitor@example.org".into(), role: Role::Guest },
            Op::RemoveMember { slug: room.into(), actor: ALICE.into(), user: "visitor@example.org".into() },
        ] {
            let payload = encode_op(&operation).unwrap();
            assert!(payload.len() <= MAX_RECORD);
            bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_be_bytes());
            bytes.extend_from_slice(&payload);
            bytes.extend_from_slice(&Sha256::digest(&payload));
        }
    }
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(&bytes).unwrap();
    file.sync_data().unwrap();
    drop(file);
    let size = fs::metadata(path).unwrap().len();
    let (_, after) = Journal::open(path).unwrap();
    assert_eq!(after.len(), before.len() + pairs * 2);
    assert_eq!(fs::metadata(path).unwrap().len(), size, "no fixture record was rejected or truncated");
}

fn held(shown: &[Shown]) -> Vec<&Line> {
    shown.iter().filter_map(|entry| if let Shown::Line(line) = entry { Some(line) } else { None }).collect()
}

fn cursors(shown: &[Shown]) -> Vec<u64> {
    held(shown).iter().map(|line| line.cursor).collect()
}

#[test]
fn a_session_scrolls_back_to_the_first_message_and_opens_an_old_one_in_its_place() {
    let (fixture, running) = Fixture::new(FEATURES);
    let (room, history) = (&fixture.room, &fixture.history);
    let mut bob = fixture.sign_in(&running, 1);
    let (head, shown) = bob.sync(room).unwrap();
    let newest = &history.live[history.live.len() - MAX_CURRENT_MESSAGES..];
    assert_eq!(cursors(&shown), newest);

    // Older messages, a window at a time, until there are none left.
    let mut steps = 0;
    while let Some(range) = bob.unloaded(room).first().copied() {
        assert_eq!(range, Unloaded { after: 0, before: cursors(&bob.room_shown(room).unwrap())[0] });
        assert!(bob.load_older(room, range, false).unwrap() > 0);
        assert_eq!(bob.load_older(room, range, false).unwrap(), 0, "a range that has been loaded from is not asked for again");
        steps += 1;
        assert!(steps < 10, "the history never ends");
    }
    let shown = bob.room_shown(room).unwrap();
    assert_eq!(cursors(&shown), history.live, "every live message once, and not the deleted one");
    assert!(held(&shown).iter().any(|line| line.cursor == history.edited && line.edited && line.html.contains("we kept")));
    assert!(bob.reactions(room).iter().any(|(at, _)| *at == history.reacted));
    assert_eq!(bob.parents(room).get(&history.reply), Some(&history.parent));
    assert!(!bob.gap_notice(room).unwrap().older, "nothing says any more that older messages are not loaded");
    // Loading did not disturb what comes next.
    running.advance(STEP_MS);
    let mut alice = fixture.sign_in(&running, 0);
    let next = alice.post(room, "a plan for tomorrow").unwrap();
    let (after, shown) = bob.sync(room).unwrap();
    assert_eq!((after, cursors(&shown).len()), (next, history.live.len() + 1));
    assert!(next > head);

    // Another session opens the old reply: it, the message it answers, and holes that say what is missing.
    let ticket = bob.resume_ticket().unwrap();
    let mut bob = fixture.endpoint(&running).resume(fixture.devices[1].clone(), &ticket).unwrap();
    bob.sync(room).unwrap();
    assert!(!bob.holds(room, history.reply) && !bob.holds(room, history.parent));
    assert_eq!(bob.load_around(room, history.reply), Ok(true));
    assert!(bob.holds(room, history.parent));
    let missing = bob.unloaded(room);
    let loaded = cursors(&bob.room_shown(room).unwrap());
    let expected: Vec<u64> = history.live.iter().copied().filter(|cursor| !missing.iter().any(|range| range.contains(*cursor))).collect();
    assert!(loaded.len() < history.live.len());
    assert_eq!(loaded[..loaded.len() - 1], expected, "what is not loaded lies in a range that says so");
    assert_eq!(bob.load_around(room, history.deleted), Ok(false));
    // Asked for with the range as it was before that, the newest messages of what is left of it come.
    let whole = Unloaded { after: 0, before: missing.last().unwrap().before };
    assert!(!missing.contains(&whole) && bob.load_older(room, whole, false).unwrap() > 0);
    // The holes close from their older end too.
    let mut steps = 0;
    while let Some(range) = bob.unloaded(room).last().copied() {
        bob.load_older(room, range, true).unwrap();
        steps += 1;
        assert!(steps < 10, "the holes never close");
    }
    let loaded = cursors(&bob.room_shown(room).unwrap());
    assert_eq!(loaded[..loaded.len() - 1], history.live);
    drop((alice, bob));
    running.stop();
}

#[test]
fn a_server_without_older_messages_offers_none_and_the_notice_still_says_so() {
    let (fixture, running) = Fixture::new(FEATURES & !FEATURE_OLDER_MESSAGES);
    let mut bob = fixture.sign_in(&running, 1);
    bob.sync(&fixture.room).unwrap();
    assert!(bob.unloaded(&fixture.room).is_empty());
    assert!(bob.gap_notice(&fixture.room).unwrap().older);
    assert_eq!(bob.load_around(&fixture.room, fixture.history.reply), Ok(false));
    drop(bob);
    running.stop();
}

/// The next event `wanted` answers for, within `WAIT`.
#[track_caller]
fn next<T>(events: &Receiver<Event>, what: &str, mut wanted: impl FnMut(Event) -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::Failed(problem)) => panic!("{what}: {problem:?}"),
            Ok(event) => {
                if let Some(found) = wanted(event) {
                    return found;
                }
            }
            Err(error) => panic!("{what}: {error}"),
        }
    }
}

#[test]
fn the_worker_loads_what_the_window_asks_for_and_answers_every_request() {
    let (fixture, running) = Fixture::new(FEATURES);
    let (room, history) = (&fixture.room, &fixture.history);
    let config =
        WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
    let (worker, events) = Worker::start(fixture.endpoint(&running), fixture.devices[1].clone(), config, || {}).unwrap();
    assert!(worker.sign_in(fixture.credentials(&running, 1)));
    next(&events, "signing in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(worker.send(Command::Sync { room: room.clone() }));
    let ranges = next(&events, "the unloaded ranges", |event| if let Event::Unloaded { ranges, .. } = event { Some(ranges) } else { None });
    let [range] = ranges[..] else { panic!("one range, not {ranges:?}") };

    let load = Command::LoadOlder { room: room.clone(), range, oldest: false };
    assert!(worker.send(load.clone()));
    let mut shown = 0;
    let added = next(&events, "older messages", |event| match event {
        Event::Room { shown: now, .. } => {
            shown = cursors(&now).len();
            None
        }
        Event::LoadedOlder { added, .. } => Some(added),
        _ => None,
    });
    assert_eq!((added, shown), (Some(MAX_CURRENT_MESSAGES), 2 * MAX_CURRENT_MESSAGES), "the room is redrawn before the request ends");
    // Asked again for the same range, it answers without loading anything twice.
    assert!(worker.send(load));
    assert_eq!(next(&events, "a repeat", |event| if let Event::LoadedOlder { added, .. } = event { Some(added) } else { None }), Some(0));

    assert!(worker.send(Command::LoadAround { room: room.clone(), target: history.edited }));
    next(&events, "an old message", |event| match event {
        Event::Room { shown, .. } => cursors(&shown).contains(&history.edited).then_some(()),
        _ => None,
    });
    assert!(worker.send(Command::LoadAround { room: room.clone(), target: history.deleted }));
    // The first of these answers is for the message that was there.
    for expected in [(history.edited, Some(true)), (history.deleted, Some(false))] {
        let answer =
            next(&events, "an answer", |event| if let Event::LoadedAround { target, found, .. } = event { Some((target, found)) } else { None });
        assert_eq!(answer, expected);
    }
    drop(worker);
    running.stop();
}
