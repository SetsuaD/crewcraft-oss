//! T599: the app gets its newer version from its server by itself, checks it with the release keys it trusts, and offers to
//! install it once all of it is there. What does not check out is never offered, and nothing of it stays.
//! Real parts: the network server with a signed release, TLS with the enrolled device's own key, sign-in, the app's
//! controller and connection worker, and the window's state (drawn in `crates/desktop-ui/tests/t599_update_ready_window.rs`;
//! the installation itself is in `apps/crewcraft/tests/t599_install.rs`).
//! Synthetic fixture provenance: CrewCraft's own T413b fixture; the packages are made-up bytes and the release keys test keys.
//! This includes real Argon2, certificate issuance and network setup, so the case may exceed one second (testing standard F5).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::app::{Controller, PLAIN_RECORD_SETTING};
use crewcraft::app_install::Updater;
use crewcraft::app_package::{FOLDER, Package, Place};
use crewcraft::device::StoredDevice;
use crewcraft::device_store::DeviceStore;
use crewcraft::key_vault::MemoryVault;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::worker::WorkerConfig;
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::{Action, AppPackage, Update, Window};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_APP_UPDATE, FEATURE_LIST_ROOMS, FEATURE_MORE, MAX_CHUNK};
use crewcraft_server::app_packages::{self, add};
use crewcraft_server::app_releases::AppReleases;
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::invites::Invite;
use crewcraft_totp::Totp;
use crewcraft_update::ed25519::ReleaseKeys;
use ed25519_dalek::{Signer, SigningKey};
use rcgen::{CertificateParams, KeyPair};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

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
        let path = std::env::temp_dir().join(format!("crewcraft-t599-{}-{nonce}", std::process::id()));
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

struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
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
        rooms.create_room(ALICE, "Project").unwrap();
        drop((authority, accounts, rooms, ownership));
        Self { directory, fingerprint, root_der, clock: Arc::new(AtomicU64::new(wall_ms())), person, device }
    }

    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    fn run(&self, features: u32) -> Running {
        let state = LabInstallation::open(&self.data(), self.fingerprint, wall_ms()).unwrap();
        start(state, AppReleases::open(&self.data()).unwrap(), &self.clock, features)
    }

    /// The folder of the app on Alice's computer, which holds her enrolled device for this server.
    fn app_folder(&self, running: &Running) -> PathBuf {
        let folder = self.directory.0.join("app");
        let store = DeviceStore::open(&folder).unwrap();
        let fingerprint = RootFingerprint::from_der(&self.root_der);
        let endpoint = ServerEndpoint::new(&running.address.to_string(), "localhost", fingerprint, &self.root_der).unwrap();
        let device = &self.device;
        let record = StoredDevice::with_software_key(endpoint, device.leaf.clone(), device.issuer.clone(), device.key.serialize_der()).unwrap();
        store.save("default", &record).unwrap();
        fs::write(folder.join(PLAIN_RECORD_SETTING), "").unwrap();
        folder
    }
}

/// The app: its controller, the window it draws, and the packages it installed.
struct App {
    controller: Controller,
    window: Window,
    installed: Arc<Mutex<Vec<Package>>>,
    /// What came after the update that `until` found.
    waiting: VecDeque<Update>,
}

impl App {
    /// One that trusts `key`, and whose installation ends as `answer` says.
    fn start(folder: &Path, version: &str, key: &SigningKey, answer: fn() -> io::Result<()>) -> Self {
        let config =
            WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
        let join = Box::new(|_link: &str| Err("not used".to_owned()));
        let installed = Arc::new(Mutex::new(Vec::new()));
        let taken = installed.clone();
        let updater = Updater {
            place: Place::with_keys(folder, PLATFORM, ReleaseKeys::new(&[key.verifying_key().to_bytes()]).unwrap()),
            install: Arc::new(move |package| {
                package.check()?;
                taken.lock().unwrap().push(package.clone());
                answer().map(|()| None)
            }),
        };
        let vault = MemoryVault::new();
        let (controller, updates) =
            Controller::start_updating(Some(version), Some(updater), Some(folder.to_owned()), vault.opener(), join, Arc::new(|| {}), config);
        let mut app = Self { controller, window: Window::new(), installed, waiting: VecDeque::new() };
        app.take(updates);
        app
    }

    fn take(&mut self, updates: Vec<Update>) {
        updates.into_iter().for_each(|update| self.window.apply(update));
    }

    fn act(&mut self, action: Action) {
        let updates = self.controller.act(action);
        self.take(updates);
    }

    /// Alice signs in; every update up to the one that says so, in order.
    fn sign_in(&mut self, fixture: &Fixture, running: &Running) -> Vec<Update> {
        running.advance(STEP_MS);
        let code = Zeroizing::new(fixture.person.code_at(clock_now(&running.clock)));
        self.act(Action::SignIn { email: fixture.person.email.to_owned(), password: Zeroizing::new(PASSWORD.to_owned()), code });
        self.until(|update| matches!(update, Update::SignedIn { .. }))
    }

    /// Poll until an update that is what `want` says; everything seen up to it.
    fn until(&mut self, want: impl Fn(&Update) -> bool) -> Vec<Update> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            self.waiting.extend(self.controller.poll());
            while let Some(update) = self.waiting.pop_front() {
                let found = want(&update);
                seen.push(update.clone());
                self.window.apply(update);
                if found {
                    return seen;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out; saw {seen:?}");
    }
}

const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_APP_UPDATE | FEATURE_MORE;
const FILE: &str = "crewcraft.package";
const OLD: &str = "2026.12.1";
const NEW: &str = "2026.12.9";
/// What releases call a computer on which this test runs; the app says the first part of it to its server.
const PLATFORM: &str = if cfg!(windows) {
    "windows-x64"
} else if cfg!(target_os = "macos") {
    "macos-universal"
} else {
    "linux-x64"
};

fn release_key() -> SigningKey {
    SigningKey::from_bytes(&[42; 32])
}

/// More than two parts, no two of them alike.
fn package_bytes() -> Vec<u8> {
    (0..MAX_CHUNK * 2 + 7).map(|at| (at / 251) as u8 ^ at as u8).collect()
}

/// A signed release with a package for this computer in a folder of its own.
fn release(version: &str, oldest: &str) -> Scratch {
    let folder = Scratch::new();
    let mut text = format!(
        "[release]\nproduct = \"crewcraft\"\nversion = \"{version}\"\nchannel = \"beta\"\npublished = \"2026-12-31\"\nmin-client = \"{oldest}\"\n"
    );
    let bytes = package_bytes();
    let hash: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    text.push_str(&format!(
        "\n[artifact.app]\nkind = \"desktop\"\nplatform = \"{PLATFORM}\"\nfile = \"{FILE}\"\nsize = {}\nsha256 = \"{hash}\"\n",
        bytes.len()
    ));
    fs::write(folder.0.join(FILE), bytes).unwrap();
    sign(&folder, &text, &release_key());
    folder
}

fn sign(folder: &Scratch, text: &str, key: &SigningKey) {
    fs::write(folder.0.join("crewcraft.release.toml"), text).unwrap();
    fs::write(folder.0.join("crewcraft.release.toml.sig"), key.sign(text.as_bytes()).to_bytes()).unwrap();
}

impl Fixture {
    /// The server hands out `folder`, signed with the test's release key.
    fn hand_out(&self, folder: &Scratch) {
        self.hand_out_with(folder, &release_key());
    }

    fn hand_out_with(&self, folder: &Scratch, key: &SigningKey) {
        add(&self.data(), &folder.0, &ReleaseKeys::new(&[key.verifying_key().to_bytes()]).unwrap()).unwrap();
    }
}

fn packages(updates: &[Update]) -> Vec<Option<AppPackage>> {
    updates.iter().filter_map(|update| if let Update::AppPackage(package) = update { Some(*package) } else { None }).collect()
}

const fn is_ready(update: &Update) -> bool {
    matches!(update, Update::AppPackage(Some(AppPackage::Ready)))
}

const fn is_gone(update: &Update) -> bool {
    matches!(update, Update::AppPackage(None))
}

/// Where the app keeps the package of `NEW`.
fn kept(app: &Path) -> PathBuf {
    app.join(FOLDER).join(NEW).join(FILE)
}

#[test]
fn the_app_gets_its_newer_version_and_installs_it_when_told_to() {
    let fixture = Fixture::new();
    let running = fixture.run(FEATURES);
    let folder = fixture.app_folder(&running);
    fixture.hand_out(&release(NEW, OLD));

    let mut app = App::start(&folder, OLD, &release_key(), || Ok(()));
    app.sign_in(&fixture, &running);
    let seen = packages(&app.until(is_ready));
    // It said how far it was, and never that it was less far than before.
    let percents: Vec<_> =
        seen.iter().filter_map(|package| if let Some(AppPackage::Coming(percent)) = package { Some(*percent) } else { None }).collect();
    assert!(percents.len() > 1 && percents.is_sorted(), "{percents:?}");
    // The person did nothing, and nothing was installed.
    assert!(app.installed.lock().unwrap().is_empty() && !app.controller.ends_for_update());

    app.act(Action::InstallApp);
    let deadline = Instant::now() + WAIT;
    while !app.controller.ends_for_update() {
        assert!(Instant::now() < deadline, "the app does not end");
        app.controller.poll();
        thread::sleep(Duration::from_millis(5));
    }
    let installed = app.installed.lock().unwrap().clone();
    assert!(matches!(installed.as_slice(), [package] if package.version == NEW && fs::read(&package.path).unwrap() == package_bytes()));
    drop(app);

    // The next start has it at once, as far as it came: half of it is not asked for again, and what is wrong is not used.
    let whole = fs::read(kept(&folder)).unwrap();
    let coming = kept(&folder).with_file_name(format!("{FILE}.part"));
    for (there, bytes) in [(kept(&folder), &whole[..]), (coming.clone(), &whole[..whole.len() - 1]), (kept(&folder), &whole[1..])] {
        let _ = fs::remove_file(kept(&folder));
        fs::write(there, bytes).unwrap();
        let mut app = App::start(&folder, OLD, &release_key(), || Err(io::Error::other("no space")));
        app.until(is_ready);
        assert_eq!(fs::read(kept(&folder)).unwrap(), whole);
        // An installation that fails is said, and can be tried again.
        app.act(Action::InstallApp);
        let seen = app.until(|update| matches!(update, Update::Failed(text) if text.contains("no space")));
        assert_eq!(packages(&seen), [Some(AppPackage::Ready)]);
        assert!(!app.controller.ends_for_update());
    }

    // The new version, once it runs, removes what is left.
    let mut app = App::start(&folder, NEW, &release_key(), || Ok(()));
    app.until(|update| matches!(update, Update::SignedIn { .. }));
    assert!(!folder.join(FOLDER).exists());
    drop(app);
    running.stop();
}

#[test]
fn what_does_not_check_out_is_never_offered() {
    let fixture = Fixture::new();
    let running = fixture.run(FEATURES);
    let folder = fixture.app_folder(&running);
    let nothing = |app: &mut App, why: &str| {
        let seen = app.until(is_gone);
        assert!(!seen.iter().any(is_ready), "{why}: {seen:?}");
        assert!(!folder.join(FOLDER).exists(), "{why}");
        app.act(Action::InstallApp);
        assert!(app.installed.lock().unwrap().is_empty(), "{why}");
    };

    // A server that trusts another key than the app: whoever runs the server cannot put a program on people's computers.
    let other = SigningKey::from_bytes(&[43; 32]);
    let theirs = release(NEW, OLD);
    let text = fs::read_to_string(theirs.0.join("crewcraft.release.toml")).unwrap();
    sign(&theirs, &text, &other);
    fixture.hand_out_with(&theirs, &other);
    let mut app = App::start(&folder, OLD, &release_key(), || Ok(()));
    app.sign_in(&fixture, &running);
    nothing(&mut app, "signed by somebody else");
    drop(app);

    // Changed on the server after it was checked there, also in its last byte.
    let on_server = fixture.data().join(app_packages::FOLDER).join(NEW);
    fs::remove_dir_all(&on_server).unwrap();
    fixture.hand_out(&release(NEW, OLD));
    let mut bytes = package_bytes();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(on_server.join(FILE), &bytes).unwrap();
    let mut app = App::start(&folder, OLD, &release_key(), || Ok(()));
    nothing(&mut app, "changed");
    drop(app);

    // An older release under the name of a newer one, signed by the right key.
    let older = release("2026.11.30", "2026.11.30");
    for name in ["crewcraft.release.toml", "crewcraft.release.toml.sig"] {
        fs::copy(older.0.join(name), on_server.join(name.trim_start_matches("crewcraft."))).unwrap();
    }
    fs::write(fixture.data().join("apps.toml"), format!("[{}]\nnewest = \"{NEW}\"\n", std::env::consts::OS)).unwrap();
    fs::write(on_server.join(FILE), package_bytes()).unwrap();
    let mut app = App::start(&folder, OLD, &release_key(), || Ok(()));
    nothing(&mut app, "an older release");
    drop(app);
    running.stop();
}
