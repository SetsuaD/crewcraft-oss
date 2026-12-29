//! T523: someone who signs in with a password again is asked for it again: what the app remembered of a sign-in through an
//! organization goes with a password enrollment or sign-in, and stays when a session is only taken up again. The server and
//! the app are those of `t240_session_resume`.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::app::{Controller, Join, Wake};
use crewcraft::key_vault::MemoryVault;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::ticket_file::TICKET_FILE;
use crewcraft::worker::WorkerConfig;
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::activation::ISSUER;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_totp::Totp;
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const SERVER_NAME: &str = "chat.example.org";
const PASSWORD: &str = "synthetic resume test password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t240-{}-{}", std::process::id(), wall_ms()));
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

struct Person {
    email: &'static str,
    secret: [u8; 20],
    invitation: EnrollmentCode,
}

impl Person {
    fn totp(&self) -> Totp {
        Totp::with_defaults(self.secret.to_vec()).unwrap()
    }

    fn code_at(&self, now_ms: u64) -> Zeroizing<String> {
        Zeroizing::new(self.totp().generate(now_ms / 1000))
    }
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

/// Serve `state` on `address` with the network bind `serve` uses, its clock and TOTP secrets from the test.
fn start(state: LabInstallation, address: &str, clock: &Arc<AtomicU64>, secrets: Vec<[u8; 20]>) -> Running {
    let options = LabOptions {
        address: address.parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features: 0, name: "resume test server".into() },
    };
    let server_clock = clock.clone();
    let name = ServerName::parse(SERVER_NAME).unwrap();
    let server = LabRuntime::bind_network(state, options, &name, move || server_clock.load(Ordering::SeqCst)).unwrap();
    let address = server.local_addr().unwrap();
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::from(secrets) };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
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

fn enroll(person: &Person, data: PathBuf, vault: &MemoryVault, join: Join, clock: &AtomicU64) -> Controller {
    let (mut controller, updates) = Controller::start_with_vault(Some(data), vault.opener(), join, no_wake(), quick());
    assert!(updates.contains(&Update::NeedsEnrollment));
    let link = Zeroizing::new("crewcraft://enroll (resolved by the test's join)".to_owned());
    assert!(controller.act(Action::Enroll { link, password: Zeroizing::new(PASSWORD.to_owned()) }).is_empty());
    let seen = poll_until(&mut controller, "the authenticator setup", |update| matches!(update, Update::AuthenticatorSetup { .. }));
    assert_eq!(seen.last(), Some(&Update::AuthenticatorSetup { otpauth_uri: person.totp().otpauth_uri(ISSUER, person.email) }));
    assert!(controller.act(Action::ConfirmAuthenticator { code: person.code_at(clock.load(Ordering::SeqCst)) }).is_empty());
    poll_until(&mut controller, "enrollment", |update| matches!(update, Update::Enrolled { .. }));
    controller
}

fn sign_in(controller: &mut Controller, person: &Person, clock: &AtomicU64) {
    let action = Action::SignIn {
        email: person.email.to_owned(),
        password: Zeroizing::new(PASSWORD.to_owned()),
        code: person.code_at(clock.load(Ordering::SeqCst)),
    };
    assert!(controller.act(action).is_empty());
    poll_until(controller, "sign-in", |update| matches!(update, Update::SignedIn { .. }));
}

/// Wait until `path` exists (`true`) or is gone (`false`): the worker writes and deletes the ticket on its own thread.
fn wait_for_file(path: &Path, present: bool) {
    let deadline = Instant::now() + WAIT;
    while path.exists() != present {
        assert!(Instant::now() < deadline, "{} did not {}", path.display(), if present { "appear" } else { "go away" });
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_password_sign_in_takes_the_place_of_the_organizations() {
    let scratch = Scratch::new();
    let setup_time = wall_ms();
    let server_dir = scratch.0.join("server");
    let mut state = LabInstallation::initialize(&server_dir, setup_time).unwrap();
    let root_der = state.issuer.root_certificate().to_vec();
    let alice = Person { email: ALICE, secret: [51; 20], invitation: EnrollmentCode::from_bytes([5; 20]) };
    let bob = Person { email: BOB, secret: [53; 20], invitation: EnrollmentCode::from_bytes([6; 20]) };
    for person in [&alice, &bob] {
        let invite = Invite { email: person.email.into(), bootstrap_pub: person.invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
        state.accounts.issue_invite(invite, setup_time).unwrap();
    }
    let room = state.rooms.create_room(ALICE, "General").unwrap();
    assert_eq!(state.rooms.add_member(&room, ALICE, BOB, Role::Member), Ok(1));
    let clock = Arc::new(AtomicU64::new(setup_time));
    let running = start(state, "127.0.0.1:0", &clock, vec![alice.secret, bob.secret]);
    let address = running.address;

    let join_for = |person: &Person| -> Join {
        let (address, root, code) = (address.to_string(), root_der.clone(), person.invitation.clone());
        Box::new(move |_link: &str| {
            let endpoint =
                ServerEndpoint::new(&address, SERVER_NAME, RootFingerprint::from_der(&root), &root).map_err(|error| format!("{error:?}"))?;
            Ok((endpoint, code.clone()))
        })
    };
    let organization = Update::OrganizationSignIn(true);
    let alice_dir = scratch.0.join("alice");
    let (way, ticket) = (alice_dir.join(crewcraft::app::SIGN_IN_WAY_FILE), alice_dir.join(TICKET_FILE));
    let vault = MemoryVault::new();

    // Left from an enrollment there was before.
    fs::create_dir_all(&alice_dir).unwrap();
    fs::write(&way, "organization").unwrap();
    let mut app = enroll(&alice, alice_dir.clone(), &vault, join_for(&alice), &clock);
    assert!(!way.exists());
    clock.fetch_add(STEP_MS, Ordering::SeqCst);
    sign_in(&mut app, &alice, &clock);
    wait_for_file(&ticket, true);
    drop(app);

    fs::write(&way, "organization").unwrap();
    let (mut app, updates) = Controller::start_with_vault(Some(alice_dir.clone()), vault.opener(), join_for(&alice), no_wake(), quick());
    assert!(updates.contains(&organization), "{updates:?}");
    let updates = poll_until(&mut app, "the session taken up again", |update| matches!(update, Update::SignedIn { .. }));
    assert!(!updates.contains(&Update::OrganizationSignIn(false)) && way.exists(), "{updates:?}");
    assert_eq!(app.act(Action::SignOut), vec![Update::SignedOut]);
    clock.fetch_add(STEP_MS, Ordering::SeqCst);
    sign_in(&mut app, &alice, &clock);
    assert!(!way.exists());
    drop(app);
    drop(running);
}
