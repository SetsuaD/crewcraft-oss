//! T649 end to end: a call on hold, over the real chat server and media server. Whoever holds it is not heard and has the
//! microphone closed, the other is told, a second call goes on meanwhile, and each can be taken up again; a call on hold is
//! kept, also when that takes long, and ends here when the person goes on with it on another device.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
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
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_MEDIA, FEATURE_MORE};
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
    let features = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_CALLS | FEATURE_MORE | if media.is_some() { FEATURE_MEDIA } else { 0 };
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
fn a_call_waits_while_it_is_on_hold() {
    let directory = Scratch(std::env::temp_dir().join(format!("crewcraft-t649-{}-{}", std::process::id(), wall_ms())));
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
    let other = state.rooms.create_room(BOB, "Other").unwrap();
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
    let command = |room: &str| {
        let (worker, own, credentials) = enter(0);
        let (lines, typed) = mpsc::channel();
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let (log, room) = (said.clone(), room.to_owned());
        let end =
            thread::spawn(move || call_command::run(&worker, credentials, &room, &typed, &mut |line| log.lock().unwrap().push(line.to_owned())));
        Terminal { lines: Some(lines), said, devices: own, end }
    };

    let alice = command(&room);
    alice.is_told("You are in the call in");
    let enter_bob = || {
        let ((bob, events), own, credentials) = enter(1);
        assert!(bob.sign_in(credentials));
        (bob, events, own)
    };
    let (bob, events, own) = enter_bob();
    let mut call = 0;
    next(&events, "the call", &mut |event| match event {
        Event::Calls { open: Some(open), .. } => {
            call = open.call;
            true
        }
        _ => false,
    });
    let join = || Command::CallJoin { room: room.clone(), call };
    assert!(bob.send(join()));
    until("she hears him", || alice.devices.hears(), String::new);

    assert!(bob.send(Command::CallHold { then: None }));
    next(&events, "it is on hold", &mut |event| matches!(event, Event::HeldCalls { calls, over: None } if calls == [(room.clone(), call)]));
    next(&events, "he is in no call", &mut |event| matches!(event, Event::LeftCall { reason: None, .. }));
    alice.is_told(&format!("{BOB}: on hold."));
    until("she hears nothing of him", || alice.devices.silent(), String::new);
    until("his microphone is closed", || own.open.load(Ordering::SeqCst) == 0, String::new);

    // Another call meanwhile. Going back to the first puts that one on hold.
    assert!(bob.send(Command::CallStart { room: other.clone(), video: false }));
    let mut second = 0;
    next(&events, "the other call", &mut |event| match event {
        Event::InCall { room, call } => {
            second = call;
            room == other
        }
        Event::HeldCalls { calls, .. } => panic!("the first stays on hold: {calls:?}"),
        _ => false,
    });
    assert!(bob.send(join()));
    next(&events, "the other one is on hold", &mut |event| matches!(event, Event::HeldCalls { calls, .. } if calls == [(other.clone(), second)]));
    alice.is_told(&format!("{BOB}: not on hold any more."));
    until("she hears him again", || alice.devices.hears(), String::new);

    // She holds it from the command line, and goes on.
    alice.types("hold");
    alice.is_told("The call is on hold.");
    next(&events, "he is told", &mut |event| matches!(event, Event::CallNow(now) if now.held == [ALICE]));
    until("her microphone is closed", || alice.devices.open.load(Ordering::SeqCst) == 0, String::new);
    alice.types("resume");
    alice.is_told("You are in the call again.");
    until("she is back", || alice.devices.hears(), String::new);

    // He holds it for longer than the server waits for somebody who says nothing.
    assert!(bob.send(Command::CallHold { then: None }));
    next(&events, "both are on hold", &mut |event| matches!(event, Event::HeldCalls { calls, .. } if calls.len() == 2));
    for _ in 0..2 {
        running.advance(60_000);
        let end = Instant::now() + Duration::from_secs(22);
        while let Ok(event) = events.recv_timeout(end.saturating_duration_since(Instant::now())) {
            assert!(!matches!(event, Event::HeldCalls { .. }), "it is kept: {event:?}");
        }
    }

    // He goes on with it on another device, which this one does not put on hold again.
    let (again, there, ears) = enter_bob();
    assert!(again.send(join()));
    next(&events, "it is gone here", &mut |event| matches!(event, Event::HeldCalls { calls, over: None } if calls == [(other.clone(), second)]));
    until("she hears him there", || alice.devices.hears(), String::new);

    // She goes on with him in a new room, where she is as muted as she was (T650).
    alice.types("mute");
    alice.types(&format!("bring {BOB}"));
    alice.is_told("The call goes on in the new room");
    let mut third = (String::new(), 0);
    next(&there, "she rings him there", &mut |event| match event {
        Event::Rung { room, call, .. } => {
            third = (room, call);
            true
        }
        _ => false,
    });
    let (room, call) = third;
    assert!(again.send(Command::CallJoin { room, call }));
    until("she hears him in the new room", || alice.devices.hears(), String::new);
    thread::sleep(Duration::from_secs(5));
    assert!(ears.silent(), "he hears nothing of her");
    alice.types("unmute");
    until("he hears her", || ears.hears(), String::new);
    alice.types("leave");
    assert_eq!(alice.over(), Ok(()));
    drop((bob, again));
    running.stop();
}

fn next(events: &Receiver<Event>, what: &str, want: &mut dyn FnMut(Event) -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("never: {what}"));
        if want(event) {
            return;
        }
    }
}
