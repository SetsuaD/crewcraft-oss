//! T342b end to end: Bob quotes Alice's message from his app, and Alice's app learns what he quoted; the quote follows
//! her edit, and drops her words when she deletes the message, which then cannot be quoted again. A server without quote
//! replies says so. Real parts: the network server, and the whole desktop-app stack for both people; sign-in goes through
//! the test's provider and browser.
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
use crewcraft_client_core::room_view::{QuoteLine, Quoted, Shown};
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_oidc::{Key, parse_jwks};
use crewcraft_proto::activity::{ActivityFilter, ActivityKind};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_ACTIVITY, FEATURE_LIST_ROOMS, FEATURE_QUOTES};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t342b-e2e-{}-{}-{made}", std::process::id(), wall_ms()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "quotes test server".into() },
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

/// The quote of the message at `cursor` that `update` carries.
fn quote_in(update: &Update, cursor: u64) -> Option<&QuoteLine> {
    match update {
        Update::Quotes { quotes, .. } => quotes.iter().find(|(of, _)| *of == cursor).map(|(_, quote)| quote),
        _ => None,
    }
}

/// A server offering `features`, with Alice and Bob in one room, and both signed in to their apps.
struct Office {
    alice: Controller,
    bob: Controller,
    room: String,
    seen: Arc<Mutex<Seen>>,
    _vaults: (MemoryVault, MemoryVault),
    _running: Running,
    _scratch: Scratch,
}

fn office(features: u32) -> Office {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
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

    let seen = Arc::new(Mutex::new(Seen::default()));
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let provider = Arc::new(FakeProvider { pair, rng, seen: seen.clone() });
    let external = Arc::new(ExternalSignIn::new(provider, None, true));
    let clock = Arc::new(AtomicU64::new(setup_time));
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
    Office { alice, bob, room, seen, _vaults: vaults, _running: running, _scratch: scratch }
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

#[test]
fn a_quote_reaches_the_other_person_and_follows_the_quoted_message() {
    let mut office = office(FEATURE_LIST_ROOMS | FEATURE_QUOTES | FEATURE_ACTIVITY);
    let room = office.room.clone();
    let plan = office.alice_posts("meet at nine");

    office.bob(Command::Quote { room: room.clone(), quoted: plan, text: "works for me @alice".into(), files: Vec::new() });
    let updates = poll_until(&mut office.alice, "Bob's quote", |update| matches!(update, Update::Quotes { quotes, .. } if !quotes.is_empty()));
    let reply = cursor_of(&updates, "works for me").unwrap();
    let quote = updates.iter().find_map(|update| quote_in(update, reply)).unwrap();
    assert_eq!(*quote, QuoteLine { of: plan, author: ALICE.into(), says: Quoted::Text("meet at nine".into()) });

    // Her Activity says that Bob quoted her, also among her mentions (T342c).
    office.alice(Command::ListActivity { filter: ActivityFilter::Mentions });
    poll_until(&mut office.alice, "the Activity row", |update| {
        matches!(update, Update::Activity { filter: ActivityFilter::Mentions, snapshot }
            if snapshot.items.iter().any(|item| item.target == reply && item.kind == ActivityKind::Quote { mentioned: true }))
    });

    // Alice corrects her message: the quote in Bob's app says so too.
    office.alice(Command::Edit { room: room.clone(), target: plan, text: "meet at ten".into() });
    poll_until(
        &mut office.bob,
        "the corrected quote",
        |update| matches!(quote_in(update, reply), Some(QuoteLine { says: Quoted::Edited(html), .. }) if html.contains("meet at ten")),
    );

    // Bob signs out and in again: his app hears about the quote again.
    assert!(office.bob.act(Action::SignOut).iter().any(|update| matches!(update, Update::SignedOut)));
    office.seen.lock().unwrap().person = ("sub-bob".into(), BOB.into());
    assert!(office.bob.act(Action::SignInExternal { email: BOB.into() }).is_empty());
    poll_until(&mut office.bob, "the quote after signing in again", |update| quote_in(update, reply).is_some());

    // Alice deletes it: nothing of it is left in the quote, and it cannot be quoted again.
    office.alice(Command::Delete { room: room.clone(), target: plan });
    let updates =
        poll_until(&mut office.bob, "the emptied quote", |update| matches!(quote_in(update, reply), Some(QuoteLine { says: Quoted::Gone, .. })));
    let quote = updates.iter().rev().find_map(|update| quote_in(update, reply)).unwrap();
    assert_eq!(*quote, QuoteLine { of: plan, author: String::new(), says: Quoted::Gone });
    office.bob(Command::Quote { room, quoted: plan, text: "again".into(), files: Vec::new() });
    poll_until(
        &mut office.bob,
        "the refusal",
        |update| matches!(update, Update::Failed(text) if text.contains("The message it quotes was deleted.")),
    );
    // The refusal did not cost Bob his connection.
    office.alice_posts("still there?");
}

#[test]
fn a_server_without_quote_replies_says_so() {
    let mut office = office(FEATURE_LIST_ROOMS);
    let room = office.room.clone();
    let plan = office.alice_posts("meet at nine");
    office.bob(Command::Quote { room, quoted: plan, text: "works for me".into(), files: Vec::new() });
    poll_until(
        &mut office.bob,
        "the refusal",
        |update| matches!(update, Update::Failed(text) if text.contains("This server does not offer quoting messages.")),
    );
    office.alice_posts("still there?");
}
