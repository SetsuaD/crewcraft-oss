//! T565 end to end: two people in one call, one from the command line and one with the app, over the real chat server and
//! media server. Whoever leads the call lets only presenters speak: the other's microphone is muted and stays it until they
//! present or everybody may speak again. And what the chat server says of a call's limits arrives at the media server's loop.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeSet, VecDeque};
use std::f32::consts::TAU;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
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
use crewcraft::worker::{Event, Installed, Problem, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_media::intake::{Intake, Request};
use crewcraft_media::{Limits, config, intake, serve};
use crewcraft_media_auth::Issuer;
use crewcraft_media_server::control::{ControlListener, tls_config};
use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::call_roles::{EVERYTHING, SHARE, SHOW, SPEAK};
use crewcraft_proto::frame::{encode, read_frame};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::media_control::{ControlMessage, MAX_CONTROL_MESSAGE, decode_control, encode_control};
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_LIST_ROOMS, FEATURE_MEDIA, FEATURE_MORE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::media_link;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::{Command, DeviceChoice, DeviceTrouble, SoundDevices, SoundLink};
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
    let features = FEATURE_LIST_ROOMS | FEATURE_CALLS | FEATURE_MORE | if media.is_some() { FEATURE_MEDIA } else { 0 };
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
fn only_presenters_are_heard() {
    let directory = Scratch(std::env::temp_dir().join(format!("crewcraft-t565-{}-{}", std::process::id(), wall_ms())));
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
    let ((bob, events), _own, credentials) = enter(1);
    assert!(bob.sign_in(credentials));
    let events = Mutex::new(events);
    let next = |what: &str, want: &mut dyn FnMut(Event) -> bool| {
        let events = events.lock().unwrap();
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("never: {what}"));
            if want(event) {
                return;
            }
        }
    };
    let mut call = 0;
    next("the call", &mut |event| match event {
        Event::Calls { open: Some(open), .. } => {
            call = open.call;
            true
        }
        _ => false,
    });
    assert!(bob.send(Command::CallJoin { room: room.clone(), call }));
    next("the sound", &mut |event| matches!(event, Event::CallSound(sound) if sound.link == SoundLink::Connected && !sound.muted));
    let does = |act| assert!(bob.send(Command::CallAct { act }));

    // She made the room and leads the call.
    until("she hears him", || alice.devices.hears(), String::new);
    alice.types("only presenters sing");
    alice.is_told("Use only presenters with speak, show or share");
    alice.types("only presenters speak share");
    next("he is muted", &mut |event| matches!(event, Event::CallSound(sound) if sound.muted));
    alice.is_told("Only presenters may speak and share a screen.");
    until("she hears nothing of him", || alice.devices.silent(), String::new);
    assert!(!alice.says("Your microphone is muted."));
    assert!(bob.send(Command::CallMute { on: false }));
    next("that he may not", &mut |event| matches!(event, Event::Failed(Problem::OnlyPresenters(SPEAK))));
    does(CallAct::Present(ALICE.into()));
    next("that he does not lead", &mut |event| matches!(event, Event::Failed(Problem::Refused(_))));

    alice.types(&format!("present {BOB}"));
    alice.is_told(&format!("{BOB} presents."));
    // For a moment after he was muted he still counts as speaking, so she asks until he does not.
    let presents = || {
        alice.types("who");
        thread::sleep(Duration::from_millis(100));
        alice.says(&format!("{BOB} (presenter)"))
    };
    until("she sees that he presents", presents, || format!("{:?}", alice.said.lock().unwrap()));
    next("that he may", &mut |event| {
        assert!(!matches!(&event, Event::CallSound(sound) if !sound.muted), "his microphone came on");
        matches!(event, Event::CallNow(now) if now.allows(BOB) == EVERYTHING)
    });
    assert!(bob.send(Command::CallMute { on: false }));
    next("he speaks", &mut |event| matches!(event, Event::CallSound(sound) if !sound.muted));
    until("she hears him again", || alice.devices.hears(), String::new);
    alice.types(&format!("present no more {BOB}"));
    next("he is muted again", &mut |event| matches!(event, Event::CallSound(sound) if sound.muted));
    alice.is_told(&format!("{BOB} presents no more."));
    alice.types("everybody");
    alice.is_told("Everybody may speak, show a camera and share a screen.");
    next("that everybody may", &mut |event| matches!(event, Event::CallNow(now) if now.allows(BOB) == EVERYTHING));
    assert!(bob.send(Command::CallMute { on: false }));
    next("he speaks as everybody may", &mut |event| matches!(event, Event::CallSound(sound) if !sound.muted));
    alice.types("leave");
    assert_eq!(alice.over(), Ok(()));
    drop(bob);
    running.stop();
}

/// What a chat server says of a call is what the media server's loop is asked to do.
#[test]
fn the_control_connection_passes_each_limit_on() {
    let files = Scratch(std::env::temp_dir().join(format!("crewcraft-t565-control-{}-{}", std::process::id(), wall_ms())));
    let (chat, media) = (files.0.join("chat"), files.0.join("media"));
    fs::create_dir_all(&chat).unwrap();
    media_link::issue_link(&chat, &media, MEDIA, wall_ms()).unwrap();
    let [certificate, key, chat_server_ca] = media_link::MEDIA_LINK_FILES.map(str::to_owned);
    let control = config::ControlSettings { listen: "127.0.0.1:0".parse().unwrap(), certificate, key, chat_server_ca };
    let stop = Arc::new(AtomicBool::new(false));
    let (handle, mut requests) = intake::channel();
    let listener = ControlListener::start(control.listen, tls_config(&media, &control).unwrap(), handle, stop.clone()).unwrap();
    let read = |name: &str| fs::read(chat.join(name)).unwrap();
    let roots = crewcraft_tls::pem::roots(&read(media_link::CHAT_LINK_FILES[0])).unwrap();
    let identity = crewcraft_tls::pem::identity(&read(media_link::CHAT_LINK_FILES[1]), &read(media_link::CHAT_LINK_FILES[2])).unwrap();
    let tcp = TcpStream::connect_timeout(&listener.local_addr(), WAIT).unwrap();
    tcp.set_read_timeout(Some(WAIT)).unwrap();
    let mut client = crewcraft_tls::connect(tcp, client_config(roots, Some(identity)).unwrap(), MEDIA.try_into().unwrap()).unwrap();
    for (seq, what) in (1..).zip([SPEAK, SHOW, SHARE, 0]) {
        let message = ControlMessage::Limits { seq, call: 42, what, people: vec![BOB.into()] };
        client.write_all(&encode(&encode_control(&message).unwrap()).unwrap()).unwrap();
        client.flush().unwrap();
        let mut taken = Vec::new();
        let end = Instant::now() + WAIT;
        while taken.is_empty() && Instant::now() < end {
            requests.take(&mut taken);
            thread::sleep(Duration::from_millis(5));
        }
        let Some(Request::Limit { call: 42, limits, applied }) = taken.pop() else { panic!("no limits for call 42") };
        let people = BTreeSet::from([BOB.to_owned()]);
        assert_eq!(limits, Limits { microphone: what == SPEAK, camera: what == SHOW, screen: what == SHARE, people });
        // Nothing is acknowledged before it is so.
        client.sock.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        assert!(client.read(&mut [0]).is_err());
        client.sock.set_read_timeout(Some(WAIT)).unwrap();
        applied.send(()).unwrap();
        let frame = read_frame(&mut client, MAX_CONTROL_MESSAGE).unwrap().unwrap();
        assert_eq!(decode_control(frame.payload()).unwrap(), ControlMessage::Ack { seq });
    }
    stop.store(true, Ordering::Release);
    listener.join();
}
