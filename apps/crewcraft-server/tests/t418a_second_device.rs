//! T418a: someone who is enrolled enrolls another device through the organization's provider, with a new invitation. The
//! new device and the earlier one both work; a provider account that only claims the person's address gets nothing.
//! Real parts: the network server and its account store, enrollment and sign-in through a provider that signs real
//! tokens, and the app's controller and worker, one per device.
//! Synthetic fixture provenance: CrewCraft's own T611i fixture.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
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
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_oidc::{Key, parse_jwks};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_server::external_signin::{ExternalSignIn, Provider};
use crewcraft_server::lab_bootstrap::bootstrap_handler_with;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_store::AccountStore;
use crewcraft_server_core::invites::Invite;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t418a-{}-{}", std::process::id(), wall_ms()));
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
    /// The running server's accounts, to issue an invitation the way its operator does.
    accounts: Arc<Mutex<AccountStore>>,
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
        protocol: ServerSide { min_version: 1, max_version: 1, features: 0, name: "external sign-in test server".into() },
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
    let (send, accounts) = mpsc::channel();
    let thread = thread::spawn(move || {
        server.serve(&shutdown, move |accounts, issuer| {
            send.send(accounts.clone()).unwrap();
            Ok(bootstrap_handler_with(accounts, issuer, environment, Some(enrollment)))
        })
    });
    Running { address, stop, thread: Some(thread), accounts: accounts.recv_timeout(WAIT).unwrap() }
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

/// The three devices' invitations, one after the other: a new invitation for a person replaces the earlier one.
fn code(device: u8) -> EnrollmentCode {
    EnrollmentCode::from_bytes([device; 20])
}

fn invitation(device: u8) -> Invite {
    Invite { email: ALICE.into(), bootstrap_pub: code(device).bootstrap_public_key(), expires_ms: wall_ms() + 600_000 }
}

fn enroll(app: &mut Controller) -> Vec<Update> {
    app.act(Action::EnrollExternal { link: Zeroizing::new("crewcraft://enroll (resolved by the test's join)".to_owned()) });
    poll_until(app, "the end of the enrollment", |update| matches!(update, Update::Enrolled { .. } | Update::Failed(_)))
}

fn sign_in(app: &mut Controller) {
    app.act(Action::SignInExternal { email: ALICE.into() });
    poll_until(app, "sign-in", |update| matches!(update, Update::SignedIn { .. }));
}

#[test]
fn a_person_enrolls_more_devices_and_all_of_them_work() {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
    let server_dir = scratch.0.join("server");
    let mut state = LabInstallation::initialize(&server_dir, setup_time).unwrap();
    let (pin, root_der) = (state.issuer.root_fingerprint(), state.issuer.root_certificate().to_vec());
    state.accounts.issue_invite(invitation(1), setup_time).unwrap();

    let seen = Arc::new(Mutex::new(Seen { person: ("sub-alice".into(), ALICE.into()), ..Seen::default() }));
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let provider = Arc::new(FakeProvider { pair, rng, seen: seen.clone() });
    let clock = Arc::new(AtomicU64::new(setup_time));
    let running = start(state, &clock, vec![[51; 20], [52; 20], [53; 20], [54; 20]], Arc::new(ExternalSignIn::new(provider, None, true)));

    // The app on one more device: a data folder and a key of its own.
    let device = |number: u8| {
        let (address, root_der) = (running.address.to_string(), root_der.clone());
        let join: Join = Box::new(move |_link: &str| {
            let endpoint =
                ServerEndpoint::new(&address, SERVER_NAME, RootFingerprint::from_der(&root_der), &root_der).map_err(|error| format!("{error:?}"))?;
            Ok((endpoint, code(number)))
        });
        let folder = scratch.0.join(format!("device-{number}"));
        let (mut app, _) = Controller::start_with_vault(Some(folder), MemoryVault::new().opener(), join, no_wake(), quick());
        app.set_browser(browser(&seen));
        app
    };
    let mut desktop = device(1);
    assert!(matches!(enroll(&mut desktop).last(), Some(Update::Enrolled { .. })));
    sign_in(&mut desktop);

    running.accounts.lock().unwrap().issue_invite(invitation(2), wall_ms()).unwrap();
    let mut phone = device(2);
    // Someone else at the provider, whose account there names Alice's address, has her invitation.
    seen.lock().unwrap().person.0 = "sub-mallory".into();
    let updates = enroll(&mut phone);
    assert!(matches!(updates.last(), Some(Update::Failed(_))), "{updates:?}");
    {
        let accounts = running.accounts.lock().unwrap();
        assert_eq!(accounts.person_for_external(ISSUER, "sub-mallory"), None);
        assert!(accounts.is_invite_pending(&code(2).bootstrap_public_key(), wall_ms()), "Alice can still use her invitation");
    }
    // A little later: one address may only make a few enrollment calls at a time.
    clock.fetch_add(60_000, Ordering::SeqCst);
    seen.lock().unwrap().person.0 = "sub-alice".into();
    let updates = enroll(&mut phone);
    assert!(matches!(updates.last(), Some(Update::Enrolled { .. })), "{updates:?}");
    sign_in(&mut phone);

    // A third one, and the first still signs in.
    running.accounts.lock().unwrap().issue_invite(invitation(3), wall_ms()).unwrap();
    clock.fetch_add(60_000, Ordering::SeqCst);
    let mut tablet = device(3);
    let updates = enroll(&mut tablet);
    assert!(matches!(updates.last(), Some(Update::Enrolled { .. })), "{updates:?}");
    desktop.act(Action::SignOut);
    sign_in(&mut desktop);

    // One person, bound to one provider identity, with three devices, also after a restart of the server.
    drop((desktop, phone, tablet));
    drop(running);
    let state = LabInstallation::open(&server_dir, pin, wall_ms()).unwrap();
    assert_eq!(state.accounts.person_for_external(ISSUER, "sub-alice"), Some(ALICE));
    let devices = state.accounts.devices_of(ALICE);
    assert_eq!(devices.iter().filter(|device| !device.revoked).count(), 3);
}
