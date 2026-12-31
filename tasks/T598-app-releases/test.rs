//! T598: the server hands out a new version of the desktop app itself. Its operator puts a signed release there with one
//! command; a signed-in app learns of it at once and gets the manifest, its signature and its package in parts, and what
//! arrives checks out against the key. A release that does not check out is not kept.
//! Real parts: the network server with its data directory, TLS with the device's own key, sign-in, the client session and
//! the release signature. Synthetic fixture provenance: CrewCraft's own T413a fixture; the packages are made-up bytes and
//! the release key is a test key. This includes real Argon2, certificate issuance and network setup, so the case may exceed
//! one second (testing standard F5).
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::app_update::{Offer, PackagePart, Piece};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_APP_UPDATE, FEATURE_LIST_ROOMS, FEATURE_MORE, MAX_CHUNK};
use crewcraft_server::app_packages::{Added, FOLDER, add};
use crewcraft_server::app_releases::{APPS_FILE, AppReleases};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_update::ed25519::ReleaseKeys;
use crewcraft_update::{Kind, open_release, verify_artifact};
use ed25519_dalek::{Signer, SigningKey};
use rcgen::{CertificateParams, KeyPair};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic room settings password";
const ALICE: &str = "alice@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// The server's time: what the test set it to.
fn clock_now(clock: &AtomicU64) -> u64 {
    clock.load(Ordering::SeqCst)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("crewcraft-t598-{}-{nonce}", std::process::id()));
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
        self.clock.fetch_add(milliseconds, Ordering::SeqCst);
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

fn start(state: LabInstallation, apps: AppReleases, clock: &Arc<AtomicU64>, features: u32) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "app update test".into() },
    };
    let clock = clock.clone();
    let server_clock = clock.clone();
    // The server's own certificate starts when it is bound, and clients check it by the real clock.
    let set = clock.swap(wall_ms(), Ordering::SeqCst);
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap().with_apps(apps);
    let address = server.local_addr().unwrap();
    clock.store(set, Ordering::SeqCst);
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::new() };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
    Running { address, clock, stop, thread: Some(thread) }
}

struct Person {
    email: &'static str,
    secret: [u8; 20],
}

impl Person {
    fn totp(&self) -> Totp {
        Totp::with_defaults(self.secret.to_vec()).unwrap()
    }

    fn code_at(&self, now_ms: u64) -> String {
        self.totp().generate(now_ms / 1000)
    }
}

/// An enrolled device: its key, and the certificate it holds with its issuer's.
struct Device {
    key: KeyPair,
    leaf: Vec<u8>,
    issuer: Vec<u8>,
}

impl Device {
    /// This device's TLS identity.
    fn identity(&self, root_der: &[u8]) -> Arc<dyn ResolvesClientCert> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(root_der.to_vec())).unwrap();
        let chain = vec![CertificateDer::from(self.leaf.clone()), CertificateDer::from(self.issuer.clone())];
        let identity = (chain, PrivatePkcs8KeyDer::from(self.key.serialize_der()).into());
        client_config(roots, Some(identity)).unwrap().client_auth_cert_resolver.clone()
    }
}

struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    room: String,
    clock: Arc<AtomicU64>,
    person: Person,
    device: Device,
}

impl Fixture {
    /// A server where Alice's device is registered, not running yet.
    fn new() -> Self {
        let directory = Scratch::new();
        let now = wall_ms();
        let state = LabInstallation::initialize(&directory.0.join("server"), now).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let LabInstallation { ownership, issuer, mut accounts, mut rooms } = state;
        let (root_der, mut authority) = issuer.into_parts();
        let person = Person { email: ALICE, secret: [17; 20] };
        let phc = crewcraft_accounts::password::hash(PASSWORD).unwrap();
        let invitation = [1; 32];
        accounts.issue_invite(Invite { email: ALICE.into(), bootstrap_pub: invitation, expires_ms: now + 600_000 }, now).unwrap();
        let (email, device_id) = accounts.preview_activation(&invitation, now).unwrap();
        let key = KeyPair::generate().unwrap();
        let request = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
        let mut issued = authority.issue_device(request.der(), &Claims { person: &email, device_id }, now).unwrap();
        let counter = person.totp().verify(&person.code_at(now), now / 1000, 0, None).unwrap();
        let activation = Activation {
            bootstrap_pub: invitation,
            device_name: "Laptop",
            certificate: &issued.certificate,
            spki_sha256: issued.key_id,
            counter,
            first_device: Some(FirstDevice { password_phc: Some(&phc), totp_secret: &person.secret }),
            expected_device_id: Some(device_id),
        };
        accounts.activate(activation, now).unwrap();
        let device = Device { key, leaf: issued.certificate, issuer: issued.chain.swap_remove(1) };
        let room = rooms.create_room(ALICE, "Project").unwrap();
        drop((authority, accounts, rooms, ownership));
        Self { directory, fingerprint, root_der, room, clock: Arc::new(AtomicU64::new(wall_ms())), person, device }
    }

    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    fn run(&self, features: u32) -> Running {
        let state = LabInstallation::open(&self.data(), self.fingerprint, wall_ms()).unwrap();
        start(state, AppReleases::open(&self.data()).unwrap(), &self.clock, features)
    }

    fn sign_in(&self, running: &Running) -> SignedInSession {
        running.advance(STEP_MS);
        let code = self.person.code_at(clock_now(&running.clock));
        let credentials = Credentials::new(self.person.email, PASSWORD, &code).unwrap();
        let fingerprint = RootFingerprint::from_der(&self.root_der);
        let endpoint = ServerEndpoint::new(&running.address.to_string(), "localhost", fingerprint, &self.root_der).unwrap();
        endpoint.sign_in(self.device.identity(&self.root_der), &credentials).unwrap()
    }
}

const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_APP_UPDATE | FEATURE_MORE;

fn release_key() -> SigningKey {
    SigningKey::from_bytes(&[42; 32])
}

fn keys() -> ReleaseKeys {
    ReleaseKeys::new(&[release_key().verifying_key().to_bytes()]).unwrap()
}

/// More than two parts, no two of them alike.
fn package(of: &str) -> Vec<u8> {
    (0..MAX_CHUNK * 2 + 7).map(|at| (at / 251) as u8 ^ at as u8).chain(of.bytes()).collect()
}

/// A signed release with packages for Windows and Linux in a folder of its own.
fn release(version: &str, oldest: &str) -> Scratch {
    let folder = Scratch::new();
    let mut text = format!(
        "[release]\nproduct = \"crewcraft\"\nversion = \"{version}\"\nchannel = \"beta\"\npublished = \"2026-12-31\"\nmin-client = \"{oldest}\"\n"
    );
    for (platform, file) in [("windows-x64", "crewcraft.msi"), ("linux-x64", "crewcraft.AppImage")] {
        let bytes = package(platform);
        let hash: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        text.push_str(&format!(
            "\n[artifact.{platform}]\nkind = \"desktop\"\nplatform = \"{platform}\"\nfile = \"{file}\"\nsize = {}\nsha256 = \"{hash}\"\n",
            bytes.len()
        ));
        fs::write(folder.0.join(file), bytes).unwrap();
    }
    sign(&folder, &text, &release_key());
    folder
}

fn sign(folder: &Scratch, text: &str, key: &SigningKey) {
    fs::write(folder.0.join("crewcraft.release.toml"), text).unwrap();
    fs::write(folder.0.join("crewcraft.release.toml.sig"), key.sign(text.as_bytes()).to_bytes()).unwrap();
}

fn all_of(session: &mut SignedInSession, piece: Piece, platform: &str, version: &str) -> Vec<u8> {
    let mut all = Vec::new();
    loop {
        let (platform, version, offset) = (platform.to_owned(), version.to_owned(), all.len() as u64);
        let part = session.app_part(PackagePart { piece, platform, version, offset, length: MAX_CHUNK as u32 }).unwrap();
        if part.is_empty() {
            return all;
        }
        all.extend(part);
    }
}

fn told(session: &mut SignedInSession, platform: &str, version: &str) -> Option<(String, bool)> {
    session.app_update(platform, version).unwrap().map(|Offer { newest, required, .. }| (newest, required))
}

#[test]
fn an_app_gets_the_version_the_server_was_given_while_it_runs() {
    let fixture = Fixture::new();
    let running = fixture.run(FEATURES);
    let mut alice = fixture.sign_in(&running);
    assert!(alice.app_packages_offered());
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), None);

    let added = add(&fixture.data(), &release("2026.12.9", "2026.12.2").0, &keys()).unwrap();
    assert_eq!((added.platforms.len(), added.missing.len()), (2, 0));
    add(&fixture.data(), &release("2026.12.10", "2026.12.3").0, &keys()).unwrap();
    // The newest by number, for the systems it has a package for; below what it still accepts the app must have it.
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), Some(("2026.12.10".into(), true)));
    assert_eq!(told(&mut alice, "linux", "2026.12.3"), Some(("2026.12.10".into(), false)));
    for (platform, version) in [("windows", "2026.12.10"), ("macos", "2026.12.1"), ("android", "2026.12.1"), ("win", "2026.12.1")] {
        assert_eq!(told(&mut alice, platform, version), None, "{platform} {version}");
    }

    let manifest = all_of(&mut alice, Piece::Manifest, "windows-x64", "2026.12.10");
    let signature = all_of(&mut alice, Piece::Signature, "windows-x64", "2026.12.10");
    let opened = open_release(&manifest, &signature, &keys()).unwrap();
    for platform in ["windows-x64", "linux-x64"] {
        let bytes = all_of(&mut alice, Piece::Package, platform, "2026.12.10");
        verify_artifact(opened.artifact(Kind::Desktop, platform).unwrap(), &bytes).unwrap();
    }
    // What there is not is refused, and the session goes on.
    for (piece, platform, version) in [
        (Piece::Package, "macos-universal", "2026.12.10"),
        (Piece::Manifest, "windows-x64", "2026.12.11"),
        (Piece::Manifest, "windows-x64", "../server.conf"),
        (Piece::Signature, "windows-x64", ".."),
    ] {
        let part = PackagePart { piece, platform: platform.into(), version: version.into(), offset: 0, length: 9 };
        assert!(alice.app_part(part).is_err(), "{piece:?} {platform} {version}");
    }

    // What the operator says about a system counts in place of the newest release, and taking a release away holds it back.
    fs::write(fixture.data().join(APPS_FILE), "[windows]\nnewest = \"2026.12.9\"\n").unwrap();
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), Some(("2026.12.9".into(), false)));
    fs::remove_dir_all(fixture.data().join(FOLDER).join("2026.12.10")).unwrap();
    assert_eq!(told(&mut alice, "linux", "2026.12.1"), Some(("2026.12.9".into(), true)));
    // A release counts for the systems whose package the server has.
    fs::remove_file(fixture.data().join(FOLDER).join("2026.12.9/crewcraft.AppImage")).unwrap();
    assert_eq!(told(&mut alice, "linux", "2026.12.1"), None);
    alice.post(&fixture.room, "still here").unwrap();
    drop(alice);
    running.stop();
}

/// What `add` says of the folder `from`, and that it keeps nothing.
#[track_caller]
fn refused(from: &Scratch) -> String {
    let data = Scratch::new();
    let error = add(&data.0, &from.0, &keys()).unwrap_err().to_string();
    let kept = fs::read_dir(data.0.join(FOLDER)).map_or(0, |entries| entries.count());
    assert_eq!(kept, 0, "{error}");
    error
}

#[test]
fn a_release_that_does_not_check_out_is_not_kept() {
    let good = || release("2026.12.9", "2026.12.2");
    let text = fs::read_to_string(good().0.join("crewcraft.release.toml")).unwrap();

    // Signed by somebody else, or changed after it was signed.
    let folder = good();
    sign(&folder, &text, &SigningKey::from_bytes(&[43; 32]));
    refused(&folder);
    let folder = good();
    fs::write(folder.0.join("crewcraft.release.toml"), text.replace("2026.12.9", "2026.12.8")).unwrap();
    refused(&folder);
    // A package that is not the one that was signed: the other package is not kept either.
    for changed in ["crewcraft.AppImage", "crewcraft.msi"] {
        let folder = good();
        let mut bytes = fs::read(folder.0.join(changed)).unwrap();
        bytes[MAX_CHUNK] ^= 1;
        fs::write(folder.0.join(changed), bytes).unwrap();
        assert!(refused(&folder).contains(changed));
    }
    // Something else that the same key signed.
    let folder = good();
    sign(&folder, &text.replace("\"crewcraft\"", "\"another\""), &release_key());
    refused(&folder);
    // Two releases in one folder, and none.
    let folder = good();
    fs::write(folder.0.join("other.release.toml"), &text).unwrap();
    refused(&folder);
    refused(&Scratch::new());

    // A package that is not there is said, and one there is enough. The same version is not taken twice.
    let (data, folder) = (Scratch::new(), good());
    fs::remove_file(folder.0.join("crewcraft.msi")).unwrap();
    let Added { platforms, missing, .. } = add(&data.0, &folder.0, &keys()).unwrap();
    assert_eq!((platforms, missing), (vec!["linux-x64".to_owned()], vec!["windows-x64".to_owned()]));
    assert!(add(&data.0, &good().0, &keys()).unwrap_err().to_string().contains("already"));
    fs::remove_dir_all(data.0.join(FOLDER)).unwrap();
    fs::remove_file(folder.0.join("crewcraft.AppImage")).unwrap();
    refused(&folder);
}
