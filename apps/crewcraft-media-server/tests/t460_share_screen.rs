//! T460: sharing a screen in a call. Whole connection workers on the chat server and the media server: a screen on which
//! nothing changes stays to be seen, also for somebody who comes later; whole pages of small writing arrive; it goes beside the camera; the second of two waits
//! for the first; the window that is shared is closed; the system's dialog, answered, cancelled and left open; the screen
//! closes when the call is over; and all of it from the command line.
//! Real parts: both servers with their link, enrollment, UDP on loopback, the encryption, the codec. Synthetic: the
//! people, the screens and cameras, the clock of the sign-in codes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::call_pictures::{CallCamera, CallScreen, SCREEN_SIZE};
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
use crewcraft_ui_model::{
    CallPicture, CallPicturesState, CallStage, Command, DeviceChoice, DeviceTrouble, ScreenChoice, ScreenSource, ScreensOffered, SoundDevices,
};
use crewcraft_video::{Encoder, Frame};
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "share screen test".into() },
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

/// What a person has on the desk: a screen and a window, each of one colour on which nothing ever changes, a camera, and the
/// system's dialog. There is no sound here.
#[derive(Default)]
struct Things {
    /// How red the screen is; the window is redder by [`WINDOW`].
    red: u8,
    /// The window is closed.
    closed: AtomicBool,
    /// The page of small writing on the screen, in place of its colour.
    page: AtomicUsize,
    open: AtomicUsize,
    dialog: Mutex<Dialog>,
}

const WINDOW: u8 = 40;
const CAMERA: u8 = 240;

#[derive(Default, Clone, Copy, PartialEq)]
enum Dialog {
    /// The system has none: it lists what there is.
    #[default]
    None,
    Open,
    Cancelled,
    Chosen,
}

fn colour(red: u8) -> Option<Frame> {
    let mut i420 = vec![110; 320 * 240];
    i420.resize(320 * 240 * 5 / 4, 128);
    i420.resize(320 * 240 * 3 / 2, red);
    Frame::new(320, 240, i420)
}

/// A full screen of something like small writing, with a square that says which page it is.
fn paper(page: usize) -> Option<Frame> {
    let (width, height) = (1_920, 1_080);
    let mut i420 = vec![235; width * height];
    let mut random = 0x1405_7b7e_f767_814f_u64 ^ page as u64;
    for (y, x) in (0..height / 3).flat_map(|y| (0..width / 3).map(move |x| (y, x))) {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        if y % 6 < 4 && y % 18 < 12 && x % 4 < 3 && random % 5 < 2 {
            for (down, right) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                i420[(y * 3 + down) * width + x * 3 + right] = 30;
            }
        }
    }
    (0..64).for_each(|y| i420[y * width..][..64].fill(square(page)));
    i420.resize(width * height * 3 / 2, 128);
    Frame::new(width as u32, height as u32, i420)
}

fn square(page: usize) -> u8 {
    40 + page as u8 * 50
}

struct OpenScreen {
    things: Arc<Things>,
    window: bool,
    page: usize,
    frame: Option<Frame>,
}

struct Desk(Arc<Things>);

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
        Ok(Box::new(Lens(Instant::now())))
    }

    fn screens(&self, _: bool) -> Result<ScreensOffered, DeviceTrouble> {
        if *self.0.dialog.lock().unwrap() != Dialog::None {
            return Ok(ScreensOffered::SystemPicks);
        }
        let source = |id: &str, name: &str, window| ScreenSource { id: id.into(), name: name.into(), window };
        Ok(ScreensOffered::Listed(vec![source("s", "Left screen", false), source("w", "Plans", true)]))
    }

    fn screen(&self, choice: &ScreenChoice, given_up: &dyn Fn() -> bool) -> Result<Option<Box<dyn CallScreen>>, DeviceTrouble> {
        let window = match choice {
            ScreenChoice::Listed(id) => id == "w",
            ScreenChoice::SystemPicks => loop {
                self.0.open.store(1, Ordering::SeqCst);
                let answer = *self.0.dialog.lock().unwrap();
                if given_up() || answer == Dialog::Cancelled {
                    self.0.open.store(0, Ordering::SeqCst);
                    return Ok(None);
                }
                if answer == Dialog::Chosen {
                    self.0.open.store(0, Ordering::SeqCst);
                    break false;
                }
                thread::sleep(Duration::from_millis(10));
            },
        };
        self.0.open.fetch_add(1, Ordering::SeqCst);
        let frame = colour(self.0.red + if window { WINDOW } else { 0 });
        Ok(Some(Box::new(OpenScreen { things: self.0.clone(), window, page: 0, frame })))
    }
}

impl Drop for OpenScreen {
    fn drop(&mut self) {
        self.things.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl CallScreen for OpenScreen {
    /// Once: nothing changes after that, but for the page.
    fn frame(&mut self) -> Option<Frame> {
        let page = self.things.page.load(Ordering::SeqCst);
        if std::mem::replace(&mut self.page, page) != page {
            return paper(page);
        }
        self.frame.take()
    }

    fn ended(&self) -> Option<Option<DeviceTrouble>> {
        (self.window && self.things.closed.load(Ordering::SeqCst)).then_some(Some(DeviceTrouble::Missing))
    }
}

struct Lens(Instant);

impl CallCamera for Lens {
    fn frame(&mut self) -> Option<Frame> {
        if Instant::now() < self.0 {
            return None;
        }
        self.0 += Duration::from_millis(66);
        colour(CAMERA)
    }

    fn lost(&self) -> bool {
        false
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
    things: Arc<Things>,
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

    /// Whether that person's picture is there in that colour, and the app says so.
    fn sees(&self, person: &str, picture: CallPicture, red: u8) -> bool {
        let of = (person.to_owned(), picture);
        let shown = 1.164 * (110.0 - 16.0) + 1.596 * (f32::from(red) - 128.0);
        let pictures = self.stage.pictures();
        self.pictures.shown.contains(&of)
            && pictures.get(&(Some(of.0), picture)).is_some_and(|picture| {
                let image = &picture.image;
                let is = image.rgba[(image.width * (image.height + 1) / 2 * 4) as usize];
                (f32::from(is) - shown.min(255.0)).abs() < 12.0
            })
    }

    fn sees_page(&self, person: &str, page: usize) -> bool {
        let pictures = self.stage.pictures();
        pictures.get(&(Some(person.to_owned()), CallPicture::Screen)).is_some_and(|picture| {
            let image = &picture.image;
            let shown = 1.164 * (f32::from(square(page)) - 16.0);
            image.width == 1_920 && (f32::from(image.rgba[(image.width * 32 + 32) as usize * 4]) - shown).abs() < 12.0
        })
    }

    fn sees_screen(&self, person: &str, red: u8) -> bool {
        self.sees(person, CallPicture::Screen, red)
    }

    fn share(&self, share: Option<ScreenChoice>) {
        assert!(self.worker.send(Command::CallScreen { share }));
    }

    fn open(&self) -> usize {
        self.things.open.load(Ordering::SeqCst)
    }
}

fn listed(id: &str) -> Option<ScreenChoice> {
    Some(ScreenChoice::Listed(id.to_owned()))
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
fn a_screen_is_shared_with_a_call() {
    let directory = Scratch(std::env::temp_dir().join(format!("crewcraft-t460-{}-{}", std::process::id(), wall_ms())));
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
        let things = Arc::new(Things { red, ..Things::default() });
        let desk = Arc::new(CallDesk::new(Arc::new(Desk(things.clone())), DeviceChoice::default()));
        let stage = desk.stage();
        let installed = Installed { sound: Some(desk), ..Installed::kept_nowhere() };
        let started = Worker::start_installed(endpoint(&running, &root_der), devices[who].clone(), config, installed, || {}).unwrap();
        (started, things, stage)
    };
    let enter = |who: usize, red: u8| -> App {
        let ((worker, events), things, stage) = start_app(who, red);
        assert!(worker.sign_in(sign_in(who)));
        App { worker, events, things, stage, pictures: CallPicturesState::default(), call: None }
    };
    let (left, right) = (120, 160);
    let mut apps = [enter(0, left), enter(1, right)];

    // Alice shares before Bob is there. Nothing changes on her screen, and he sees it when he comes, and goes on seeing it.
    assert!(apps[0].worker.send(Command::CallStart { room: room.clone(), video: false }));
    until("Alice in a call", &mut apps, |[alice, _]| alice.call.is_some());
    let call = apps[0].call.unwrap();
    apps[0].share(listed("s"));
    until("Alice shares", &mut apps, |[alice, _]| alice.pictures.screen_on);
    assert!(apps[0].stage.pictures().is_empty(), "one's own screen is not shown");
    assert!(apps[1].worker.send(Command::CallJoin { room: room.clone(), call }));
    until("Bob sees it", &mut apps, |[_, bob]| bob.sees_screen(ALICE, left));
    let until_then = Instant::now() + Duration::from_secs(7);
    until("it stays", &mut apps, |[_, bob]| {
        assert!(bob.sees_screen(ALICE, left), "a screen on which nothing changes is gone: {:?}", bob.pictures);
        Instant::now() > until_then
    });

    // Whole pages of small writing, each far more than fits in one datagram or in thirty.
    let mut encoder = Encoder::new(SCREEN_SIZE.fps, 2_500_000);
    assert!(encoder.encode(&paper(1).unwrap(), true).unwrap().data.len() > 200_000);
    for page in 1..=3 {
        apps[0].things.page.store(page, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(15);
        until("the next page", &mut apps, |[_, bob]| {
            assert!(Instant::now() < end, "page {page} does not arrive");
            bob.sees_page(ALICE, page)
        });
    }
    apps[0].things.page.store(0, Ordering::SeqCst);
    apps[0].share(listed("s"));

    // Her camera goes beside it.
    assert!(apps[0].worker.send(Command::CallCamera { on: true }));
    until("camera and screen", &mut apps, |[_, bob]| bob.sees(ALICE, CallPicture::Camera, CAMERA) && bob.sees_screen(ALICE, left));
    assert!(apps[0].worker.send(Command::CallCamera { on: false }));
    until("only the screen", &mut apps, |[_, bob]| bob.pictures.shown == [(ALICE.to_owned(), CallPicture::Screen)] && bob.sees_screen(ALICE, left));

    // Cleo is there with the command line. Bob shares too: she sees his only when Alice stops, and he is told so.
    let (cleo, things, _stage) = start_app(2, 60);
    let (typed, lines) = mpsc::channel();
    let (said, says) = mpsc::channel::<String>();
    let (credentials, at) = (sign_in(2), room.clone());
    let command = thread::spawn(move || crewcraft::call_command::run(&cleo, credentials, &at, &lines, &mut |line| drop(said.send(line.to_owned()))));
    let hears = |want: &str| {
        let end = Instant::now() + Duration::from_secs(40);
        let mut all = Vec::new();
        while !all.iter().any(|line: &String| line.contains(want)) {
            assert!(Instant::now() < end, "never said {want}: {all:?}");
            all.extend(says.recv_timeout(Duration::from_millis(100)));
        }
        all
    };
    hears(&format!("{ALICE} shares a screen."));
    apps[1].share(listed("w"));
    until("Bob waits", &mut apps, |[_, bob]| bob.pictures.screen_on && bob.pictures.screen_waits.as_deref() == Some(ALICE));
    apps[0].share(None);
    let heard = hears(&format!("{ALICE} no longer shares a screen."));
    assert!(!heard.iter().any(|line| line.contains(BOB)), "two at once: {heard:?}");
    hears(&format!("{BOB} shares a screen."));
    until("Bob's turn", &mut apps, |[alice, bob]| {
        let over = !alice.pictures.screen_on && alice.open() == 0 && bob.pictures.shown.is_empty();
        over && alice.sees_screen(BOB, right + WINDOW) && bob.pictures.screen_waits.is_none()
    });

    // The window he shares is closed.
    apps[1].things.closed.store(true, Ordering::SeqCst);
    until("the window is gone", &mut apps, |[alice, bob]| {
        let told = !bob.pictures.screen_on && bob.pictures.screen == Some(DeviceTrouble::Missing);
        told && bob.open() == 0 && alice.pictures.shown.is_empty()
    });

    // The command line lists what there is and shares one of them.
    typed.send("screen on 1".to_owned()).unwrap();
    hears("There is no such number.");
    typed.send("screen on".to_owned()).unwrap();
    let heard = hears("Type screen on and the number");
    assert!(heard.ends_with(&["1: Left screen".to_owned(), "2: window Plans".to_owned(), heard.last().unwrap().clone()]), "{heard:?}");
    typed.send("screen on 2".to_owned()).unwrap();
    hears("You are sharing your screen.");
    until("all see Cleo's window", &mut apps, |apps| apps.iter().all(|app| app.sees_screen(CLEO, 60 + WINDOW)));
    typed.send("screen on 1".to_owned()).unwrap();
    until("all see Cleo's screen instead", &mut apps, |apps| apps.iter().all(|app| app.sees_screen(CLEO, 60)));
    typed.send("screen off".to_owned()).unwrap();
    hears("Your screen is not shared any more.");
    until("nobody sees Cleo's", &mut apps, |apps| apps.iter().all(|app| app.pictures.shown.is_empty()));
    typed.send("leave".to_owned()).unwrap();
    command.join().unwrap().unwrap();
    assert_eq!(things.open.load(Ordering::SeqCst), 0);

    // The system's own dialog: nothing is shared while it is open, and nothing when it is cancelled.
    let answer = |things: &Things, answer| *things.dialog.lock().unwrap() = answer;
    answer(&apps[1].things, Dialog::Open);
    apps[1].share(Some(ScreenChoice::SystemPicks));
    until("the dialog", &mut apps, |[_, bob]| bob.open() == 1 && bob.pictures.screen.is_none());
    assert!(!apps[1].pictures.screen_on, "nothing is chosen yet");
    answer(&apps[1].things, Dialog::Cancelled);
    until("cancelled", &mut apps, |[_, bob]| bob.open() == 0);
    answer(&apps[1].things, Dialog::Chosen);
    apps[1].share(Some(ScreenChoice::SystemPicks));
    until("chosen in the dialog", &mut apps, |[alice, bob]| alice.sees_screen(BOB, right) && bob.pictures.screen.is_none());

    // The media server goes away and comes back; nobody does anything.
    drop(media);
    until("nothing to see", &mut apps, |apps| apps.iter().all(|app| app.pictures.shown.is_empty()));
    let (_media, ..) = Media::start(&media_home, media_address, control);
    until("it is seen again", &mut apps, |[alice, _]| alice.sees_screen(BOB, right));

    // Out of the call the screen closes, and so does a dialog that is still open.
    assert!(apps[1].worker.send(Command::CallLeave { room: room.clone(), call }));
    until("Bob is out", &mut apps, |[alice, bob]| bob.call.is_none() && bob.open() == 0 && alice.pictures.shown.is_empty());
    answer(&apps[0].things, Dialog::Open);
    apps[0].share(Some(ScreenChoice::SystemPicks));
    until("Alice's dialog", &mut apps, |[alice, _]| alice.open() == 1);
    assert!(apps[0].worker.send(Command::CallLeave { room: room.clone(), call }));
    until("Alice is out", &mut apps, |[alice, _]| alice.call.is_none() && alice.open() == 0);
    drop(apps);
    running.stop();
}
