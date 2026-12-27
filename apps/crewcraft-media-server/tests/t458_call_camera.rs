//! T458: a camera in a call. Two whole connection workers, each with a camera that shows one colour, on the chat server
//! and the media server: each sees the other's colour and their own; a camera turned off is gone; one that is unplugged
//! and one that is not there; somebody who comes later sees who shows theirs; the media server going away and back; the
//! camera closes and nothing is left to see when the call is over; and all of it from the command line.
//! Real parts: both servers with their link, enrollment, UDP on loopback, the encryption, the codec. Synthetic: the
//! people, the cameras, the clock of the sign-in codes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::call_pictures::CallCamera;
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
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallStage, Command, DeviceChoice, DeviceTrouble, SoundDevices};
use crewcraft_video::Frame;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const MEDIA: &str = "media.example.org";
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

/// `media`: where `media_link` set the chat server's side up; without it the server's calls have no pictures.
fn start(state: LabInstallation, address: SocketAddr, now_ms: u64, secrets: Vec<[u8; 20]>, media: Option<&Path>) -> Running {
    let features = FEATURE_LIST_ROOMS | FEATURE_CALLS | if media.is_some() { FEATURE_MEDIA } else { 0 };
    let options = LabOptions {
        address,
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "call camera test".into() },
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

/// A camera that shows one colour, and can be missing or unplugged. There is no sound here.
struct Lens {
    red: u8,
    missing: AtomicBool,
    unplugged: AtomicBool,
    open: AtomicUsize,
}

struct OpenLens {
    lens: Arc<Lens>,
    next: Instant,
}

struct Desk(Arc<Lens>);

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices::default())
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn camera(&self, _: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        if self.0.missing.load(Ordering::SeqCst) {
            return Err(DeviceTrouble::Missing);
        }
        self.0.open.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(OpenLens { lens: self.0.clone(), next: Instant::now() }))
    }
}

impl Drop for OpenLens {
    fn drop(&mut self) {
        self.lens.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl CallCamera for OpenLens {
    fn frame(&mut self) -> Option<Frame> {
        if Instant::now() < self.next {
            return None;
        }
        self.next += Duration::from_millis(66);
        let mut i420 = vec![110; 320 * 240];
        i420.resize(320 * 240 * 5 / 4, 128);
        i420.resize(320 * 240 * 3 / 2, self.lens.red);
        Frame::new(320, 240, i420)
    }

    fn lost(&self) -> bool {
        self.lens.unplugged.swap(false, Ordering::SeqCst)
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
    lens: Arc<Lens>,
    stage: CallStage,
    pictures: CallPicturesState,
    call: Option<u64>,
}

impl App {
    fn turn(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::CallPictures(pictures) => self.pictures = pictures,
                Event::InCall { call, .. } => self.call = Some(call),
                Event::LeftCall { .. } => (self.call, self.pictures) = (None, CallPicturesState::default()),
                _ => {}
            }
        }
    }

    /// How red the middle of `person`'s camera is here; `None` when there is nothing to see of it.
    fn red(&self, person: Option<&str>) -> Option<u8> {
        let pictures = self.stage.pictures();
        let image = &pictures.get(&(person.map(str::to_owned), CallPicture::Camera))?.image;
        Some(image.rgba[(image.width * (image.height + 1) / 2 * 4) as usize])
    }

    /// Whether that person's own colour is there, and the app says so.
    fn sees(&self, person: &str, lens: &Lens) -> bool {
        let shown = self.pictures.shown.contains(&(person.to_owned(), CallPicture::Camera));
        shown && self.red(Some(person)).is_some_and(|red| is(red, lens))
    }

    fn sees_nothing(&self) -> bool {
        self.pictures.shown.is_empty() && self.stage.pictures().keys().all(|(person, _)| person.is_none())
    }
}

/// Whether `red` is what a window shows of this camera's colour.
fn is(red: u8, lens: &Lens) -> bool {
    let shown = 1.164 * (110.0 - 16.0) + 1.596 * (f32::from(lens.red) - 128.0);
    (f32::from(red) - shown).abs() < 12.0
}

fn until(what: &str, apps: &mut [App; 2], want: impl Fn(&[App; 2]) -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        apps.iter_mut().for_each(App::turn);
        if want(apps) {
            return;
        }
        assert!(Instant::now() < end, "never: {what}; {:?} {:?} {:?} {:?}", apps[0].pictures, apps[1].pictures, apps[0].stage, apps[1].stage);
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn two_apps_see_each_other_in_a_call() {
    let directory = Scratch(std::env::temp_dir().join(format!("crewcraft-t458-{}-{}", std::process::id(), wall_ms())));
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
    let sign_in = |who: usize| {
        running.advance(STEP_MS);
        Credentials::new(people[who].email, PASSWORD, &people[who].code_at(clock_now(&running.clock))).unwrap()
    };
    let start_app = |who: usize, red: u8| {
        let lens = Arc::new(Lens { red, missing: AtomicBool::new(false), unplugged: AtomicBool::new(false), open: AtomicUsize::new(0) });
        let desk = Arc::new(CallDesk::new(Arc::new(Desk(lens.clone())), DeviceChoice::default()));
        let stage = desk.stage();
        let installed = Installed { sound: Some(desk), ..Installed::kept_nowhere() };
        let started = Worker::start_installed(endpoint(&running, &root_der), devices[who].clone(), config, installed, || {}).unwrap();
        (started, lens, stage)
    };
    let enter = |who: usize, red: u8| -> App {
        let ((worker, events), lens, stage) = start_app(who, red);
        assert!(worker.sign_in(sign_in(who)));
        App { worker, events, lens, stage, pictures: CallPicturesState::default(), call: None }
    };
    let mut apps = [enter(0, 170), enter(1, 100)];

    // Alice's camera is on before Bob is there: he sees it at once when he comes, and she sees herself.
    assert!(apps[0].worker.send(Command::CallStart { room: room.clone(), video: false }));
    until("Alice in a call", &mut apps, |[alice, _]| alice.call.is_some());
    let call = apps[0].call.unwrap();
    assert!(apps[0].worker.send(Command::CallCamera { on: true }));
    until("Alice sees herself", &mut apps, |[alice, _]| alice.pictures.camera_on && alice.red(None).is_some_and(|red| is(red, &alice.lens)));
    assert!(apps[1].worker.send(Command::CallJoin { room: room.clone(), call }));
    until("Bob sees Alice", &mut apps, |[alice, bob]| bob.sees(ALICE, &alice.lens));
    assert!(apps[0].sees_nothing() && apps[1].lens.open.load(Ordering::SeqCst) == 0, "Bob's camera is on though he did not turn it on");
    assert!(apps[1].worker.send(Command::CallCamera { on: true }));
    let both = |[alice, bob]: &[App; 2]| bob.sees(ALICE, &alice.lens) && alice.sees(BOB, &bob.lens);
    until("both see each other", &mut apps, both);

    // Off, it is gone for both, and closed.
    assert!(apps[0].worker.send(Command::CallCamera { on: false }));
    until("Alice's camera is off", &mut apps, |[alice, bob]| {
        bob.sees_nothing() && alice.red(None).is_none() && !alice.pictures.camera_on && alice.lens.open.load(Ordering::SeqCst) == 0
    });
    assert!(apps[0].sees(BOB, &apps[1].lens));

    // There is none; then one is plugged in. It is unplugged and comes back.
    apps[0].lens.missing.store(true, Ordering::SeqCst);
    assert!(apps[0].worker.send(Command::CallCamera { on: true }));
    until("no camera", &mut apps, |[alice, _]| alice.pictures.camera_on && alice.pictures.camera == Some(DeviceTrouble::Missing));
    apps[0].lens.missing.store(false, Ordering::SeqCst);
    until("a camera", &mut apps, |apps| both(apps) && apps[0].pictures.camera.is_none());
    apps[0].lens.missing.store(true, Ordering::SeqCst);
    apps[0].lens.unplugged.store(true, Ordering::SeqCst);
    until("unplugged", &mut apps, |[alice, bob]| alice.pictures.camera.is_some() && alice.red(None).is_none() && bob.sees_nothing());
    apps[0].lens.missing.store(false, Ordering::SeqCst);
    until("plugged in again", &mut apps, both);

    // Cleo comes later, with the command line: it tells her who shows a camera, and turns hers on and off.
    let (cleo, lens, _stage) = start_app(2, 140);
    let (typed, lines) = mpsc::channel();
    let (said, says) = mpsc::channel::<String>();
    let (credentials, at) = (sign_in(2), room.clone());
    let command = thread::spawn(move || crewcraft::call_command::run(&cleo, credentials, &at, &lines, &mut |line| drop(said.send(line.to_owned()))));
    let hears = |wanted: &[String]| {
        let end = Instant::now() + Duration::from_secs(40);
        let mut all = Vec::new();
        while !wanted.iter().all(|want| all.iter().any(|line: &String| line.contains(want))) {
            assert!(Instant::now() < end, "never said {wanted:?}: {all:?}");
            all.extend(says.recv_timeout(Duration::from_millis(100)));
        }
    };
    // Both: "who" below tells what she has heard until then, and the two can come in any order.
    hears(&[format!("{ALICE} turned the camera on."), format!("{BOB} turned the camera on.")]);
    typed.send("camera on".to_owned()).unwrap();
    hears(&["Your camera is on.".to_owned()]);
    until("everybody sees Cleo", &mut apps, |apps| both(apps) && apps.iter().all(|app| app.sees(CLEO, &lens)));
    typed.send("who".to_owned()).unwrap();
    hears(&[format!("{ALICE} (camera on)")]);
    typed.send("camera off".to_owned()).unwrap();
    hears(&["Your camera is off.".to_owned()]);
    until("nobody sees Cleo", &mut apps, |apps| both(apps) && apps.iter().all(|app| app.pictures.shown.len() == 1));
    typed.send("leave".to_owned()).unwrap();
    command.join().unwrap().unwrap();

    // The media server goes away and comes back; nobody does anything.
    drop(media);
    until("nothing to see", &mut apps, |apps| apps.iter().all(App::sees_nothing));
    let (_media, ..) = Media::start(&media_home, media_address, control);
    until("they see each other again", &mut apps, both);

    // Out of the call the camera closes and there is nothing left to see; back in it, the camera is off.
    assert!(apps[1].worker.send(Command::CallLeave { room: room.clone(), call }));
    until("Bob is out", &mut apps, |[alice, bob]| {
        bob.call.is_none() && bob.lens.open.load(Ordering::SeqCst) == 0 && bob.stage.pictures().is_empty() && alice.sees_nothing()
    });
    assert!(apps[1].worker.send(Command::CallJoin { room: room.clone(), call }));
    until("Bob is back", &mut apps, |[alice, bob]| bob.sees(ALICE, &alice.lens));
    assert!(!apps[1].pictures.camera_on && apps[1].lens.open.load(Ordering::SeqCst) == 0);
    drop(apps);
    running.stop();
}
