//! T454: a call from the command line. The command runs on a real chat server and media server with somebody in the app
//! at the other end: it starts the call, is heard, says who is there, mutes and unmutes, leaves, and joins the call that is
//! there the next time. Real parts: both servers with their link, enrollment, UDP on loopback, the encryption. Synthetic:
//! the people, the devices, the clock of the sign-in codes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::call_command;
use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSpeaker};
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::Credentials;
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_media::{config, intake, serve};
use crewcraft_media_auth::Issuer;
use crewcraft_media_server::control::{ControlListener, tls_config};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_LIST_ROOMS, FEATURE_MEDIA};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::media_link;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::{Command, DeviceChoice, DeviceTrouble, SoundDevices};
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const MEDIA: &str = "media.example.org";
const FRAME: Duration = Duration::from_millis(20);
const SAMPLES: usize = 960;
const SYLLABLE: usize = 5 * SAMPLES;
const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic meeting line password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn clock_now(clock: &AtomicU64) -> u64 {
    wall_ms().max(clock.load(Ordering::SeqCst))
}

struct Scratch(PathBuf);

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

/// `media`: where `media_link` set the chat server's side up; without it the server's calls have no sound.
fn start(state: LabInstallation, address: SocketAddr, now_ms: u64, secrets: Vec<[u8; 20]>, media: Option<&Path>) -> Running {
    let features = FEATURE_LIST_ROOMS | FEATURE_CALLS | if media.is_some() { FEATURE_MEDIA } else { 0 };
    let options = LabOptions {
        address,
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "call command test".into() },
    };
    let clock = Arc::new(AtomicU64::new(wall_ms()));
    let server_clock = clock.clone();
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let server = match media.map(|chat| media_link::load(chat).unwrap().unwrap()) {
        Some((issuer, link)) => server.with_media(issuer, link).unwrap(),
        None => server,
    };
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

fn endpoint(running: &Running, root_der: &[u8]) -> ServerEndpoint {
    ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(root_der), root_der).unwrap()
}

/// One person's devices: a microphone that hums and a speaker that keeps how loud the last sound was.
#[derive(Default)]
struct Devices {
    open: AtomicUsize,
    loud: Mutex<VecDeque<f32>>,
}

struct Hum {
    devices: Arc<Devices>,
    next: Instant,
    at: usize,
}

struct Ear {
    devices: Arc<Devices>,
    next: Instant,
}

struct Desk(Arc<Devices>);

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices::default())
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        self.0.open.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Hum { devices: self.0.clone(), next: Instant::now(), at: 0 }))
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Ok(Box::new(Ear { devices: self.0.clone(), next: Instant::now() }))
    }
}

impl Drop for Hum {
    fn drop(&mut self) {
        self.devices.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl CallMicrophone for Hum {
    /// Ten syllables a second, each at another pitch: a steady tone is taken for noise.
    fn frame(&mut self) -> Option<Vec<f32>> {
        if Instant::now() < self.next {
            return None;
        }
        self.next += FRAME;
        let from = self.at;
        self.at += SAMPLES;
        let hum = |at: usize| {
            let (part, pitch) = ((at % SYLLABLE) as f32, 400.0 + 40.0 * (at / SYLLABLE * 7 % 11) as f32);
            0.3 * (1.0 - (TAU * part / SYLLABLE as f32).cos()) * (TAU * pitch * part / 48_000.0).sin()
        };
        Some((from..self.at).map(hum).collect())
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallSpeaker for Ear {
    fn wants(&self) -> bool {
        Instant::now() >= self.next
    }

    fn play(&mut self, frame: &[f32]) {
        self.next += FRAME;
        let mut loud = self.devices.loud.lock().unwrap();
        loud.push_back(frame.iter().fold(0.0, |most, sample| sample.abs().max(most)));
        // The last 300 ms.
        if loud.len() > 15 {
            loud.pop_front();
        }
    }

    fn lost(&self) -> bool {
        false
    }
}

impl Devices {
    fn hears(&self) -> bool {
        self.loud.lock().unwrap().iter().any(|loud| *loud > 0.1)
    }

    fn silent(&self) -> bool {
        let loud = self.loud.lock().unwrap();
        loud.len() == 15 && loud.iter().all(|loud| *loud < 0.01)
    }
}

/// The media server.
struct Media {
    stop: Arc<AtomicBool>,
    serving: Option<JoinHandle<Result<(), String>>>,
    listener: Option<ControlListener>,
}

impl Media {
    /// `directory` has the media server's side of the link. The addresses are `0` ports the first time.
    fn start(directory: &Path, media: SocketAddr, control: SocketAddr) -> (Self, SocketAddr, SocketAddr) {
        let text = format!(
            "[media]\nserver-name = \"{MEDIA}\"\nlisten = \"{media}\"\nchat-server-key = \"chat-server.key\"\n\n[control]\nlisten = \"{control}\"\ncertificate = \"media.pem\"\nkey = \"media-key.pem\"\nchat-server-ca = \"chat-ca.pem\"\n"
        );
        let settings = config::load(&private(&directory.join("media.toml"), text.as_bytes())).unwrap();
        let control = settings.settings.control.clone().unwrap();
        let (socket, server) = serve::bind(&settings).unwrap();
        let address = socket.local_addr().unwrap();
        let (handle, mut requests) = intake::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let listener = ControlListener::start(control.listen, tls_config(directory, &control).unwrap(), handle, stop.clone()).unwrap();
        let control = listener.local_addr();
        let flag = stop.clone();
        let serving = thread::spawn(move || serve::run(&socket, server, &mut requests, &flag).map_err(|error| error.to_string()));
        (Self { stop, serving: Some(serving), listener: Some(listener) }, address, control)
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(serving) = self.serving.take() {
            let _ = serving.join();
        }
        if let Some(listener) = self.listener.take() {
            listener.join();
        }
    }
}

/// Write a file only its owner can read.
fn private(path: &Path, bytes: &[u8]) -> PathBuf {
    fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    path.to_path_buf()
}

/// `call_command::run` on a thread of its own, as a terminal would have it.
struct Terminal {
    lines: Option<Sender<String>>,
    said: Arc<Mutex<Vec<String>>>,
    devices: Arc<Devices>,
    end: JoinHandle<Result<(), String>>,
}

impl Terminal {
    fn types(&self, line: &str) {
        self.lines.as_ref().unwrap().send(line.to_owned()).unwrap();
    }

    fn says(&self, text: &str) -> bool {
        self.said.lock().unwrap().iter().any(|line| line.contains(text))
    }

    fn is_told(&self, text: &str) {
        until(text, || self.says(text), || format!("{:?}", self.said.lock().unwrap()));
    }

    fn over(self) -> Result<(), String> {
        let (end, said) = (self.end, self.said);
        until("the command ends", || end.is_finished(), || format!("{:?}", said.lock().unwrap()));
        end.join().unwrap()
    }
}

fn until(what: &str, want: impl Fn() -> bool, now: impl Fn() -> String) {
    let end = Instant::now() + Duration::from_secs(40);
    while !want() {
        assert!(Instant::now() < end, "never: {what}; {}", now());
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_call_is_run_from_the_command_line() {
    let directory = Scratch(std::env::temp_dir().join(format!("crewcraft-t454-{}-{}", std::process::id(), wall_ms())));
    let (home, chat, media_home) = (directory.0.join("server"), directory.0.join("chat"), directory.0.join("media"));
    for new in [&directory.0, &chat, &media_home] {
        fs::create_dir(new).unwrap();
    }
    let setup_time = wall_ms();
    let mut state = LabInstallation::initialize(&home, setup_time).unwrap();
    let fingerprint = state.issuer.root_fingerprint();
    let root_der = state.issuer.root_certificate().to_vec();
    let people = [
        Person { email: ALICE, secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]) },
        Person { email: BOB, secret: [19; 20], invitation: EnrollmentCode::from_bytes([2; 20]) },
    ];
    for person in &people {
        let invite = Invite { email: person.email.into(), bootstrap_pub: person.invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
        state.accounts.issue_invite(invite, setup_time).unwrap();
    }
    let room = state.rooms.create_room(ALICE, "Project").unwrap();
    state.rooms.add_member(&room, ALICE, BOB, Role::Member).unwrap();
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let running = start(state, any, setup_time, people.iter().map(|person| person.secret).collect(), None);
    let devices: Vec<_> = people.iter().map(|person| person.enroll(&endpoint(&running, &root_der), &running.clock)).collect();
    running.stop();

    media_link::issue_link(&chat, &media_home, MEDIA, wall_ms()).unwrap();
    let media_key = Issuer::generate().unwrap();
    private(&chat.join("media.key"), &media_key);
    let public: String = Issuer::from_pkcs8(&media_key).unwrap().public_key().iter().map(|byte| format!("{byte:02x}")).collect();
    private(&media_home.join("chat-server.key"), format!("{public}\n").as_bytes());
    let (_media, media_address, control) = Media::start(&media_home, any, any);
    let link = format!(
        "[media]\nserver-name = \"{MEDIA}\"\naddress = \"{media_address}\"\ncontrol = \"{control}\"\nkey = \"media.key\"\nca-bundle = \"media-ca.pem\"\nclient-certificate = \"media-client.pem\"\nclient-key = \"media-client-key.pem\"\n"
    );
    private(&chat.join("media.toml"), link.as_bytes());

    let state = LabInstallation::open(&home, fingerprint, wall_ms()).unwrap();
    let running = start(state, any, wall_ms() + STEP_MS, Vec::new(), Some(&chat));
    let config =
        WorkerConfig { poll_interval: Duration::from_millis(100), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
    let enter = |who: usize| {
        let own = Arc::new(Devices::default());
        let desk = CallDesk::new(Arc::new(Desk(own.clone())), DeviceChoice::default());
        let installed = Installed { sound: Some(Arc::new(desk)), ..Installed::kept_nowhere() };
        let started = Worker::start_installed(endpoint(&running, &root_der), devices[who].clone(), config, installed, || {}).unwrap();
        running.advance(STEP_MS);
        let code = people[who].code_at(clock_now(&running.clock));
        (started, own, Credentials::new(people[who].email, PASSWORD, &code).unwrap())
    };
    let command = |room: &str, wrong: bool| {
        let (worker, own, credentials) = enter(0);
        // A code of another time is a wrong one.
        let credentials = if wrong { Credentials::new(people[0].email, PASSWORD, "000000").unwrap() } else { credentials };
        let (lines, typed) = mpsc::channel();
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let (log, room) = (said.clone(), room.to_owned());
        let end =
            thread::spawn(move || call_command::run(&worker, credentials, &room, &typed, &mut |line| log.lock().unwrap().push(line.to_owned())));
        Terminal { lines: Some(lines), said, devices: own, end }
    };

    // Nobody is in a call: this starts it, and somebody with the app joins.
    let alice = command(&room, false);
    // Typed before the call is there, it waits for it.
    alice.types("nonsense");
    alice.is_told("You are in the call in");
    alice.is_told("Use mute, unmute, camera on, camera off, screen on, screen off, who, leave.");
    let ((bob, events), bob_devices, credentials) = enter(1);
    assert!(bob.sign_in(credentials));
    let (call, people) = (Mutex::new(None), Mutex::new(Vec::new()));
    let bob_sees = |want: &[&str]| {
        until(
            "Bob sees who is in the call",
            || {
                while let Ok(event) = events.try_recv() {
                    if let Event::Calls { open, .. } = event {
                        *call.lock().unwrap() = open.as_ref().map(|open| open.call);
                        *people.lock().unwrap() = open.map(|open| open.participants).unwrap_or_default();
                    }
                }
                *people.lock().unwrap() == want
            },
            || format!("{people:?}"),
        );
        call.lock().unwrap().unwrap()
    };
    let first = bob_sees(&[ALICE]);
    assert!(bob.send(Command::CallJoin { room: room.clone(), call: first }));
    until("they hear each other", || bob_devices.hears() && alice.devices.hears(), || format!("{:?}", alice.said.lock().unwrap()));
    assert!(alice.says("The sound is connected."));
    until(
        "who is there and speaks",
        || {
            alice.types("who");
            thread::sleep(Duration::from_millis(200));
            alice.says(&format!("In the call: {ALICE}, {BOB} (speaking)."))
        },
        || format!("{:?}", alice.said.lock().unwrap()),
    );

    alice.types("mute");
    alice.is_told("Your microphone is muted.");
    until("Bob hears nothing", || bob_devices.silent(), String::new);
    alice.types("unmute");
    alice.is_told("Your microphone is on.");
    until("Bob hears her again", || bob_devices.hears(), String::new);

    // She leaves: the command is over, her microphone closed, and the call goes on without her.
    alice.types("leave");
    let own = alice.devices.clone();
    assert_eq!(alice.over(), Ok(()));
    assert_eq!(own.open.load(Ordering::SeqCst), 0);
    bob_sees(&[BOB]);

    // Again: the same call, not another one. A terminal that closes leaves it too.
    let mut alice = command(&room, false);
    alice.is_told("The sound is connected.");
    assert_eq!(bob_sees(&[ALICE, BOB]), first);
    alice.lines = None;
    assert_eq!(alice.over(), Ok(()));
    bob_sees(&[BOB]);

    // No call: a room that is not there, and a wrong code. The command says why.
    for (room, wrong) in [("no-such-room", false), (room.as_str(), true)] {
        let why = command(room, wrong).over();
        assert!(why.as_ref().is_err_and(|why| !why.is_empty()), "{why:?}");
    }
    assert_eq!(bob_sees(&[BOB]), first);
    drop(bob);
    running.stop();
}
