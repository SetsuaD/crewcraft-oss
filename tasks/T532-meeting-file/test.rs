//! T532 end to end: a meeting becomes a calendar file: on a phone it is handed to the person, on a computer it is written to
//! a new file that CrewCraft offers to open, for it wrote it itself. Real parts: the network server and the whole app stack;
//! the phone is a stand-in, and sign-in goes through the test's provider and browser.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use crewcraft::app::{Controller, Join, Phone, Wake};
use crewcraft::hardware_key::MemoryKeys;
use crewcraft::key_vault::MemoryVault;
use crewcraft::loopback::parse_query;
use crewcraft::phone_files::{FileNews, PhoneFiles};
use crewcraft::saved_file::{View, view};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::worker::{Browser, WorkerConfig};
use crewcraft_bootstrap::{Environment, ExternalEnrollment};
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_oidc::{Key, parse_jwks};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::meeting::{Audience, Meeting, MeetingState};
use crewcraft_proto::request::{FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_SEARCH};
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
const BOB: &str = "bob@example.org";
const CODE: &str = "provider-code";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t532-{}-{}", std::process::id(), wall_ms()));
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
            features: FEATURE_LIST_ROOMS | FEATURE_SEARCH | FEATURE_FILES,
            name: "files test server".into(),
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

/// A phone whose person does what the test says: `news` is what its picker or sheet reports next.
struct TestPhone {
    folder: PathBuf,
    kept: Mutex<Vec<PathBuf>>,
}

impl PhoneFiles for TestPhone {
    fn folder(&self) -> PathBuf {
        self.folder.clone()
    }
    fn pick(&self, _: bool, _: usize, _: &Path) -> io::Result<()> {
        Err(io::Error::other("no picker"))
    }
    fn keep(&self, path: &Path) -> io::Result<()> {
        self.kept.lock().unwrap().push(path.to_owned());
        Ok(())
    }
    fn news(&self) -> Option<FileNews> {
        None
    }
}

fn failed(updates: &[Update]) -> Vec<&str> {
    updates
        .iter()
        .filter_map(|update| match update {
            Update::Failed(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_meeting_becomes_a_file_for_the_persons_own_calendar() {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
    let mut state = LabInstallation::initialize(&scratch.0.join("server"), setup_time).unwrap();
    let root = state.issuer.root_certificate().to_vec();
    let codes = [EnrollmentCode::from_bytes([5; 20]), EnrollmentCode::from_bytes([6; 20])];
    for (email, code) in [ALICE, BOB].iter().zip(&codes) {
        let invite = Invite { email: (*email).into(), bootstrap_pub: code.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
        state.accounts.issue_invite(invite, setup_time).unwrap();
    }
    let seen = Arc::new(Mutex::new(Seen { person: ("sub-alice".into(), ALICE.into()), ..Seen::default() }));
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let external = Arc::new(ExternalSignIn::new(Arc::new(FakeProvider { pair, rng, seen: seen.clone() }), None, true));
    let running = start(state, &Arc::new(AtomicU64::new(setup_time)), vec![[51; 20], [53; 20]], external);
    let join_for = |code: &EnrollmentCode| -> Join {
        let (address, root, code) = (running.address.to_string(), root.clone(), code.clone());
        Box::new(move |_link: &str| {
            let endpoint =
                ServerEndpoint::new(&address, SERVER_NAME, RootFingerprint::from_der(&root), &root).map_err(|error| format!("{error:?}"))?;
            Ok((endpoint, code.clone()))
        })
    };
    let sign_in = |app: &mut Controller, email: &str| {
        assert!(app.act(Action::EnrollExternal { link: Zeroizing::new("crewcraft://enroll (the test's join)".into()) }).is_empty());
        poll_until(app, "enrollment", |update| matches!(update, Update::Enrolled { .. }));
        assert!(app.act(Action::SignInExternal { email: email.into() }).is_empty());
        poll_until(app, "sign-in", |update| matches!(update, Update::SignedIn { .. }));
    };
    let meeting = Meeting {
        id: 7,
        room: "general".into(),
        version: 2,
        owner: BOB.into(),
        audience: Audience::Staff,
        start_ms: 1_800_025_200_000,
        duration: 45,
        title: "Budget: 2027".into(),
        agenda: String::new(),
        state: MeetingState::Scheduled,
    };
    let file = |to| Action::Room(Command::MeetingFile { meeting: meeting.clone(), place: "General".into(), to });

    // A phone: under a name of its own, to the phone's own way of keeping a file.
    let phone = Arc::new(TestPhone { folder: scratch.0.join("copies"), kept: Mutex::default() });
    let given = Phone { keys: Arc::new(MemoryKeys::default()), browser: browser(&seen), files: Some(phone.clone()), sound: None };
    let (mut app, _) = Controller::start_phone(Some(scratch.0.join("alice")), given, join_for(&codes[0]), no_wake(), quick());
    sign_in(&mut app, ALICE);
    assert!(app.act(file(None)).is_empty());
    let deadline = Instant::now() + WAIT;
    while phone.kept.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the file was not handed over");
        assert_eq!(failed(&app.poll()), Vec::<&str>::new());
        thread::sleep(Duration::from_millis(10));
    }
    let copy = phone.kept.lock().unwrap()[0].clone();
    assert_eq!(copy.file_name().unwrap().to_str().unwrap(), "Meeting Budget_ 2027.ics");
    let text = fs::read_to_string(&copy).unwrap();
    assert!(text.contains(&format!("UID:meeting-7@{SERVER_NAME}\r\n")) && text.contains("LOCATION:CrewCraft\\, General\r\n"), "{text}");
    drop(app);

    // A computer: to a new file, which can be opened though a file of this kind from somebody else cannot.
    seen.lock().unwrap().person = ("sub-bob".into(), BOB.into());
    let vault = MemoryVault::new();
    let (mut app, _) = Controller::start_with_vault(Some(scratch.0.join("bob")), vault.opener(), join_for(&codes[1]), no_wake(), quick());
    app.set_browser(browser(&seen));
    let viewed = Arc::new(Mutex::new(Vec::new()));
    let views = viewed.clone();
    app.set_viewer(Arc::new(move |path, view| {
        views.lock().unwrap().push((path.to_owned(), view));
        Ok(())
    }));
    sign_in(&mut app, BOB);
    let to = scratch.0.join("budget.ics");
    assert!(app.act(file(Some(to.clone()))).is_empty());
    let updates = poll_until(&mut app, "the file", |update| matches!(update, Update::FileSaved { .. }));
    assert!(updates.contains(&Update::FileSaved { name: "budget.ics".into(), opens: true }), "{updates:?}");
    assert!(app.act(Action::OpenSaved).is_empty() && app.act(Action::ShowSaved).is_empty());
    assert_eq!(*viewed.lock().unwrap(), [(to.clone(), View::OpenOwn), (to.clone(), View::Folder)]);
    assert_eq!(view(&to, View::Open).unwrap_err().kind(), io::ErrorKind::InvalidInput);

    // What is there is never written over.
    fs::write(&to, "mine").unwrap();
    assert!(app.act(file(Some(to.clone()))).is_empty());
    let updates = poll_until(&mut app, "the refusal", |update| matches!(update, Update::Failed(_)));
    assert!(failed(&updates).iter().any(|why| why.contains("could not read or write")), "{updates:?}");
    assert_eq!(fs::read_to_string(&to).unwrap(), "mine");
}
