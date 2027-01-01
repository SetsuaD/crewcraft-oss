//! T654: an administrator sets the organization's name, colors and theme from the app, and gives the server a theme for some
//! groups of people: the apps of those people have it, and the files are the ones an operator writes.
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

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::look_commands::run;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::administration::AdminAct;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_ROOM_DETAILS};
use crewcraft_proto::server_look::{Colors, LookAct, LookSettings, MAX_THEMES, is_logo};
use crewcraft_server::administration::{Administered as Done, Asking, administer};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_look::{LOGO_FILE, LOOK_FILE, LookFiles, THEMES_FOLDER, Unchanged, read};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::new_room::People;
use crewcraft_theme::BUILTIN;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic direct message password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";
const CY: &str = "cy@example.org";
/// Invited, but never joined: no account.
const DEE: &str = "dee@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn clock_now(clock: &AtomicU64) -> u64 {
    wall_ms().max(clock.load(Ordering::SeqCst))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("crewcraft-t654-{}-{nonce}", std::process::id()));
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
        self.clock.store(clock_now(&self.clock).saturating_add(milliseconds), Ordering::SeqCst);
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

fn start(data: &Path, state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "people test".into() },
    };
    let clock = Arc::new(AtomicU64::new(wall_ms()));
    let server_clock = clock.clone();
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let server = server.with_look(LookFiles::open(data).unwrap());
    let address = server.local_addr().unwrap();
    clock.store(now_ms, Ordering::SeqCst);
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::from(secrets) };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
    Running { address, clock, stop, thread: Some(thread) }
}

struct Person {
    email: &'static str,
    secret: [u8; 20],
    invitation: EnrollmentCode,
}

impl Person {
    fn code_at(&self, now_ms: u64) -> String {
        Totp::with_defaults(self.secret.to_vec()).unwrap().generate(now_ms / 1000)
    }

    fn enroll(&self, endpoint: &ServerEndpoint, clock: &AtomicU64) -> Arc<dyn ResolvesClientCert> {
        let key = KeyPair::generate().unwrap();
        let csr = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
        let spki = key.subject_public_key_info();
        let request = EnrollmentRequest { device_name: "Device", csr: csr.der().as_ref(), password: PASSWORD, expected_spki: &spki };
        let chain = endpoint
            .open_bootstrap(&self.invitation, WAIT)
            .unwrap()
            .enroll(request, |_, _| FirstTotpCode::parse(self.code_at(clock_now(clock))))
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(endpoint.root_der().to_vec())).unwrap();
        let identity = (vec![chain.leaf, chain.issuer], PrivatePkcs8KeyDer::from(key.serialize_der()).into());
        client_config(roots, Some(identity)).unwrap().client_auth_cert_resolver.clone()
    }
}

/// Three enrolled people: Alice, an administrator, Bob, a moderator, and Cy.
struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    people: [Person; 3],
    devices: Vec<Arc<dyn ResolvesClientCert>>,
}

impl Fixture {
    fn new(features: u32) -> (Self, Running) {
        let directory = Scratch::new();
        let setup_time = wall_ms();
        let mut state = LabInstallation::initialize(&directory.0.join("server"), setup_time).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let root_der = state.issuer.root_certificate().to_vec();
        let people = [
            Person { email: ALICE, secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]) },
            Person { email: BOB, secret: [19; 20], invitation: EnrollmentCode::from_bytes([2; 20]) },
            Person { email: CY, secret: [23; 20], invitation: EnrollmentCode::from_bytes([3; 20]) },
        ];
        let never = EnrollmentCode::from_bytes([4; 20]);
        let invited = people.iter().map(|person| (person.email, &person.invitation)).chain([(DEE, &never)]);
        for (email, invitation) in invited {
            let invite = Invite { email: email.into(), bootstrap_pub: invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
            state.accounts.issue_invite(invite, setup_time).unwrap();
        }
        let first = start(&directory.0.join("server"), state, setup_time, features, people.iter().map(|person| person.secret).collect());
        let mut fixture = Self { directory, fingerprint, root_der, people, devices: Vec::new() };
        let endpoint = fixture.endpoint(&first);
        for index in 0..3 {
            let device = fixture.people[index].enroll(&endpoint, &first.clock);
            fixture.devices.push(device);
        }
        first.stop();
        let mut state = fixture.reopen();
        state.rooms.put_in_group("night-shift", CY, &OnlyCy).unwrap();
        assert_eq!(state.accounts.set_administrator(ALICE, true), Ok(true));
        assert_eq!(state.accounts.set_moderator(BOB, true), Ok(true));
        let running = start(&fixture.data(), state, wall_ms().saturating_add(STEP_MS), features, vec![[29; 20]]);
        (fixture, running)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    fn credentials(&self, running: &Running, person: usize) -> Credentials {
        running.advance(STEP_MS);
        let code = self.people[person].code_at(clock_now(&running.clock));
        Credentials::new(self.people[person].email, PASSWORD, &code).unwrap()
    }

    fn sign_in(&self, running: &Running, person: usize) -> SignedInSession {
        self.endpoint(running).sign_in(self.devices[person].clone(), &self.credentials(running, person)).unwrap()
    }

    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MEMBERS | FEATURE_ROOM_DETAILS | FEATURE_MORE;

/// What the audit log has under Alice's name.
fn audited(fixture: &Fixture) -> Vec<String> {
    let entries = crewcraft_server::audit_file::read(&fixture.directory.0.join("server")).unwrap();
    entries.into_iter().filter(|entry| entry.actor == ALICE).map(|entry| entry.action).collect()
}

struct OnlyCy;

impl People for OnlyCy {
    fn includes(&self, person: &str) -> bool {
        person == CY
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

/// A theme file: the built-in theme's, with another id and version.
fn theme(id: &str, version: &str) -> String {
    let text = BUILTIN[0].1.replacen("id = \"crewcraft\"", &format!("id = \"{id}\""), 1);
    let line = text.lines().find(|line| line.starts_with("version")).unwrap().to_owned();
    text.replacen(&line, &format!("version = \"{version}\""), 1)
}

#[test]
fn a_theme_from_the_app_reaches_the_people_of_its_group_and_the_files_hold_it() {
    let (fixture, running) = Fixture::new(OFFERED);
    let endpoint = fixture.endpoint(&running);
    let (mut alice, mut bob, mut cy) = (fixture.sign_in(&running, 0), fixture.sign_in(&running, 1), fixture.sign_in(&running, 2));
    let here = |id: &str, text: &str| {
        let path = fixture.directory.0.join(format!("{id}.toml"));
        fs::write(&path, text).unwrap();
        path.display().to_string()
    };
    assert!(run(&mut bob, &endpoint, "server-look").unwrap().is_err(), "a moderator is no administrator");
    let mut done = |command: &str| run(&mut alice, &endpoint, command).unwrap();
    let said = done("server-look").unwrap();
    assert!(said.contains("no name given") && said.contains("night-shift"), "{said}");

    let odd = "The \"Example\" \\ Org";
    done(&format!("server-look name {odd}")).unwrap();
    done("server-look colors dark").unwrap();
    let night = here("night", &theme("example-night", "1.0.0"));
    let said = done(&format!("server-look add {night} | night-shift")).unwrap();
    assert!(said.contains("example-night") && said.contains("1.0.0, for night-shift"), "{said}");
    done("server-look theme example-night").unwrap();
    let look = cy.server_look([0; 32]).unwrap().unwrap().1;
    assert_eq!((look.organization.as_deref(), look.theme.as_deref(), look.colors), (Some(odd), Some("example-night"), Colors::Dark));
    assert_eq!(look.themes, [theme("example-night", "1.0.0").into_bytes()]);
    let look = bob.server_look([0; 32]).unwrap().unwrap().1;
    assert_eq!((look.organization.as_deref(), look.theme, look.themes), (Some(odd), None, Vec::new()), "he is not in the group");

    // The next version takes its place; then it is for everybody.
    let night = here("night", &theme("example-night", "1.1.0"));
    done(&format!("server-look add {night} | night-shift")).unwrap();
    done("server-look for example-night everybody").unwrap();
    let look = bob.server_look([0; 32]).unwrap().unwrap().1;
    assert_eq!((look.theme.as_deref(), look.themes), (Some("example-night"), vec![theme("example-night", "1.1.0").into_bytes()]));

    // What the files say is what an operator would have written.
    let files = read(&fixture.data()).unwrap();
    assert_eq!((files.organization.as_deref(), files.theme.as_deref(), files.themes.len()), (Some(odd), Some("example-night"), 1));

    let words = [
        "server-look add",
        "server-look theme nowhere",
        "server-look for nowhere everybody",
        "server-look remove nowhere",
        "server-look for example-night kitchen",
    ];
    for wrong in words {
        assert!(done(wrong).is_err(), "{wrong}");
    }
    let refused = done(&format!("server-look add {}", here("none", "[theme]\n"))).unwrap_err();
    assert!(refused.contains("cannot be used"), "{refused}");
    for n in 1..MAX_THEMES {
        done(&format!("server-look add {}", here("more", &theme(&format!("number-{n}"), "1.0.0")))).unwrap();
    }
    assert!(done(&format!("server-look add {}", here("more", &theme("one-more", "1.0.0")))).unwrap_err().contains("as many themes"));

    let said = done("server-look remove example-night").unwrap();
    assert!(!said.contains("example-night") && said.contains("the app's own"), "{said}");
    let look = bob.server_look([0; 32]).unwrap().unwrap().1;
    assert_eq!((look.theme, look.themes.len()), (None, MAX_THEMES - 1));

    let audited = audited(&fixture);
    assert_eq!(audited[0], format!("look.set {odd} none system"));
    assert_eq!(
        audited[2..5],
        [
            "theme.add example-night night-shift".to_owned(),
            format!("look.set {odd} example-night dark"),
            "theme.add example-night night-shift".into()
        ]
    );
    assert_eq!(audited.last().unwrap(), "theme.remove example-night");
    drop((alice, bob, cy));
    running.stop();
}

#[test]
fn the_app_of_the_administrator_follows_at_once_and_files_that_do_not_check_out_stay() {
    let (fixture, running) = Fixture::new(OFFERED);
    let installed = Installed::kept_nowhere();
    let started = Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), installed, || {});
    let (worker, events) = started.unwrap();
    assert!(worker.sign_in(fixture.credentials(&running, 0)));
    let next = |wanted: &dyn Fn(&Event) -> bool| {
        let end = Instant::now() + WAIT;
        loop {
            let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
            if wanted(&event) {
                return event;
            }
        }
    };
    next(&|event| matches!(event, Event::ServerLook(_)));
    let path = fixture.directory.0.join("night.toml");
    fs::write(&path, theme("example-night", "1.0.0")).unwrap();
    assert!(worker.send(Command::ReadTheme { path }));
    let Event::ThemeRead(Ok(file)) = next(&|event| matches!(event, Event::ThemeRead(_))) else { panic!("the file was not read") };
    let add = AdminAct::Look(LookAct::Add { file, groups: Vec::new() });
    assert!(worker.send(Command::Administer(add)));
    let Event::ServerLook(look) = next(&|event| matches!(event, Event::ServerLook(_))) else { panic!("no look") };
    assert_eq!(look.themes, [theme("example-night", "1.0.0").into_bytes()]);

    // Somebody writes the settings by hand and makes a mistake in them.
    let wrong = "[appearance]\nmode = \"dim\"\n";
    fs::write(fixture.data().join(LOOK_FILE), wrong).unwrap();
    assert!(worker.send(Command::Administer(AdminAct::Look(LookAct::Set(LookSettings::default())))));
    let Event::Administered { answer: Err(why), .. } = next(&|event| matches!(event, Event::Administered { answer: Err(_), .. })) else { panic!() };
    assert!(why.contains("do not check out"), "{why}");
    assert_eq!(fs::read_to_string(fixture.data().join(LOOK_FILE)).unwrap(), wrong);
    drop(worker);
    running.stop();

    // Nothing is changed that cannot be recorded, nor by anybody else.
    fs::remove_file(fixture.data().join(LOOK_FILE)).unwrap();
    let mut state = fixture.reopen();
    let files = LookFiles::open(&fixture.data()).unwrap();
    let rooms = Mutex::new(state.rooms);
    let asking = |user| Asking { user, authorizer: false, organization: false, audit: None, rooms: &rooms, look: Some(&files), now_ms: wall_ms() };
    let remove = AdminAct::Look(LookAct::Remove { theme: "example-night".into() });
    assert_eq!(administer(&mut state.accounts, &asking(ALICE), &remove), Done::Refused(99));
    assert_eq!(administer(&mut state.accounts, &asking(BOB), &remove), Done::Refused(3));
    assert!(fixture.data().join(THEMES_FOLDER).join("example-night.toml").exists());
}

/// T655.
#[test]
fn a_logo_from_the_app_reaches_everybody_and_is_a_file_an_operator_can_replace() {
    let (fixture, running) = Fixture::new(OFFERED);
    let endpoint = fixture.endpoint(&running);
    let (mut alice, mut bob) = (fixture.sign_in(&running, 0), fixture.sign_in(&running, 1));
    let picture = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icon/crewcraft.png");
    let mut done = |command: &str| run(&mut alice, &endpoint, command).unwrap();
    let said = done(&format!("server-look logo {picture}")).unwrap();
    assert!(said.contains("pixels"), "{said}");
    let (hash, look) = bob.server_look([0; 32]).unwrap().unwrap();
    let logo = look.logo.unwrap();
    assert!(is_logo(&logo));
    assert_eq!(fs::read(fixture.data().join(LOGO_FILE)).unwrap(), logo);

    // The operator puts another file there: one that is no logo changes nothing.
    assert!(done(&format!("server-look logo {}", file!())).is_err());
    fs::write(fixture.data().join(LOGO_FILE), b"GIF89a").unwrap();
    assert!(read(&fixture.data()).unwrap_err().to_string().contains(LOGO_FILE));
    assert_eq!(bob.server_look(hash).unwrap(), None);
    fs::write(fixture.data().join(LOGO_FILE), &logo).unwrap();

    let said = done("server-look logo none").unwrap();
    assert!(said.contains("Logo: none"), "{said}");
    done("server-look logo none").unwrap();
    assert!(!fixture.data().join(LOGO_FILE).exists());
    assert_eq!(bob.server_look([0; 32]).unwrap().unwrap().1.logo, None);
    let audited = audited(&fixture);
    assert!(audited[0].starts_with("look.logo ") && audited[0].ends_with("pixels"), "{audited:?}");
    assert_eq!(audited[1], "look.logo none");
    drop((alice, bob));
    running.stop();

    // The server takes no other file either.
    let files = LookFiles::open(&fixture.data()).unwrap();
    let wrong = files.change(&LookAct::Logo(Some(b"GIF89a".to_vec())), Vec::new(), || true);
    assert!(matches!(wrong, Err(Unchanged::BadFile)));
}
