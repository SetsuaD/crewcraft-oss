//! T567 end to end: a voice message the app recorded reaches the room as a file, and another person hears what was said, from
//! the app and from the command line. Real parts: the network server, the app's worker and the signed-in session.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::call_sound::{CallDevices, CallMicrophone, CallSpeaker};
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::voice_clip;
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_audio::{ClipWriter, FRAME_SAMPLES, SAMPLE_RATE};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_READ_STATE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::{Command, DeviceTrouble, SoundDevices};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t567-{}-{nonce}", std::process::id()));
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

fn start(state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>) -> Running {
    start_at("127.0.0.1:0", state, now_ms, features, secrets)
}

/// As `start`, listening where a server that stopped was listening.
fn start_at(address: &str, state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>) -> Running {
    let options = LabOptions {
        address: address.parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "meetings test".into() },
    };
    let clock = Arc::new(AtomicU64::new(wall_ms()));
    let server_clock = clock.clone();
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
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

/// Three enrolled people (Alice, Bob, Cy), none of them in a room.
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
        let first = start(state, setup_time, features, people.iter().map(|person| person.secret).collect());
        let mut fixture = Self { directory, fingerprint, root_der, people, devices: Vec::new() };
        let endpoint = fixture.endpoint(&first);
        for index in 0..3 {
            let device = fixture.people[index].enroll(&endpoint, &first.clock);
            fixture.devices.push(device);
        }
        first.stop();
        let running = start(fixture.reopen(), wall_ms().saturating_add(STEP_MS), features, Vec::new());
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

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MORE | FEATURE_READ_STATE;

/// A microphone that hears `level`, and a speaker that keeps what it plays.
#[derive(Clone, Default)]
struct Desk {
    heard: Arc<Mutex<Vec<f32>>>,
    recording: Arc<Mutex<Vec<bool>>>,
}

impl CallMicrophone for Desk {
    fn frame(&mut self) -> Option<Vec<f32>> {
        Some((0..FRAME_SAMPLES).map(|i| if i / 60 % 2 == 0 { 0.25 } else { -0.25 }).collect())
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallSpeaker for Desk {
    fn wants(&self) -> bool {
        true
    }

    fn play(&mut self, frame: &[f32]) {
        self.heard.lock().unwrap().extend(frame);
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Err(DeviceTrouble::NoSoundSystem)
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Ok(Box::new(self.clone()))
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Ok(Box::new(self.clone()))
    }

    fn recording(&self, on: bool) {
        self.recording.lock().unwrap().push(on);
    }
}

fn loudness(sound: &[f32]) -> f32 {
    (sound.iter().map(|sample| sample * sample).sum::<f32>() / sound.len() as f32).sqrt()
}

#[test]
fn one_person_speaks_and_another_hears_it() {
    let (fixture, running) = Fixture::new(OFFERED | FEATURE_FILES);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);

    // From the command line, to the command line.
    let desk = Desk::default();
    let said = |session: &mut SignedInSession, rest: &str| voice_clip::command(session, &desk, &room, rest);
    assert_eq!(said(&mut alice, "2").unwrap(), "Sent a voice message of 0:02 as 2.");
    assert_eq!(*desk.recording.lock().unwrap(), [true, false]);
    let played = said(&mut bob, "play 2").unwrap();
    assert!(played.starts_with("Played voice-message"), "{played}");
    let heard = desk.heard.lock().unwrap().clone();
    let seconds = heard.len() as f32 / SAMPLE_RATE as f32;
    assert!((2.0..3.0).contains(&seconds), "{seconds} s");
    let middle = &heard[SAMPLE_RATE as usize / 2..SAMPLE_RATE as usize];
    assert!((loudness(middle) / 0.25 - 1.0).abs() < 0.3, "{}", loudness(middle));
    alice.post(&room, "no sound in this one").unwrap();
    for (rest, why) in [
        ("play 3", "No voice message at 3."),
        ("play 9", "No voice message at 9."),
        ("play it", "Use voice <seconds>"),
        ("0", "Use voice <seconds>"),
        ("301", "Use voice <seconds>"),
        ("", "Use voice <seconds>"),
    ] {
        let refused = said(&mut bob, rest).unwrap_err();
        assert!(refused.starts_with(why), "{rest}: {refused}");
    }

    // The app's way: what it recorded is uploaded, and goes with the next message.
    let (worker, events) =
        Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), Installed::kept_nowhere(), || {})
            .unwrap();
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
    next(&|event| matches!(event, Event::SignedIn { .. }));
    let mut clip = ClipWriter::new().unwrap();
    (0..50).for_each(|_| clip.push(&[0.1; FRAME_SAMPLES]).unwrap());
    let sent = clip.finish().unwrap();
    assert!(worker.attach_bytes(room.clone(), "voice-message.ogg".into(), sent.clone()));
    let Event::Uploaded { room: to, file, name, size } = next(&|event| matches!(event, Event::Uploaded { .. })) else { panic!() };
    assert_eq!((to, name.as_str(), size), (room.clone(), "voice-message.ogg", sent.len() as u64));
    assert!(worker.send(Command::PostFiles { room: room.clone(), text: String::new(), files: vec![file] }));
    let end = Instant::now() + WAIT;
    let files = loop {
        bob.sync(&room).unwrap();
        if let Some(files) = bob.attachments(&room).remove(&4) {
            break files;
        }
        assert!(Instant::now() < end, "it never came");
    };
    assert_eq!(bob.download_bytes(files[0].file, files[0].size, 1 << 20).unwrap(), sent);
    // Another file is not a voice message.
    let notes = alice.upload_bytes(&room, "notes.txt", b"no sound").unwrap();
    let at = alice.post_files(&room, "", vec![notes.file]).unwrap();
    assert_eq!(said(&mut bob, &format!("play {at}")).unwrap_err(), format!("No voice message at {at}."));
    drop((worker, alice, bob));
    running.stop();
}
