//! T451: a call has sound in the app. Two whole connection workers, with a microphone that hums around one tone each and a
//! speaker that remembers what it played and can be heard in the microphone, on the chat server and the media server:
//! each hears the other and not themselves; mute and unmute; a microphone that goes away and one that is not there; leaving and coming back; the media
//! server going away and back; the microphone closes when the call or the sign-in ends; a server without media says so.
//! Real parts: both servers with their link, enrollment, UDP on loopback, the encryption. Synthetic: the people, the
//! devices, the clock of the sign-in codes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::fs;
use std::io;
use std::net::SocketAddr;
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
const CLEO: &str = "cleo@example.org";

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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "call sound test".into() },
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

    fn silent(&self) -> bool {
        let heard = self.heard.lock().unwrap();
        heard.len() == LISTEN && heard.iter().all(|sample| sample.abs() < 0.01)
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

fn both_hear(apps: &[App; 2]) -> bool {
    let [alice, bob] = apps;
    let heard = alice.devices.hears(&bob.devices) && bob.devices.hears(&alice.devices);
    heard && [alice, bob].iter().all(|app| app.says(|sound| sound.link == SoundLink::Connected))
}

#[test]
fn two_apps_hear_each_other_in_a_call() {
    let directory = Scratch(std::env::temp_dir().join(format!("crewcraft-t451-{}-{}", std::process::id(), wall_ms())));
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
        Person { email: CLEO, secret: [23; 20], invitation: EnrollmentCode::from_bytes([3; 20]) },
    ];
    for person in &people {
        let invite = Invite { email: person.email.into(), bootstrap_pub: person.invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
        state.accounts.issue_invite(invite, setup_time).unwrap();
    }
    let room = state.rooms.create_room(ALICE, "Project").unwrap();
    state.rooms.add_member(&room, ALICE, BOB, Role::Member).unwrap();
    state.rooms.add_member(&room, ALICE, CLEO, Role::Member).unwrap();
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
    let link = format!(
        "[media]\nserver-name = \"{MEDIA}\"\naddress = \"{media_address}\"\ncontrol = \"{control}\"\nkey = \"media.key\"\nca-bundle = \"media-ca.pem\"\nclient-certificate = \"media-client.pem\"\nclient-key = \"media-client-key.pem\"\n"
    );
    private(&chat.join("media.toml"), link.as_bytes());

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

    // Each hears the other and not themselves, and both apps know who speaks.
    assert!(apps[0].worker.send(Command::CallStart { room: room.clone(), video: false }));
    until("Alice in a call", &mut apps, |[alice, _]| alice.call.is_some());
    let call = apps[0].call.unwrap();
    // At first Bob only listens, with his speaker beside his microphone: Alice does not hear herself (T453).
    apps[1].devices.listens.store(true, Ordering::SeqCst);
    assert!(apps[1].worker.send(Command::CallJoin { room: room.clone(), call }));
    until("Bob hears Alice", &mut apps, |[alice, bob]| bob.devices.hears(&alice.devices));
    // A busy computer drops sound, and then the echo has to be found again: one second without it is enough.
    let end = Instant::now() + WAIT;
    loop {
        let (mut heard, mut echo) = (0.0, 0.0);
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(100));
            heard += apps[1].devices.strength(apps[0].devices.tone);
            echo += apps[0].devices.strength(apps[0].devices.tone);
        }
        if heard > 0.25 && echo < heard / 10.0 {
            break;
        }
        assert!(Instant::now() < end, "Bob hears {heard} of Alice, and she {echo}");
    }
    apps[1].devices.listens.store(false, Ordering::SeqCst);
    until("both hear each other", &mut apps, both_hear);
    until("who speaks", &mut apps, |[alice, bob]| alice.says(|sound| sound.speaking == [BOB]) && bob.says(|sound| sound.speaking == [ALICE]));

    // Muted, she still hears him.
    assert!(apps[0].worker.send(Command::CallMute { on: true }));
    until("Alice is muted", &mut apps, |[alice, bob]| alice.says(|sound| sound.muted) && bob.devices.silent());
    until("and hears Bob", &mut apps, |[alice, bob]| alice.devices.hears(&bob.devices) && bob.says(|sound| sound.speaking.is_empty()));
    assert!(apps[0].worker.send(Command::CallMute { on: false }));
    until("Alice is heard again", &mut apps, both_hear);

    // Her microphone is unplugged, and none is there at first; then one is.
    apps[0].devices.missing.store(true, Ordering::SeqCst);
    apps[0].devices.unplugged.store(true, Ordering::SeqCst);
    until("no microphone", &mut apps, |[alice, bob]| {
        alice.says(|sound| sound.microphone == Some(DeviceTrouble::Missing)) && alice.devices.hears(&bob.devices) && bob.devices.silent()
    });
    apps[0].devices.missing.store(false, Ordering::SeqCst);
    until("another microphone", &mut apps, |apps| both_hear(apps) && apps[0].says(|sound| sound.microphone.is_none()));
    assert_eq!(apps[0].devices.opened.load(Ordering::SeqCst), 2);

    // Whoever leaves closes their microphone; whoever comes back is heard again, however often keys have changed.
    for who in [1, 1, 0] {
        let app = &apps[who].worker;
        assert!(app.send(Command::CallLeave { room: room.clone(), call }));
        until("one is out", &mut apps, |apps| apps[who].call.is_none() && apps[who].microphone_closed() && apps[1 - who].devices.silent());
        let app = &apps[who].worker;
        assert!(app.send(Command::CallJoin { room: room.clone(), call }));
        until("and back", &mut apps, both_hear);
    }

    // A third person comes and goes, which gives those who stay new keys: they go on hearing each other under them.
    let cleo = enter(&running, 2, 2_000.0);
    assert!(cleo.worker.send(Command::CallJoin { room: room.clone(), call }));
    until("all three hear each other", &mut apps, |apps| {
        both_hear(apps) && apps.iter().all(|app| app.devices.hears(&cleo.devices) && cleo.devices.hears(&app.devices))
    });
    assert!(cleo.worker.send(Command::CallLeave { room: room.clone(), call }));
    until("Cleo is out", &mut apps, |apps| cleo.microphone_closed() && !apps.iter().any(|app| app.devices.hears(&cleo.devices)));
    thread::sleep(Duration::from_secs(4));
    until("the two hear each other", &mut apps, both_hear);
    drop(cleo);

    // The media server goes away and comes back; nobody does anything.
    drop(media);
    until("no sound", &mut apps, |apps| {
        apps.iter().all(|app| app.devices.silent() && app.call == Some(call) && app.says(|sound| sound.link == SoundLink::Connecting))
    });
    let (_media, ..) = Media::start(&media_home, media_address, control);
    until("sound again", &mut apps, both_hear);

    // Signing out leaves the call at once, for the others too.
    assert!(apps[1].worker.sign_out());
    until("Bob signed out", &mut apps, |[alice, bob]| bob.microphone_closed() && alice.devices.silent());

    // The chat server goes away: the call goes on. It comes back without a media server and with Alice's session run out:
    // her microphone closes, and once she signs in again a call says that it has no sound.
    let address = running.address;
    running.stop();
    thread::sleep(Duration::from_millis(300));
    apps[0].turn();
    assert!(apps[0].call == Some(call) && !apps[0].microphone_closed());
    let state = LabInstallation::open(&home, fingerprint, wall_ms()).unwrap();
    let running = start(state, address, wall_ms() + 13 * 3_600_000, Vec::new(), None);
    until("Alice's session is over", &mut apps, |[alice, _]| alice.microphone_closed() && alice.seen.iter().any(|event| event == "SessionEnded"));
    let opened = apps[0].devices.opened.load(Ordering::SeqCst);
    let code = people[0].code_at(clock_now(&running.clock));
    assert!(apps[0].worker.sign_in(Credentials::new(ALICE, PASSWORD, &code).unwrap()));
    (apps[0].call, apps[0].sound) = (None, None);
    assert!(apps[0].worker.send(Command::CallStart { room, video: false }));
    until("no sound there", &mut apps, |[alice, _]| alice.call.is_some() && alice.says(|sound| sound.link == SoundLink::NotOffered));
    assert_eq!(apps[0].devices.opened.load(Ordering::SeqCst), opened);
    drop(apps);
    running.stop();
}
