//! T418b: someone who has an account enrolls another device, on a server with its own passwords, with a new invitation and
//! the password and authenticator they already have. Both devices work afterwards, and a wrong try at enrollment counts
//! at sign-in. Real parts: the network server with its account store, and the app's controller and worker, one per device.
//! Synthetic fixture provenance: CrewCraft's own T311 fixture.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::app::{Controller, Wake, join_from_link};
use crewcraft::key_vault::MemoryVault;
use crewcraft::worker::WorkerConfig;
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::{Action, Update};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_enroll::{EnrollmentCode, InvitationLink};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_server::lab_bootstrap::bootstrap_handler_sharing;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_store::AccountStore;
use crewcraft_server_core::invites::Invite;
use crewcraft_totp::Totp;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(10);
const PERSON: &str = "carol@example.org";
const MINUTE: u64 = 60_000;
const SECRET: [u8; 20] = [47; 20];

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FixedEnvironment {
    clock: Arc<AtomicU64>,
    secrets: VecDeque<[u8; 20]>,
}

impl Environment for FixedEnvironment {
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn totp_secret(&mut self) -> Option<[u8; 20]> {
        self.secrets.pop_front()
    }
}

struct Running {
    address: SocketAddr,
    root_sha256: [u8; 32],
    clock: Arc<AtomicU64>,
    /// The running server's accounts, to issue an invitation the way its operator does.
    accounts: Arc<Mutex<AccountStore>>,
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

impl Running {
    /// The link the server's operator sends for a new invitation; it replaces an earlier one for the same person.
    fn invite(&self, number: u8) -> String {
        let code = EnrollmentCode::from_bytes([number; 20]);
        let now = self.clock.load(Ordering::SeqCst);
        let invite = Invite { email: PERSON.into(), bootstrap_pub: code.bootstrap_public_key(), expires_ms: now + 600_000 };
        self.accounts.lock().unwrap().issue_invite(invite, now).unwrap();
        InvitationLink::new(&format!("localhost:{}", self.address.port()), code, RootFingerprint::from_bytes(self.root_sha256)).unwrap().to_string()
    }

    /// The code the person's one authenticator shows now.
    fn code(&self) -> Zeroizing<String> {
        Zeroizing::new(Totp::with_defaults(SECRET.to_vec()).unwrap().generate(self.clock.load(Ordering::SeqCst) / 1000))
    }

    /// The authenticator shows its next code, and the limits have let go.
    fn wait(&self) {
        self.clock.fetch_add(MINUTE, Ordering::SeqCst);
    }
}

/// A network-bound server named `localhost` that counts wrong tries once for sign-in and enrollment, as `serve_enrolled`
/// does.
fn start(dir: &std::path::Path) -> Running {
    let now = wall_ms();
    let state = LabInstallation::initialize(dir, now).unwrap();
    let root_sha256: [u8; 32] = Sha256::digest(state.issuer.root_certificate()).into();
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(4).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features: 0, name: "second device test".into() },
    };
    let clock = Arc::new(AtomicU64::new(now));
    let server_clock = clock.clone();
    let server =
        LabRuntime::bind_network(state, options, &ServerName::parse("localhost").unwrap(), move || server_clock.load(Ordering::SeqCst)).unwrap();
    let address = server.local_addr().unwrap();
    let environment = FixedEnvironment { clock: clock.clone(), secrets: VecDeque::from([SECRET, [1; 20], [2; 20]]) };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let throttle = server.throttle();
    let (send, accounts) = mpsc::channel();
    let thread = thread::spawn(move || {
        server.serve(&shutdown, move |accounts, issuer| {
            send.send(accounts.clone()).unwrap();
            Ok(bootstrap_handler_sharing(accounts, issuer, environment, None, throttle))
        })
    });
    Running { address, root_sha256, clock, accounts: accounts.recv_timeout(WAIT).unwrap(), stop, thread: Some(thread) }
}

fn poll_until(controller: &mut Controller, want: impl Fn(&Update) -> bool) -> Vec<Update> {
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
    panic!("timed out; saw {seen:?}");
}

fn secret(text: &str) -> Zeroizing<String> {
    Zeroizing::new(text.to_owned())
}

fn device(folder: PathBuf) -> Controller {
    let wake: Wake = Arc::new(|| {});
    Controller::start_with_vault(Some(folder), MemoryVault::new().opener(), join_from_link(WAIT), wake, WorkerConfig::default()).0
}

/// Enroll with `password` and the authenticator's present code. Returns what the app showed for the code, and how it ended.
fn enroll(app: &mut Controller, server: &Running, link: &str, password: &str) -> (Update, Update) {
    app.act(Action::Enroll { link: secret(link), password: secret(password) });
    let asks = |update: &Update| matches!(update, Update::AuthenticatorSetup { .. } | Update::ExistingAccount);
    let asked = poll_until(app, |update| asks(update) || matches!(update, Update::Failed(_))).into_iter().find(asks).unwrap();
    app.act(Action::ConfirmAuthenticator { code: server.code() });
    let ended = |update: &Update| matches!(update, Update::Enrolled { .. } | Update::Failed(_));
    (asked, poll_until(app, ended).into_iter().find(ended).unwrap())
}

fn sign_in(app: &mut Controller, server: &Running, password: &str) -> Update {
    app.act(Action::SignIn { email: PERSON.into(), password: secret(password), code: server.code() });
    let ended = |update: &Update| matches!(update, Update::SignedIn { .. } | Update::Failed(_));
    poll_until(app, ended).into_iter().find(ended).unwrap()
}

const MINE: &str = "synthetic second device password";

#[test]
fn a_second_device_needs_the_password_and_authenticator_they_have() {
    let scratch = Scratch(std::env::temp_dir().join(format!("crewcraft-t418b-{}-{}", std::process::id(), wall_ms())));
    fs::create_dir_all(&scratch.0).unwrap();
    let server = start(&scratch.0.join("server"));

    let mut desktop = device(scratch.0.join("desktop"));
    let (asked, ended) = enroll(&mut desktop, &server, &server.invite(1), MINE);
    assert!(matches!(asked, Update::AuthenticatorSetup { .. }), "a new person gets an authenticator entry");
    assert!(matches!(ended, Update::Enrolled { .. }), "{ended:?}");

    // Someone who has the second invitation but not the password: the right code does not help.
    server.wait();
    let link = server.invite(2);
    let mut phone = device(scratch.0.join("phone"));
    let (asked, ended) = enroll(&mut phone, &server, &link, "a password chosen for the phone");
    assert_eq!(asked, Update::ExistingAccount, "no new authenticator entry");
    assert!(matches!(&ended, Update::Failed(text) if text.contains("did not match your account")), "{ended:?}");
    // That was a wrong try for the person: signing in has to wait too, even with everything right.
    assert!(matches!(sign_in(&mut desktop, &server, MINE), Update::Failed(_)), "the wrong try did not count at sign-in");

    // The same invitation with their own password.
    server.wait();
    let (asked, ended) = enroll(&mut phone, &server, &link, MINE);
    assert_eq!(asked, Update::ExistingAccount);
    assert!(matches!(ended, Update::Enrolled { .. }), "{ended:?}");

    // Both devices sign in, each with a new code.
    for app in [&mut phone, &mut desktop] {
        server.wait();
        let signed_in = sign_in(app, &server, MINE);
        assert!(matches!(signed_in, Update::SignedIn { .. }), "{signed_in:?}");
    }
    assert_eq!(server.accounts.lock().unwrap().devices_of(PERSON).len(), 2);
}
