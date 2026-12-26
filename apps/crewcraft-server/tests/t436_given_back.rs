//! T436 end to end: the text of a message that was not sent comes back to the window, with the room or the thread it was
//! written for: a reply the server refuses, and a message sent after the server has gone. Real parts: the network server
//! and the whole desktop-app stack; sign-in goes through the test's provider and browser.
//! Synthetic fixture provenance: CrewCraft's own T340b fixture.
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
use crewcraft::app::{Controller, Join, Wake, given_back};
use crewcraft::key_vault::MemoryVault;
use crewcraft::loopback::parse_query;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::worker::{Browser, Event, Problem, WorkerConfig};
use crewcraft_bootstrap::{Environment, ExternalEnrollment};
use crewcraft_client_core::room_view::Shown;
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_oidc::{Key, parse_jwks};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_SEARCH, FEATURE_THREADS};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t340b-e2e-{}-{}", std::process::id(), wall_ms()));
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

/// Serve `state` with sign-in and enrollment through `external`.
fn start(state: LabInstallation, clock: &Arc<AtomicU64>, secrets: Vec<[u8; 20]>, external: Arc<ExternalSignIn>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide {
            min_version: 1,
            max_version: 1,
            features: FEATURE_LIST_ROOMS | FEATURE_SEARCH | FEATURE_FILES | FEATURE_THREADS,
            name: "threads test server".into(),
        },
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

#[test]
fn text_that_was_not_sent_comes_back() {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
    let server_dir = scratch.0.join("server");
    let mut state = LabInstallation::initialize(&server_dir, setup_time).unwrap();
    let root_der = state.issuer.root_certificate().to_vec();
    let code = EnrollmentCode::from_bytes([5; 20]);
    let invite = Invite { email: ALICE.into(), bootstrap_pub: code.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
    state.accounts.issue_invite(invite, setup_time).unwrap();
    let room = state.rooms.create_room(ALICE, "General").unwrap();

    let seen = Arc::new(Mutex::new(Seen::default()));
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let provider = Arc::new(FakeProvider { pair, rng, seen: seen.clone() });
    let external = Arc::new(ExternalSignIn::new(provider, None, true));
    let clock = Arc::new(AtomicU64::new(setup_time));
    let running = start(state, &clock, vec![[51; 20]], external);
    let address = running.address.to_string();
    let join: Join = Box::new(move |_link: &str| {
        let endpoint =
            ServerEndpoint::new(&address, SERVER_NAME, RootFingerprint::from_der(&root_der), &root_der).map_err(|error| format!("{error:?}"))?;
        Ok((endpoint, code.clone()))
    });
    let mut alice = signed_in(scratch.0.join("alice"), join, &seen, ALICE, "sub-alice", &MemoryVault::new());
    assert!(alice.act(Action::Room(Command::Sync { room: room.clone() })).is_empty());
    assert!(alice.act(Action::Room(Command::Post { room: room.clone(), text: "the plan".into() })).is_empty());
    let updates = poll_until(&mut alice, "the plan", |update| cursor_of(std::slice::from_ref(update), "the plan").is_some());
    let plan = cursor_of(&updates, "the plan").unwrap();

    // The server has no message to answer there: the reply comes back for that thread, after the reason.
    let nowhere = plan + 1000;
    assert!(alice.act(Action::Room(Command::Reply { room: room.clone(), parent: nowhere, text: "works for me".into() })).is_empty());
    let updates = poll_until(&mut alice, "the refused reply", |update| matches!(update, Update::GivenBack { .. }));
    let back = Update::GivenBack { room: room.clone(), parent: Some(nowhere), text: "works for me".into(), may_have_arrived: false };
    assert!(updates.contains(&back), "{updates:?}");
    let why = updates.iter().find_map(|update| if let Update::Failed(why) = update { Some(why.as_str()) } else { None });
    assert!(why.is_some_and(|why| why.starts_with("A message to general was not sent")), "{why:?}");

    // So does the new wording of a message the server does not have (task T437).
    assert!(alice.act(Action::Room(Command::Edit { room: room.clone(), target: nowhere, text: "a better plan".into() })).is_empty());
    let updates = poll_until(&mut alice, "the refused edit", |update| matches!(update, Update::EditGivenBack { .. }));
    let back = Update::EditGivenBack { room: room.clone(), target: nowhere, text: "a better plan".into(), may_have_arrived: false };
    assert!(updates.contains(&back) && updates.iter().any(|update| matches!(update, Update::Failed(_))), "{updates:?}");

    // The server goes away. Whether the app has noticed by now decides if the message may have arrived.
    drop(running);
    assert!(alice.act(Action::Room(Command::Post { room: room.clone(), text: "half a thought".into() })).is_empty());
    let updates = poll_until(&mut alice, "the lost message", |update| matches!(update, Update::GivenBack { .. }));
    let given = updates.iter().find_map(|update| match update {
        Update::GivenBack { room, parent, text, .. } => Some((room.as_str(), *parent, text.as_str())),
        _ => None,
    });
    assert_eq!(given, Some((room.as_str(), None, "half a thought")));
}

#[test]
fn only_a_lost_connection_leaves_it_open_whether_the_message_arrived() {
    let failed = |text: &str, problem| given_back(&Event::PostFailed { room: "general".into(), text: text.into(), problem });
    let may = |update| matches!(update, Some(Update::GivenBack { may_have_arrived: true, .. }));
    assert!(may(failed("hello", Problem::Lost(io::ErrorKind::ConnectionReset))));
    assert!(!may(failed("hello", Problem::NotSignedIn)));
    assert_eq!(failed("", Problem::NotSignedIn), None, "files sent without words: there is no text to give back");
    assert_eq!(failed("hello", Problem::NotInRoom), None, "the window already keeps that text in its own way");
}
