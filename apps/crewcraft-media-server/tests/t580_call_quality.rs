//! T580: the operator can see why calls had no sound. Two whole connection workers on the chat server and the media server
//! leave their calls: a good one in which one has no microphone, one that loses its connection, one whose media server does
//! not answer (its report waits until the chat server is there again), and one from which nothing comes through to the app.
//! Real parts: both servers with their link, enrollment, UDP on loopback, the encryption. Synthetic: the people, the
//! devices, the clock of the sign-in codes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::fs;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_LIST_ROOMS, FEATURE_MEDIA, FEATURE_MORE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::media_link;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::{CallSoundState, Command, DeviceChoice, DeviceTrouble, SoundDevices, SoundLink};
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const MEDIA: &str = "media.example.org";
const FRAME: Duration = Duration::from_millis(20);
const SAMPLES: usize = 960;
/// How much of the latest sound is listened to: 300 ms.
const LISTEN: usize = 15 * SAMPLES;
const SYLLABLE: usize = 5 * SAMPLES;
const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic meeting line password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";
const DAY_MS: u64 = 86_400_000;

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
    let features = FEATURE_LIST_ROOMS | FEATURE_CALLS | FEATURE_MORE | if media.is_some() { FEATURE_MEDIA } else { 0 };
    let options = LabOptions {
        address,
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "call sound test".into() },
    };
    // A server that starts again wants the port it had, which another test's connection can have for a while.
    let mut tries = 0;
    while address.port() != 0 && tries < 200 && std::net::TcpListener::bind(address).is_err() {
        thread::sleep(Duration::from_millis(100));
        tries += 1;
    }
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

/// One person's devices: a microphone that hums, a speaker that remembers.
#[derive(Default)]
struct Devices {
    tone: f32,
    missing: AtomicBool,
    /// How many microphones are open now, and how many ever were; the open one is lost once.
    open: AtomicUsize,
    opened: AtomicUsize,
    unplugged: AtomicBool,
    heard: Mutex<Vec<f32>>,
    /// Says nothing: the microphone takes what the speaker played two frames ago, half as loud.
    listens: AtomicBool,
    room: Mutex<VecDeque<f32>>,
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

/// The app's handle on them.
struct Desk(Arc<Devices>);

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices::default())
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        if self.0.missing.load(Ordering::SeqCst) {
            return Err(DeviceTrouble::Missing);
        }
        self.0.open.fetch_add(1, Ordering::SeqCst);
        self.0.opened.fetch_add(1, Ordering::SeqCst);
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
    fn frame(&mut self) -> Option<Vec<f32>> {
        if Instant::now() < self.next {
            return None;
        }
        self.next += FRAME;
        if self.devices.listens.load(Ordering::SeqCst) {
            let mut room = self.devices.room.lock().unwrap();
            let there = if room.len() >= 3 * SAMPLES { SAMPLES } else { 0 };
            let mut taken: Vec<f32> = room.drain(..there).map(|played| 0.5 * played).collect();
            taken.resize(SAMPLES, 0.0);
            return Some(taken);
        }
        let from = self.at;
        self.at += SAMPLES;
        // Ten syllables a second, each at another pitch near the tone: a sound that repeats itself is taken for an echo or
        // for noise, and no voice does.
        let taken = (from..self.at)
            .map(|at| {
                let (syllable, part) = (at / SYLLABLE, (at % SYLLABLE) as f32 / SYLLABLE as f32);
                let random = (syllable as u32 ^ self.devices.tone.to_bits()).wrapping_mul(2_654_435_761) >> 24;
                let pitch = self.devices.tone * (0.92 + 0.16 * random as f32 / 256.0);
                0.3 * (1.0 - (TAU * part).cos()) * (TAU * pitch * (at % SYLLABLE) as f32 / 48_000.0).sin()
            })
            .collect();
        Some(taken)
    }

    fn lost(&self) -> bool {
        self.devices.unplugged.swap(false, Ordering::SeqCst)
    }
}

impl CallSpeaker for Ear {
    fn wants(&self) -> bool {
        Instant::now() >= self.next
    }

    fn play(&mut self, frame: &[f32]) {
        self.next += FRAME;
        let mut room = self.devices.room.lock().unwrap();
        room.extend(frame);
        let over = room.len().saturating_sub(5 * SAMPLES);
        room.drain(..over);
        let mut heard = self.devices.heard.lock().unwrap();
        heard.extend_from_slice(frame);
        let over = heard.len().saturating_sub(LISTEN);
        heard.drain(..over);
    }

    fn lost(&self) -> bool {
        false
    }
}

impl Devices {
    fn new(tone: f32) -> Arc<Self> {
        Arc::new(Self { tone, ..Self::default() })
    }

    /// How strong the sound around `tone` is in what the speaker played last.
    fn strength(&self, tone: f32) -> f32 {
        let heard = self.heard.lock().unwrap();
        let mut energy = 0.0;
        for line in (0..).map(|line| 0.9 * tone + 10.0 * line as f32).take_while(|line| *line < 1.1 * tone) {
            let turn = 2.0 * (TAU * line / 48_000.0).cos();
            let (last, before) = heard.iter().fold((0.0, 0.0), |(last, before), sample| (sample + turn * last - before, last));
            energy += last * last + before * before - turn * last * before;
        }
        2.0 * energy.sqrt() / LISTEN as f32
    }

    fn hears(&self, other: &Self) -> bool {
        self.strength(other.tone) > 0.05
    }
}

/// The media server, on ports it keeps when it comes back.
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

/// Somebody's app.
struct App {
    worker: Worker,
    events: Receiver<Event>,
    devices: Arc<Devices>,
    sound: Option<CallSoundState>,
    call: Option<u64>,
    reason: Option<String>,
    seen: VecDeque<String>,
}

impl App {
    fn turn(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.seen.push_back(format!("{event:?}").chars().take(300).collect());
            if self.seen.len() > 24 {
                self.seen.pop_front();
            }
            match event {
                Event::CallSound(sound) => self.sound = Some(sound),
                Event::InCall { call, .. } => self.call = Some(call),
                Event::LeftCall { reason, .. } => (self.call, self.reason, self.sound) = (None, reason, None),
                _ => {}
            }
        }
    }

    fn says(&self, want: impl Fn(&CallSoundState) -> bool) -> bool {
        self.sound.as_ref().is_some_and(want)
    }

    fn microphone_closed(&self) -> bool {
        self.devices.open.load(Ordering::SeqCst) == 0
    }
}

fn until(what: &str, apps: &mut [App; 2], want: impl Fn(&[App; 2]) -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        apps.iter_mut().for_each(App::turn);
        if want(apps) {
            return;
        }
        let strengths = [apps[0].devices.strength(apps[1].devices.tone), apps[1].devices.strength(apps[0].devices.tone)];
        assert!(
            Instant::now() < end,
            "never: {what}; {strengths:?} {:?} {:?}\n{:#?}\n{:#?}",
            apps[0].sound,
            apps[1].sound,
            apps[0].seen,
            apps[1].seen
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_operator_sees_why_calls_had_no_sound() {
    let directory = Scratch(std::env::temp_dir().join(format!("crewcraft-t580-{}-{}", std::process::id(), wall_ms())));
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
    let (media, media_address, control) = Media::start(&media_home, any, any);
    let link = |media_address: SocketAddr| {
        format!(
            "[media]\nserver-name = \"{MEDIA}\"\naddress = \"{media_address}\"\ncontrol = \"{control}\"\nkey = \"media.key\"\nca-bundle = \"media-ca.pem\"\nclient-certificate = \"media-client.pem\"\nclient-key = \"media-client-key.pem\"\n"
        )
    };
    private(&chat.join("media.toml"), link(media_address).as_bytes());

    let state = LabInstallation::open(&home, fingerprint, wall_ms()).unwrap();
    let running = start(state, any, wall_ms() + STEP_MS, Vec::new(), Some(&chat));
    let config =
        WorkerConfig { poll_interval: Duration::from_millis(100), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
    let enter = |running: &Running, who: usize, tone: f32| -> App {
        let own = Devices::new(tone);
        let installed =
            Installed { sound: Some(Arc::new(CallDesk::new(Arc::new(Desk(own.clone())), DeviceChoice::default()))), ..Installed::kept_nowhere() };
        let (worker, events) = Worker::start_installed(endpoint(running, &root_der), devices[who].clone(), config, installed, || {}).unwrap();
        running.advance(STEP_MS);
        let code = people[who].code_at(clock_now(&running.clock));
        assert!(worker.sign_in(Credentials::new(people[who].email, PASSWORD, &code).unwrap()));
        App { worker, events, devices: own, sound: None, call: None, reason: None, seen: VecDeque::new() }
    };
    let mut apps = [enter(&running, 0, 440.0), enter(&running, 1, 1_000.0)];

    let counts = |rooms: &DurableServer| rooms.call_quality(wall_ms() + DAY_MS, 3).1;
    // Bob has no microphone. Each app has something to say once it is out of the call.
    apps[1].devices.missing.store(true, Ordering::SeqCst);
    let begin = |apps: &mut [App; 2]| {
        assert!(apps[0].worker.send(Command::CallStart { room: room.clone(), video: false }));
        until("Alice in a call", apps, |[alice, _]| alice.call.is_some());
        apps[0].call.unwrap()
    };
    let leave = |apps: &mut [App; 2], who: usize, call: u64| {
        assert!(apps[who].worker.send(Command::CallLeave { room: room.clone(), call }));
        until("out of the call", apps, |apps| apps[who].call.is_none() && apps[who].microphone_closed());
    };
    let call = begin(&mut apps);
    assert!(apps[1].worker.send(Command::CallJoin { room: room.clone(), call }));
    until("Bob hears Alice", &mut apps, |[alice, bob]| bob.devices.hears(&alice.devices) && alice.says(|sound| sound.link == SoundLink::Connected));
    leave(&mut apps, 1, call);
    leave(&mut apps, 0, call);

    // The connection is lost, and she gives up.
    let call = begin(&mut apps);
    until("connected", &mut apps, |[alice, _]| alice.says(|sound| sound.link == SoundLink::Connected));
    drop(media);
    until("no sound", &mut apps, |[alice, _]| alice.says(|sound| sound.link == SoundLink::Connecting));
    thread::sleep(Duration::from_millis(3_500));
    leave(&mut apps, 0, call);

    // Nobody answers. She leaves while the chat server is away too, and it hears of that when it is back.
    let call = begin(&mut apps);
    thread::sleep(Duration::from_millis(5_500));
    let address = running.address;
    running.stop();
    leave(&mut apps, 0, call);

    // The media server is there, but the address the apps are told leads to nowhere.
    let (_media, ..) = Media::start(&media_home, any, control);
    let nowhere = UdpSocket::bind(any).unwrap();
    private(&chat.join("media.toml"), link(nowhere.local_addr().unwrap()).as_bytes());
    let state = LabInstallation::open(&home, fingerprint, wall_ms()).unwrap();
    let before = counts(&state.rooms);
    assert_eq!((before.reports, before.connected, before.cut, before.no_microphone), (3, 3, 1, 1), "{before:?}");
    assert_eq!((before.no_server, before.no_way, before.no_speaker), (0, 0, 0), "{before:?}");
    assert!(before.wait_ms().is_some_and(|wait| wait < 5_000), "{before:?}");
    let running = start(state, address, wall_ms() + 2 * STEP_MS, Vec::new(), Some(&chat));
    apps[0].seen.clear();
    until("back", &mut apps, |[alice, _]| alice.seen.iter().any(|event| event.starts_with("SignedIn")));
    // She is in no other call: her app says it by itself.
    thread::sleep(Duration::from_secs(1));
    running.stop();
    let state = LabInstallation::open(&home, fingerprint, wall_ms()).unwrap();
    let waited = counts(&state.rooms);
    assert_eq!((waited.reports, waited.no_server), (4, 1), "{waited:?}");
    let running = start(state, address, wall_ms() + 3 * STEP_MS, Vec::new(), Some(&chat));
    apps[0].seen.clear();
    until("back again", &mut apps, |[alice, _]| alice.seen.iter().any(|event| event.starts_with("SignedIn")));
    let call = begin(&mut apps);
    thread::sleep(Duration::from_millis(6_500));
    leave(&mut apps, 0, call);

    drop(apps);
    running.stop();
    let state = LabInstallation::open(&home, fingerprint, wall_ms()).unwrap();
    let after = counts(&state.rooms);
    assert_eq!((after.reports, after.connected, after.no_server, after.no_way), (5, 3, 1, 1), "{after:?}");
}
