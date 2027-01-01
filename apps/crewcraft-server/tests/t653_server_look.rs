//! T653: the server hands the organization's look to the apps: its name, its themes with who may use them, and what to begin
//! with. A change of the files needs no restart, and files that do not check out change nothing and say why.
//! Real parts: the files in the server's data directory, the network server, sign-in, the client session, the app's worker and
//! the command line. Keys and certificates are made at run time; the themes are the built-in one with other ids.
//! Synthetic fixture provenance: CrewCraft's own T579 fixtures. This includes real Argon2, certificate issuance and network
//! setup, so the case may exceed one second (testing standard F5).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::look_file;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_MORE};
use crewcraft_proto::server_look::{Colors, MAX_THEMES, ServerLook};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_look::{LOOK_FILE, LookFiles, THEMES_FOLDER, read};
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::new_room::People;
use crewcraft_theme::BUILTIN;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{CertificateParams, KeyPair};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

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
        let path = std::env::temp_dir().join(format!("crewcraft-t653-{}-{nonce}", std::process::id()));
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

fn start(state: LabInstallation, look: LookFiles, clock: &Arc<AtomicU64>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features: FEATURE_LIST_ROOMS | FEATURE_MORE, name: "look test".into() },
    };
    let clock = clock.clone();
    let server_clock = clock.clone();
    // The server's own certificate starts when it is bound, and clients check it by the real clock.
    let set = clock.swap(wall_ms(), Ordering::SeqCst);
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let server = server.with_look(look);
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
        let LabInstallation { ownership, issuer, mut accounts, rooms } = state;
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
        drop((authority, accounts, rooms, ownership));
        Self { directory, fingerprint, root_der, clock: Arc::new(AtomicU64::new(wall_ms())), person, device }
    }

    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    /// Put the theme `id` in the server's folder.
    fn theme(&self, id: &str) {
        fs::create_dir_all(self.data().join(THEMES_FOLDER)).unwrap();
        fs::write(self.data().join(THEMES_FOLDER).join(format!("{id}.toml")), theme(id)).unwrap();
    }

    fn settings(&self, text: &str) {
        fs::write(self.data().join(LOOK_FILE), text).unwrap();
    }

    /// Run the server, with Alice in the group "night-shift" if she is to be.
    fn run(&self, in_group: bool) -> Running {
        let mut state = LabInstallation::open(&self.data(), self.fingerprint, wall_ms()).unwrap();
        if in_group {
            state.rooms.put_in_group("night-shift", ALICE, &OnlyAlice).unwrap();
        }
        start(state, LookFiles::open(&self.data()).unwrap(), &self.clock)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        let fingerprint = RootFingerprint::from_der(&self.root_der);
        ServerEndpoint::new(&running.address.to_string(), "localhost", fingerprint, &self.root_der).unwrap()
    }

    fn credentials(&self, running: &Running) -> Credentials {
        running.advance(STEP_MS);
        Credentials::new(self.person.email, PASSWORD, &self.person.code_at(clock_now(&running.clock))).unwrap()
    }

    fn sign_in(&self, running: &Running) -> SignedInSession {
        let credentials = self.credentials(running);
        self.endpoint(running).sign_in(self.device.identity(&self.root_der), &credentials).unwrap()
    }
}

struct OnlyAlice;

impl People for OnlyAlice {
    fn includes(&self, person: &str) -> bool {
        person == ALICE
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

/// A theme file: the built-in theme's, with another id.
fn theme(id: &str) -> String {
    BUILTIN[0].1.replacen("id = \"crewcraft\"", &format!("id = \"{id}\""), 1)
}

const SETTINGS: &str = "[appearance]\norganization = \"Example Org\"\ntheme = \"example-org\"\nmode = \"dark\"\n\n[theme-groups]\nexample-night = \"night-shift, kitchen\"\n";

#[test]
fn the_apps_get_the_name_and_the_themes_they_may_use_also_after_a_change() {
    let fixture = Fixture::new();
    ["example-org", "example-night"].iter().for_each(|id| fixture.theme(id));
    fixture.settings(SETTINGS);
    let running = fixture.run(false);
    let mut alice = fixture.sign_in(&running);
    let (hash, look) = alice.server_look([0; 32]).unwrap().unwrap();
    let given = ServerLook {
        colors: Colors::Dark,
        organization: Some("Example Org".into()),
        theme: Some("example-org".into()),
        themes: vec![theme("example-org").into_bytes()],
        logo: None,
    };
    assert_eq!(look, given, "the other theme is for two groups she is not in");
    assert_eq!(alice.server_look(hash).unwrap(), None, "she has it already");
    let said = look_file::run(&mut alice, "look").unwrap().unwrap();
    assert!(said.contains("Example Org") && said.contains("example-org") && !said.contains("example-night"), "{said}");

    // Files that do not check out change nothing; then the theme to begin with is one she may not use.
    fixture.settings("[appearance]\norganization = \"Example\"\ntheme = \"not-there\"\n");
    assert_eq!(alice.server_look(hash).unwrap(), None);
    fixture.settings(&SETTINGS.replace("theme = \"example-org\"", "theme = \"example-night\""));
    let (_, look) = alice.server_look(hash).unwrap().unwrap();
    assert_eq!(look, ServerLook { theme: None, ..given.clone() });

    // Without the files the apps are to look as they are.
    fs::remove_file(fixture.data().join(LOOK_FILE)).unwrap();
    fs::remove_dir_all(fixture.data().join(THEMES_FOLDER)).unwrap();
    let (_, look) = alice.server_look(hash).unwrap().unwrap();
    assert_eq!(look, ServerLook::default());
    drop(alice);
    running.stop();
}

#[test]
fn the_app_of_somebody_in_a_group_gets_its_theme_without_being_asked() {
    let fixture = Fixture::new();
    ["example-org", "example-night"].iter().for_each(|id| fixture.theme(id));
    fixture.settings(SETTINGS);
    let running = fixture.run(true);
    let config =
        WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
    let (worker, events) = Worker::start(fixture.endpoint(&running), fixture.device.identity(&fixture.root_der), config, || {}).unwrap();
    assert!(worker.sign_in(fixture.credentials(&running)));
    let end = Instant::now() + WAIT;
    let look = loop {
        if let Event::ServerLook(look) = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap() {
            break *look;
        }
    };
    assert_eq!(look.themes.len(), 2);
    drop(worker);
    running.stop();
}

#[test]
fn files_that_do_not_check_out_say_what_is_wrong() {
    let fixture = Fixture::new();
    let says = |wrong: &str| {
        let error = read(&fixture.data()).unwrap_err().to_string();
        assert!(error.contains(wrong), "{error}");
    };
    fixture.theme("example-org");
    for (text, wrong) in [
        ("[appearance]\ncolour = \"red\"\n", "colour"),
        ("[appearance]\nmode = \"dim\"\n", "mode"),
        ("[appearance]\norganization = \" \"\n", "organization"),
        ("[appearance]\ntheme = \"example-night\"\n", "example-night"),
        ("[theme-groups]\nexample-night = \"kitchen\"\n", "example-night"),
        ("[theme-groups]\nexample-org = \"Kitchen staff\"\n", "groups of people"),
    ] {
        fixture.settings(text);
        says(wrong);
        assert!(LookFiles::open(&fixture.data()).is_err(), "the server does not start with it");
    }
    fixture.settings("[appearance]\ntheme = \"crewcraft-high-contrast\"\n");
    let lines = read(&fixture.data()).unwrap().lines().join("\n");
    assert!(lines.contains("crewcraft-high-contrast") && lines.contains("example-org") && lines.contains("everybody"), "{lines}");

    let folder = fixture.data().join(THEMES_FOLDER);
    fs::write(folder.join("again.toml"), theme("example-org")).unwrap();
    says("example-org.toml");
    fs::write(folder.join("again.toml"), "[theme]\n").unwrap();
    says("again.toml");
    fs::write(folder.join("again.toml"), BUILTIN[0].1).unwrap();
    says("built-in");
    fs::remove_file(folder.join("again.toml")).unwrap();
    (0..MAX_THEMES).for_each(|n| fixture.theme(&format!("number-{n}")));
    says("more than");
}
