//! T441 end to end: Alice marks a message, and Bob's app shows the mark and says that an urgent one is waiting for him until
//! he reads it, also when it was sent while he was signed out. A server without marks, and one urgent message too many,
//! give the message back with its mark. Real parts: the network server, and the whole desktop-app stack for both people;
//! sign-in goes through the test's provider and browser.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crewcraft::app::{Controller, Join, Wake};
use crewcraft::key_vault::MemoryVault;
use crewcraft::loopback::parse_query;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::worker::{Browser, WorkerConfig};
use crewcraft_bootstrap::{Environment, ExternalEnrollment};
use crewcraft_client_core::room_view::{Importance, Shown};
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_oidc::{Key, parse_jwks};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_IMPORTANCE, FEATURE_LIST_ROOMS, FEATURE_MESSAGE_TIMES, FEATURE_READ_STATE};
use crewcraft_server::external_signin::{ExternalSignIn, Provider};
use crewcraft_server::lab_bootstrap::bootstrap_handler_with;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::invites::Invite;
use crewcraft_ui_model::Command;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::json;
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(10);
const SERVER_NAME: &str = "chat.example.org";
const ISSUER: &str = "https://id.example.org/application/o/chat/";
const CLIENT: &str = "chat-client";
const ALICE: &str = "alice@example.org";
const CODE: &str = "provider-code";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let made = MADE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("crewcraft-t441-e2e-{}-{}-{made}", std::process::id(), wall_ms()));
        fs::create_dir_all(&path).unwrap();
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
        self.clock.load(Ordering::SeqCst)
    }

    fn totp_secret(&mut self) -> Option<[u8; 20]> {
        self.secrets.pop_front()
    }
}

/// What the test's browser saw in the last authorization URL, and who the provider says signed in.
#[derive(Default)]
struct Seen {
    nonce: String,
    challenge: String,
    /// The `sub` and `email` the next ID token carries.
    person: (String, String),
    exchanges: usize,
}

/// A provider whose ID tokens are signed here, for the nonce and PKCE challenge the browser last saw.
struct FakeProvider {
    pair: EcdsaKeyPair,
    rng: SystemRandom,
    seen: Arc<Mutex<Seen>>,
}

impl Provider for FakeProvider {
    fn issuer(&self) -> &str {
        ISSUER
    }
    fn client_id(&self) -> &str {
        CLIENT
    }
    fn authorization_endpoint(&self) -> Result<String, String> {
        Ok("https://id.example.org/authorize/".into())
    }
    fn keys(&self, _: bool) -> Result<Vec<Key>, String> {
        let point = self.pair.public_key().as_ref();
        let doc = json!({"keys": [{"kty": "EC", "crv": "P-256", "kid": "k1", "x": URL_SAFE_NO_PAD.encode(&point[1..33]), "y": URL_SAFE_NO_PAD.encode(&point[33..65])}]});
        Ok(parse_jwks(doc.to_string().as_bytes()).unwrap())
    }
    fn exchange(&self, code: &str, verifier: &str, redirect_uri: &str) -> Result<String, String> {
        let mut seen = self.seen.lock().unwrap();
        seen.exchanges += 1;
        // The provider's own PKCE check: the verifier must hash to the challenge the browser carried.
        let hashed = URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()));
        if code != CODE || hashed != seen.challenge || !redirect_uri.starts_with("http://127.0.0.1:") {
            return Err("invalid_grant".into());
        }
        let now = wall_ms() / 1000;
        let claims = json!({
            "iss": ISSUER, "aud": CLIENT, "sub": seen.person.0, "email": seen.person.1, "exp": now + 600, "iat": now,
            "amr": ["pwd", "mfa"], "nonce": seen.nonce,
        });
        let header = URL_SAFE_NO_PAD.encode(json!({"alg": "ES256", "kid": "k1"}).to_string());
        let signed = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let signature = self.pair.sign(&self.rng, signed.as_bytes()).unwrap();
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref())))
    }
}

/// The browser: note the nonce and challenge, then send the provider's redirect with `CODE` to the app's loopback.
fn browser(seen: &Arc<Mutex<Seen>>) -> Browser {
    let seen = seen.clone();
    Arc::new(move |url: &str| {
        let (endpoint, query) = url.split_once('?').unwrap();
        assert_eq!(endpoint, "https://id.example.org/authorize/");
        let params = parse_query(query);
        let get = |k: &str| params.iter().find(|(name, _)| name == k).unwrap().1.clone();
        {
            let mut seen = seen.lock().unwrap();
            seen.nonce = get("nonce");
            seen.challenge = get("code_challenge");
        }
        let redirect = get("redirect_uri");
        let (authority, path) = redirect.trim_start_matches("http://").split_once('/').unwrap();
        let (authority, target) = (authority.to_owned(), format!("/{path}?code={CODE}&state={}", get("state")));
        thread::spawn(move || {
            let mut stream = TcpStream::connect(&authority).unwrap();
            stream.write_all(format!("GET {target} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes()).unwrap();
            let mut answer = String::new();
            let _ = stream.read_to_string(&mut answer);
        });
        Ok(())
    })
}

struct Running {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Serve `state`, offering `features`, with sign-in and enrollment through `external`.
fn start(state: LabInstallation, features: u32, clock: &Arc<AtomicU64>, secrets: Vec<[u8; 20]>, external: Arc<ExternalSignIn>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "importance test server".into() },
    };
    let server_clock = clock.clone();
    let name = ServerName::parse(SERVER_NAME).unwrap();
    let server =
        LabRuntime::bind_network(state, options, &name, move || server_clock.load(Ordering::SeqCst)).unwrap().with_external(external.clone());
    let address = server.local_addr().unwrap();
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::from(secrets) };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let enrollment: Arc<dyn ExternalEnrollment> = external;
    let thread = thread::spawn(move || {
        server.serve(&shutdown, move |accounts, issuer| Ok(bootstrap_handler_with(accounts, issuer, environment, Some(enrollment))))
    });
    Running { address, stop, thread: Some(thread) }
}

fn quick() -> WorkerConfig {
    WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(400) }
}

fn no_wake() -> Wake {
    Arc::new(|| {})
}

fn poll_until(controller: &mut Controller, what: &str, want: impl Fn(&Update) -> bool) -> Vec<Update> {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        let updates = controller.poll();
        let found = updates.iter().any(&want);
        seen.extend(updates);
        if found {
            return seen;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}; saw {seen:?}");
}

const BOB: &str = "bob@example.org";

/// Enroll and sign in `email` (whose provider subject is `subject`) with a fresh app in `dir`.
fn signed_in(dir: PathBuf, join: Join, seen: &Arc<Mutex<Seen>>, email: &str, subject: &str, vault: &MemoryVault) -> Controller {
    seen.lock().unwrap().person = (subject.into(), email.into());
    let (mut app, _) = Controller::start_with_vault(Some(dir), vault.opener(), join, no_wake(), quick());
    app.set_browser(browser(seen));
    assert!(app.act(Action::EnrollExternal { link: Zeroizing::new("crewcraft://enroll (the test's join)".into()) }).is_empty());
    poll_until(&mut app, "enrollment", |update| matches!(update, Update::Enrolled { .. }));
    assert!(app.act(Action::SignInExternal { email: email.into() }).is_empty());
    poll_until(&mut app, "sign-in", |update| matches!(update, Update::SignedIn { .. }));
    app
}

/// The cursor of the message whose HTML contains `text`, from the snapshots in `updates`.
fn cursor_of(updates: &[Update], text: &str) -> Option<u64> {
    updates.iter().rev().find_map(|update| match update {
        Update::Snapshot { shown, .. } => shown.iter().find_map(|row| match row {
            Shown::Line(line) if line.html.contains(text) => Some(line.cursor),
            _ => None,
        }),
        _ => None,
    })
}

/// A server offering `features`, with Alice and Bob in two rooms, and both signed in to their apps.
struct Office {
    alice: Controller,
    bob: Controller,
    room: String,
    site: String,
    seen: Arc<Mutex<Seen>>,
    _vaults: (MemoryVault, MemoryVault),
    _running: Running,
    _scratch: Scratch,
}

fn office(features: u32) -> Office {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
    let clock = Arc::new(AtomicU64::new(setup_time));
    let server_dir = scratch.0.join("server");
    let mut state = LabInstallation::initialize(&server_dir, setup_time).unwrap();
    let root_der = state.issuer.root_certificate().to_vec();
    let codes = [EnrollmentCode::from_bytes([5; 20]), EnrollmentCode::from_bytes([6; 20])];
    for (email, code) in [ALICE, BOB].iter().zip(&codes) {
        let invite = Invite { email: (*email).into(), bootstrap_pub: code.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
        state.accounts.issue_invite(invite, setup_time).unwrap();
    }
    let room = state.rooms.create_room(ALICE, "General").unwrap();
    state.rooms.add_member(&room, ALICE, BOB, crewcraft_server_core::room::Role::Member).unwrap();
    let site = state.rooms.create_room(ALICE, "Site").unwrap();
    state.rooms.add_member(&site, ALICE, BOB, crewcraft_server_core::room::Role::Member).unwrap();

    // Half an hour ago Alice wrote something urgent in the second room.
    let then = setup_time - 30 * 60_000;
    state.rooms.marked(Importance::Urgent, ALICE, then, |rooms| rooms.post(&site, ALICE, "long ago", then)).unwrap().unwrap();

    let seen = Arc::new(Mutex::new(Seen::default()));
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let provider = Arc::new(FakeProvider { pair, rng, seen: seen.clone() });
    let external = Arc::new(ExternalSignIn::new(provider, None, true));
    let running = start(state, features, &clock, vec![[51; 20], [53; 20]], external);
    let address = running.address.to_string();
    let join_for = |code: &EnrollmentCode| -> Join {
        let (address, root, code) = (address.clone(), root_der.clone(), code.clone());
        Box::new(move |_link: &str| {
            let endpoint =
                ServerEndpoint::new(&address, SERVER_NAME, RootFingerprint::from_der(&root), &root).map_err(|error| format!("{error:?}"))?;
            Ok((endpoint, code.clone()))
        })
    };
    let vaults = (MemoryVault::new(), MemoryVault::new());
    let mut alice = signed_in(scratch.0.join("alice"), join_for(&codes[0]), &seen, ALICE, "sub-alice", &vaults.0);
    let mut bob = signed_in(scratch.0.join("bob"), join_for(&codes[1]), &seen, BOB, "sub-bob", &vaults.1);
    for app in [&mut alice, &mut bob] {
        assert!(app.act(Action::Room(Command::Sync { room: room.clone() })).is_empty());
    }
    Office { alice, bob, room, site, seen, _vaults: vaults, _running: running, _scratch: scratch }
}

impl Office {
    fn alice(&mut self, command: Command) {
        assert!(self.alice.act(Action::Room(command)).is_empty());
    }

    fn bob(&mut self, command: Command) {
        assert!(self.bob.act(Action::Room(command)).is_empty());
    }

    /// Alice posts `text`; its cursor, once Bob's app shows it.
    fn alice_posts(&mut self, text: &str) -> u64 {
        self.alice(Command::Post { room: self.room.clone(), text: text.into() });
        let updates = poll_until(&mut self.bob, text, |update| cursor_of(std::slice::from_ref(update), text).is_some());
        cursor_of(&updates, text).unwrap()
    }
}

const ALL: u32 = FEATURE_LIST_ROOMS | FEATURE_IMPORTANCE | FEATURE_READ_STATE | FEATURE_MESSAGE_TIMES;

fn marked(importance: Importance, room: &str, text: &str) -> Command {
    Command::Marked { importance, post: Box::new(Command::Post { room: room.into(), text: text.into() }) }
}

/// The words of the urgent message `update` says is waiting in `room`; `Some(None)` when it says there is none.
fn waiting(update: &Update, room: &str) -> Option<Option<String>> {
    match update {
        Update::Urgent { room: of, line } if of == room => Some(line.as_ref().map(|line| line.html.clone())),
        _ => None,
    }
}

fn says(update: &Update, room: &str, text: &str) -> bool {
    waiting(update, room).flatten().is_some_and(|html| html.contains(text))
}

#[test]
fn an_urgent_message_waits_until_it_is_read() {
    let mut office = office(ALL);
    let site = office.site.clone();
    office.alice(marked(Importance::Urgent, &site, "water in the basement"));
    // More is said after it at once: it is not lost behind that.
    office.alice(Command::Post { room: site.clone(), text: "never mind the attic".into() });
    let updates = poll_until(&mut office.bob, "the urgent message", |update| says(update, &site, "basement"));
    assert!(!updates.iter().any(|update| says(update, &site, "attic")));
    office.bob(Command::Sync { room: site.clone() });
    let updates = poll_until(&mut office.bob, "the room", |update| matches!(update, Update::Snapshot { room, .. } if *room == site));
    assert!(cursor_of(&updates, "basement").is_some());

    // Alice's own is not news to her, and her app shows its mark.
    office.alice(Command::Sync { room: site.clone() });
    let own = |update: &Update| match update {
        Update::Marks { room, marks } if *room == site && marks.len() == 2 => marks.last().map(|(_, importance)| *importance),
        _ => None,
    };
    let updates = poll_until(&mut office.alice, "her mark", |update| own(update).is_some());
    assert_eq!(updates.iter().find_map(own), Some(Importance::Urgent));
    assert!(!updates.iter().any(|update| waiting(update, &site).is_some()));

    // Bob reads the room and goes back to the other: nothing waits.
    office.bob(Command::Read { room: site.clone() });
    office.bob(Command::Read { room: office.room.clone() });
    poll_until(&mut office.bob, "that it was read", |update| waiting(update, &site) == Some(None));

    // One that comes while he is signed out waits for him, and an old one does not.
    assert!(office.bob.act(Action::SignOut).iter().any(|update| matches!(update, Update::SignedOut)));
    office.alice(marked(Importance::Urgent, &site, "the pump stopped"));
    poll_until(&mut office.alice, "the second", |update| cursor_of(std::slice::from_ref(update), "pump").is_some());
    office.seen.lock().unwrap().person = ("sub-bob".into(), BOB.into());
    assert!(office.bob.act(Action::SignInExternal { email: BOB.into() }).is_empty());
    let updates = poll_until(&mut office.bob, "the one he missed", |update| says(update, &site, "pump"));
    assert!(!updates.iter().any(|update| says(update, &site, "basement")));
}

#[test]
fn an_urgent_message_from_long_ago_is_not_news_after_signing_in() {
    let mut office = office(ALL);
    let (room, site) = (office.room.clone(), office.site.clone());
    let both = |update: &Update| matches!(update, Update::Marks { room, marks } if *room == site && marks.len() == 2);
    // From his next sign-in on, Bob's app shows the old one's mark, and never says that it waits.
    assert!(office.bob.act(Action::SignOut).iter().any(|update| matches!(update, Update::SignedOut)));
    office.alice(marked(Importance::Important, &site, "the plan for tomorrow"));
    poll_until(&mut office.alice, "her two marks", both);
    office.seen.lock().unwrap().person = ("sub-bob".into(), BOB.into());
    assert!(office.bob.act(Action::SignInExternal { email: BOB.into() }).is_empty());
    let mut updates = poll_until(&mut office.bob, "the two marks", both);
    office.alice(marked(Importance::Urgent, &room, "just now"));
    updates.extend(poll_until(&mut office.bob, "a new one", |update| says(update, &room, "just now")));
    assert!(!updates.iter().any(|update| waiting(update, &site).is_some()), "{updates:?}");
}

#[test]
fn a_marked_message_that_was_not_sent_comes_back_with_its_mark() {
    let given_back = |updates: &[Update], text: &str| {
        let text = updates.iter().position(|update| matches!(update, Update::GivenBack { text: back, .. } if back == text));
        let mark = updates.iter().position(|update| matches!(update, Update::MarkBack { importance: Importance::Urgent, .. }));
        assert!(text.is_some() && text < mark, "{updates:?}");
    };
    let is_mark = |update: &Update| matches!(update, Update::MarkBack { .. });
    let failed = |updates: &[Update], why: &str| updates.iter().any(|update| matches!(update, Update::Failed(reason) if reason.contains(why)));
    let mut without = office(FEATURE_LIST_ROOMS);
    let room = without.room.clone();
    without.bob(marked(Importance::Urgent, &room, "come quickly"));
    let updates = poll_until(&mut without.bob, "the message back", is_mark);
    given_back(&updates, "come quickly");
    assert!(failed(&updates, "does not offer important and urgent"), "{updates:?}");
    without.alice_posts("still there?");

    let mut office = office(ALL);
    let room = office.room.clone();
    for _ in 0..crewcraft_server_core::importance::MAX_URGENT_AN_HOUR {
        office.bob(marked(Importance::Urgent, &room, "come quickly"));
    }
    office.bob(marked(Importance::Urgent, &room, "one too many"));
    let updates = poll_until(&mut office.bob, "the message back", is_mark);
    given_back(&updates, "one too many");
    assert!(failed(&updates, "as many urgent messages as you can"), "{updates:?}");
    // The refusal did not cost Bob his connection.
    office.alice_posts("still there?");
}
