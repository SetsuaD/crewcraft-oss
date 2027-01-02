//! T469 in the app: the window is told of the person's devices, the one signed out from another says so, and a server
//! without the feature offers none. Real parts: the network server and the whole desktop-app stack for each device; sign-in
//! goes through the test's provider and browser.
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
use crewcraft_client_core::devices::{EndDevice, OwnDevice};
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_enroll::{EnrollmentCode, InvitationLink, SignInWay};
use crewcraft_oidc::{Key, parse_jwks};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_MORE};
use crewcraft_server::external_signin::{ExternalSignIn, Provider};
use crewcraft_server::lab_bootstrap::bootstrap_handler_with;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_store::AccountStore;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t469-e2e-{}-{}-{made}", std::process::id(), wall_ms()));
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
fn start(state: LabInstallation, features: u32, clock: &Arc<AtomicU64>, secrets: Vec<[u8; 20]>, external: Arc<ExternalSignIn>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "own devices test server".into() },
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

fn config(poll_interval: Duration) -> WorkerConfig {
    WorkerConfig { poll_interval, first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(400) }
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

fn code(device: u8) -> EnrollmentCode {
    EnrollmentCode::from_bytes([device; 20])
}

fn invitation(device: u8) -> Invite {
    Invite { email: ALICE.into(), bootstrap_pub: code(device).bootstrap_public_key(), expires_ms: wall_ms() + 600_000 }
}

/// Alice and two devices signed in to a server that offers `features`.
struct Office {
    desk: Controller,
    phone: Controller,
    /// Whether each was offered the list before `SignedIn`.
    told: Vec<Option<bool>>,
    _running: Running,
    _scratch: Scratch,
}

fn office(features: u32) -> Office {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
    let mut state = LabInstallation::initialize(&scratch.0.join("server"), setup_time).unwrap();
    let root_der = state.issuer.root_certificate().to_vec();
    state.rooms.create_room(ALICE, "General").unwrap();
    let seen = Arc::new(Mutex::new(Seen { person: ("sub-alice".into(), ALICE.into()), ..Seen::default() }));
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let provider = Arc::new(FakeProvider { pair, rng, seen: seen.clone() });
    let clock = Arc::new(AtomicU64::new(setup_time));
    let running = start(state, features, &clock, vec![[51; 20], [52; 20]], Arc::new(ExternalSignIn::new(provider, None, true)));
    let mut told = Vec::new();
    let mut device = |number: u8, poll: Duration| {
        running.accounts.lock().unwrap().issue_invite(invitation(number), wall_ms()).unwrap();
        let (address, root_der) = (running.address.to_string(), root_der.clone());
        let join: Join = Box::new(move |_link: &str| {
            let endpoint =
                ServerEndpoint::new(&address, SERVER_NAME, RootFingerprint::from_der(&root_der), &root_der).map_err(|error| format!("{error:?}"))?;
            Ok((endpoint, code(number)))
        });
        let folder = scratch.0.join(format!("device-{number}"));
        let (mut app, _) = Controller::start_with_vault(Some(folder), MemoryVault::new().opener(), join, no_wake(), config(poll));
        app.set_browser(browser(&seen));
        app.act(Action::EnrollExternal { link: Zeroizing::new("crewcraft://enroll (resolved by the test's join)".to_owned()) });
        poll_until(&mut app, "the enrollment", |update| matches!(update, Update::Enrolled { .. }));
        app.act(Action::SignInExternal { email: ALICE.into() });
        let updates = poll_until(&mut app, "sign-in", |update| matches!(update, Update::SignedIn { .. }));
        told.push(updates.iter().find_map(|update| match update {
            Update::OwnDevicesOffered(offered) => Some(*offered),
            _ => None,
        }));
        app
    };
    let mut desk = device(1, Duration::from_millis(50));
    let phone = device(2, Duration::from_millis(50));
    // Their first device is asked again now that there is another (task T630).
    poll_until(&mut desk, "the sign-in form", |update| matches!(update, Update::SignedOut));
    desk.act(Action::SignInExternal { email: ALICE.into() });
    poll_until(&mut desk, "sign-in", |update| matches!(update, Update::SignedIn { .. }));
    Office { desk, phone, told, _running: running, _scratch: scratch }
}

fn ask(app: &mut Controller, command: Command) {
    assert!(app.act(Action::Room(command)).is_empty());
}

/// The next list `app` is told.
#[track_caller]
fn list(app: &mut Controller) -> Vec<OwnDevice> {
    let updates = poll_until(app, "the devices", |update| matches!(update, Update::OwnDevices(_)));
    updates.into_iter().rev().find_map(|update| if let Update::OwnDevices(devices) = update { Some(devices) } else { None }).unwrap()
}

#[test]
fn the_app_lists_devices_and_the_one_signed_out_from_another_asks_to_sign_in() {
    let Office { mut desk, mut phone, told, _running, _scratch } = office(FEATURE_LIST_ROOMS | FEATURE_MORE);
    assert_eq!(told, [Some(true), Some(true)]);
    ask(&mut desk, Command::ListDevices);
    let devices = list(&mut desk);
    assert_eq!(devices.iter().map(|device| (device.this, device.signed_in)).collect::<Vec<_>>(), [(true, true), (false, true)]);
    let (this, other) = (devices[0].number, devices[1].number);

    ask(&mut desk, Command::EndDevice { end: EndDevice::SignOut(other) });
    assert!(!list(&mut desk)[1].signed_in);
    poll_until(&mut phone, "the sign-in form", |update| matches!(update, Update::SignedOut));

    // A change that cannot be made says why, and what there is.
    ask(&mut desk, Command::EndDevice { end: EndDevice::Remove(this) });
    poll_until(&mut desk, "the refusal", |update| matches!(update, Update::OwnDevicesFailed(why) if why.contains("you are using")));
    ask(&mut desk, Command::EndDevice { end: EndDevice::Remove(other) });
    assert_eq!(list(&mut desk).last().map(|device| device.number), Some(this));
}

#[test]
fn whom_the_organization_signs_in_gets_a_link_for_another_device_without_a_code() {
    let Office { mut desk, _running, _scratch, .. } = office(FEATURE_LIST_ROOMS | FEATURE_MORE);
    ask(&mut desk, Command::InviteDevice { code: None });
    let updates = poll_until(&mut desk, "the link", |update| matches!(update, Update::DeviceInvited(_)));
    let Some(Update::DeviceInvited(Ok(invited))) = updates.into_iter().next_back() else { panic!("no link") };
    let link = InvitationLink::parse(&invited.link).unwrap();
    assert_eq!(link.signin(), Some(SignInWay::Organization));
    assert_eq!(link.server_name(), SERVER_NAME);
}

#[test]
fn a_server_without_the_feature_offers_none() {
    assert_eq!(office(FEATURE_LIST_ROOMS).told, [Some(false), Some(false)]);
}
