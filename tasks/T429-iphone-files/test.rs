//! T429 end to end: photos and files on a phone. A person picks files with the phone's own picker, and they go out with
//! the next message; a received file is handed back to the phone. Real parts: the network server with its file store and
//! the whole app stack (controller, worker, hardware-key store); the phone is a stand-in, and sign-in goes through the
//! test's provider and browser.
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
use crewcraft::loopback::parse_query;
use crewcraft::phone_files::{FileNews, PhoneFiles, safe_name};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::worker::{Browser, WorkerConfig};
use crewcraft_bootstrap::{Environment, ExternalEnrollment};
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_oidc::{Key, parse_jwks};
use crewcraft_proto::handshake::ServerSide;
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
const CODE: &str = "provider-code";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t429-{}-{}", std::process::id(), wall_ms()));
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
    works: AtomicBool,
    picks: Mutex<Vec<(bool, usize, PathBuf)>>,
    kept: Mutex<Vec<PathBuf>>,
    news: Mutex<VecDeque<FileNews>>,
}

impl PhoneFiles for TestPhone {
    fn folder(&self) -> PathBuf {
        self.folder.clone()
    }
    fn pick(&self, photos: bool, most: usize, into: &Path) -> io::Result<()> {
        if !self.works.load(Ordering::SeqCst) {
            return Err(io::Error::other("no picker"));
        }
        self.picks.lock().unwrap().push((photos, most, into.to_owned()));
        Ok(())
    }
    fn keep(&self, path: &Path) -> io::Result<()> {
        self.kept.lock().unwrap().push(path.to_owned());
        Ok(())
    }
    fn news(&self) -> Option<FileNews> {
        self.news.lock().unwrap().pop_front()
    }
}

impl TestPhone {
    fn says(&self, news: FileNews) {
        self.news.lock().unwrap().push_back(news);
    }

    /// The person picks `files` in the picker shown last, and `missed` more that cannot be read.
    fn picked(&self, files: &[(&str, &[u8])], missed: usize) -> Vec<PathBuf> {
        let into = self.picks.lock().unwrap().last().unwrap().2.clone();
        let copies: Vec<PathBuf> = files
            .iter()
            .map(|(name, bytes)| {
                let copy = into.join(name);
                fs::write(&copy, bytes).unwrap();
                copy
            })
            .collect();
        self.says(FileNews::Picked { files: copies.clone(), missed, over: 0 });
        copies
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
fn a_phone_sends_what_the_person_picks_and_hands_over_what_they_save() {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
    let mut state = LabInstallation::initialize(&scratch.0.join("server"), setup_time).unwrap();
    let root = state.issuer.root_certificate().to_vec();
    let code = EnrollmentCode::from_bytes([5; 20]);
    let invite = Invite { email: ALICE.into(), bootstrap_pub: code.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
    state.accounts.issue_invite(invite, setup_time).unwrap();
    let room = state.rooms.create_room(ALICE, "General").unwrap();

    let seen = Arc::new(Mutex::new(Seen { person: ("sub-alice".into(), ALICE.into()), ..Seen::default() }));
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let external = Arc::new(ExternalSignIn::new(Arc::new(FakeProvider { pair, rng, seen: seen.clone() }), None, true));
    let running = start(state, &Arc::new(AtomicU64::new(setup_time)), vec![[51; 20]], external);
    let address = running.address.to_string();
    let join: Join = Box::new(move |_link: &str| {
        let endpoint = ServerEndpoint::new(&address, SERVER_NAME, RootFingerprint::from_der(&root), &root).map_err(|error| format!("{error:?}"))?;
        Ok((endpoint, code.clone()))
    });

    // An earlier run was ended in the middle of an upload.
    let folder = scratch.0.join("copies");
    fs::create_dir_all(folder.join("1")).unwrap();
    fs::write(folder.join("1/left behind.jpeg"), b"old").unwrap();
    let phone = Arc::new(TestPhone {
        folder: folder.clone(),
        works: AtomicBool::new(true),
        picks: Mutex::default(),
        kept: Mutex::default(),
        news: Mutex::default(),
    });
    let given = Phone { keys: Arc::new(MemoryKeys::default()), browser: browser(&seen), files: Some(phone.clone()), sound: None };
    let (mut app, updates) = Controller::start_phone(Some(scratch.0.join("alice")), given, join, no_wake(), quick());
    assert!(updates.contains(&Update::PicksFiles));
    assert!(!folder.exists(), "copies are not kept from run to run");
    assert!(app.act(Action::EnrollExternal { link: Zeroizing::new("crewcraft://enroll (the test's join)".into()) }).is_empty());
    poll_until(&mut app, "enrollment", |update| matches!(update, Update::Enrolled { .. }));
    assert!(app.act(Action::SignInExternal { email: ALICE.into() }).is_empty());
    poll_until(&mut app, "sign-in", |update| matches!(update, Update::SignedIn { .. }));
    assert!(app.act(Action::Room(Command::Sync { room: room.clone() })).is_empty());

    // Two photos, and one the phone could not read. A second press while the picker is open does nothing.
    let pick = |photos, most| Action::PickFiles { room: room.clone(), photos, most };
    assert!(app.act(pick(true, 10)).is_empty() && app.waiting_for_files());
    assert!(app.act(pick(false, 10)).is_empty());
    assert_eq!(phone.picks.lock().unwrap().iter().map(|(photos, most, _)| (*photos, *most)).collect::<Vec<_>>(), [(true, 10)]);
    let photo: Vec<u8> = (0..700_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let copies = phone.picked(&[("beach.jpeg", &photo), ("dog.jpeg", b"a dog")], 1);
    let mut updates = poll_until(&mut app, "the first photo", |update| matches!(update, Update::Uploaded { .. }));
    if !updates.iter().any(|update| matches!(update, Update::Uploaded { file, .. } if file.name == "dog.jpeg")) {
        updates.extend(poll_until(&mut app, "the second photo", |update| matches!(update, Update::Uploaded { .. })));
    }
    assert!(updates.contains(&Update::Adding { room: room.clone(), files: 2 }));
    assert!(failed(&updates).iter().any(|text| text.contains("1 file could not be read")), "{updates:?}");
    let chips: Vec<_> = updates
        .iter()
        .filter_map(|update| match update {
            Update::Uploaded { file, .. } => Some(file.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(chips.iter().map(|chip| (chip.name.as_str(), chip.size)).collect::<Vec<_>>(), [("beach.jpeg", 700_000), ("dog.jpeg", 5)]);
    let deadline = Instant::now() + WAIT;
    while copies.iter().any(|copy| copy.exists()) {
        assert!(Instant::now() < deadline, "a copy stays after it was sent");
        thread::sleep(Duration::from_millis(10));
    }

    // Leaving the picker sends nothing, and the next one opens. A phone that cannot show one says so.
    assert!(app.act(pick(false, 8)).is_empty());
    phone.picked(&[], 0);
    assert_eq!(app.poll().iter().filter(|update| matches!(update, Update::Adding { .. } | Update::Failed(_))).count(), 0);
    assert!(!app.waiting_for_files());
    phone.works.store(false, Ordering::SeqCst);
    assert_eq!(failed(&app.act(pick(false, 8))).len(), 1);
    assert!(!app.waiting_for_files());

    // Two saved files are handed over one after the other, each with its own name and content. The phone may still read
    // the last one; each goes when the next thing happens.
    let files = chips.iter().map(|chip| chip.file).collect();
    assert!(app.act(Action::Room(Command::PostFiles { room: room.clone(), text: String::new(), files })).is_empty());
    for chip in &chips {
        let save = Command::Save { file: chip.file, size: chip.size, name: chip.name.clone(), to: None };
        assert!(app.act(Action::Room(save)).is_empty());
    }
    for (nth, content) in [photo.as_slice(), b"a dog"].into_iter().enumerate() {
        let deadline = Instant::now() + WAIT;
        while phone.kept.lock().unwrap().len() <= nth {
            assert!(Instant::now() < deadline, "file {nth} was not handed over");
            assert_eq!(failed(&app.poll()), Vec::<&str>::new());
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(100));
        app.poll();
        assert_eq!(phone.kept.lock().unwrap().len(), nth + 1, "one sheet at a time");
        let copy = phone.kept.lock().unwrap()[nth].clone();
        assert_eq!(copy.file_name().unwrap().to_str().unwrap(), chips[nth].name);
        assert_eq!(fs::read(&copy).unwrap(), content);
        phone.says(FileNews::Kept(if nth == 0 { Ok(Some("Kept".to_owned())) } else { Err("No room".to_owned()) }));
        let updates = app.poll();
        assert_eq!(updates.iter().any(|update| matches!(update, Update::Done(text) if text == "Kept")), nth == 0);
        assert_eq!(failed(&updates), ["No room"][..nth]);
        assert!(copy.exists() && phone.kept.lock().unwrap()[..nth].iter().all(|earlier| !earlier.exists()));
    }
    phone.works.store(true, Ordering::SeqCst);
    assert!(app.act(pick(true, 10)).is_empty());
    assert!(phone.kept.lock().unwrap().iter().all(|copy| !copy.exists()));
    drop(app);
    drop(running);
}

#[test]
fn a_name_from_someone_else_stays_one_file_in_the_folder() {
    for (name, safe) in
        [("../../secret", ".._.._secret"), ("a\\b/c.txt", "a_b_c.txt"), ("..", "file"), ("", "file"), (" \n", "_"), ("photo.jpeg", "photo.jpeg")]
    {
        assert_eq!(safe_name(name), safe);
    }
    let long = safe_name(&format!("{}.jpeg", "é".repeat(300)));
    assert!(long.len() <= 255 && long.ends_with("é.jpeg"));
}
