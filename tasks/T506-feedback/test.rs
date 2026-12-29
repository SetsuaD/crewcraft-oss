//! T506: what a signed-in person says about the app goes through the server to the service its operator names in
//! `feedback.toml`: as a form with the person's address, the server's token and, if they want, a picture of the window.
//! The person is told what became of it. Nobody is offered it without the file, and the health check says when the
//! service cannot be reached or does not let the server in.
//! Real parts: the settings file, the network server with its data directory, sign-in, the client session and the app's
//! worker, and TLS to a service in this test with a CA of its own. Keys and certificates are made at run time; the token
//! is plainly fake.
//! Synthetic fixture provenance: CrewCraft's own T413a and T612 fixtures. This includes real Argon2, certificate issuance
//! and network setup, so the case may exceed one second (testing standard F5).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crewcraft::room_commands;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::pasted::ColorImage;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::feedback::{Answer, Feedback, Kind, MAX_PICTURE, Severity};
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_MORE};
use crewcraft_server::feedback::{FEEDBACK_FILE, FeedbackDesk, MAX_AN_HOUR, load};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::client::ResolvesClientCert;
use rustls::crypto::ring;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic room settings password";
const ALICE: &str = "alice@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// The server's time: what the test set it to.
fn clock_now(clock: &AtomicU64) -> u64 {
    clock.load(Ordering::SeqCst)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("crewcraft-t506-{}-{nonce}", std::process::id()));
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
        self.clock.fetch_add(milliseconds, Ordering::SeqCst);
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

fn start(state: LabInstallation, feedback: Option<FeedbackDesk>, clock: &Arc<AtomicU64>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features: FEATURE_LIST_ROOMS | FEATURE_MORE, name: "feedback test".into() },
    };
    let clock = clock.clone();
    let server_clock = clock.clone();
    // The server's own certificate starts when it is bound, and clients check it by the real clock.
    let set = clock.swap(wall_ms(), Ordering::SeqCst);
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let server = match feedback {
        Some(feedback) => server.with_feedback(feedback),
        None => server,
    };
    let address = server.local_addr().unwrap();
    clock.store(set, Ordering::SeqCst);
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::new() };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
    Running { address, clock, stop, thread: Some(thread) }
}

struct Person {
    email: &'static str,
    secret: [u8; 20],
}

impl Person {
    fn totp(&self) -> Totp {
        Totp::with_defaults(self.secret.to_vec()).unwrap()
    }

    fn code_at(&self, now_ms: u64) -> String {
        self.totp().generate(now_ms / 1000)
    }
}

/// An enrolled device: its key, and the certificate it holds with its issuer's.
struct Device {
    key: KeyPair,
    leaf: Vec<u8>,
    issuer: Vec<u8>,
}

impl Device {
    /// This device's TLS identity.
    fn identity(&self, root_der: &[u8]) -> Arc<dyn ResolvesClientCert> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(root_der.to_vec())).unwrap();
        let chain = vec![CertificateDer::from(self.leaf.clone()), CertificateDer::from(self.issuer.clone())];
        let identity = (chain, PrivatePkcs8KeyDer::from(self.key.serialize_der()).into());
        client_config(roots, Some(identity)).unwrap().client_auth_cert_resolver.clone()
    }
}

struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    room: String,
    clock: Arc<AtomicU64>,
    person: Person,
    device: Device,
}

impl Fixture {
    /// A server where Alice's device is registered, not running yet.
    fn new() -> Self {
        let directory = Scratch::new();
        let now = wall_ms();
        let state = LabInstallation::initialize(&directory.0.join("server"), now).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let LabInstallation { ownership, issuer, mut accounts, mut rooms } = state;
        let (root_der, mut authority) = issuer.into_parts();
        let person = Person { email: ALICE, secret: [17; 20] };
        let phc = crewcraft_accounts::password::hash(PASSWORD).unwrap();
        let invitation = [1; 32];
        accounts.issue_invite(Invite { email: ALICE.into(), bootstrap_pub: invitation, expires_ms: now + 600_000 }, now).unwrap();
        let (email, device_id) = accounts.preview_activation(&invitation, now).unwrap();
        let key = KeyPair::generate().unwrap();
        let request = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
        let mut issued = authority.issue_device(request.der(), &Claims { person: &email, device_id }, now).unwrap();
        let counter = person.totp().verify(&person.code_at(now), now / 1000, 0, None).unwrap();
        let activation = Activation {
            bootstrap_pub: invitation,
            device_name: "Laptop",
            certificate: &issued.certificate,
            spki_sha256: issued.key_id,
            counter,
            first_device: Some(FirstDevice { password_phc: Some(&phc), totp_secret: &person.secret }),
            expected_device_id: Some(device_id),
        };
        accounts.activate(activation, now).unwrap();
        let device = Device { key, leaf: issued.certificate, issuer: issued.chain.swap_remove(1) };
        let room = rooms.create_room(ALICE, "Project").unwrap();
        drop((authority, accounts, rooms, ownership));
        Self { directory, fingerprint, root_der, room, clock: Arc::new(AtomicU64::new(wall_ms())), person, device }
    }

    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    /// Run the server, which passes feedback on to `service`, if there is one.
    fn run(&self, service: Option<&Service>) -> Running {
        if let Some(service) = service {
            service.settings(&self.data(), "");
        }
        let state = LabInstallation::open(&self.data(), self.fingerprint, wall_ms()).unwrap();
        start(state, load(&self.data()).unwrap(), &self.clock)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        let fingerprint = RootFingerprint::from_der(&self.root_der);
        ServerEndpoint::new(&running.address.to_string(), "localhost", fingerprint, &self.root_der).unwrap()
    }

    fn credentials(&self, running: &Running) -> Credentials {
        running.advance(STEP_MS);
        Credentials::new(self.person.email, PASSWORD, &self.person.code_at(clock_now(&running.clock))).unwrap()
    }

    fn sign_in(&self, running: &Running) -> SignedInSession {
        let credentials = self.credentials(running);
        self.endpoint(running).sign_in(self.device.identity(&self.root_der), &credentials).unwrap()
    }
}

const TOKEN_FILE: &str = "feedback.token";
const SENT: &str = "fixture-0123456789";

/// The service that takes feedback, until it is dropped: a TLS server that hands over every form it gets.
struct Service {
    port: u16,
    ca: Vec<u8>,
    /// What it answers a form with, and with which status it answers any other question.
    answers: Arc<Mutex<(u16, String, u16)>>,
    /// How long it takes to answer a form.
    pause: Arc<Mutex<Duration>>,
    forms: mpsc::Receiver<Vec<u8>>,
}

impl Service {
    fn new() -> Self {
        let ca_key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, "test ca");
        let ca = params.self_signed(&ca_key).unwrap().der().to_vec();
        let issuer = Issuer::new(params, ca_key);
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().signed_by(&key, &issuer).unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())))
            .unwrap();
        let config = Arc::new(config);
        let answers = Arc::new(Mutex::new((201, r#"{"report_id":"R-17"}"#.to_owned(), 405)));
        let listener = TcpListener::bind(("localhost", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (send, forms) = mpsc::channel();
        let pause = Arc::new(Mutex::new(Duration::ZERO));
        let (given, wait) = (answers.clone(), pause.clone());
        thread::spawn(move || {
            for tcp in listener.incoming() {
                let tcp = tcp.unwrap();
                tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut tls = StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), tcp);
                let Some(request) = whole(&mut tls) else { continue };
                let (status, body, other) = given.lock().unwrap().clone();
                let is_form = request.starts_with(b"POST ");
                let (status, body) = if is_form { (status, body) } else { (other, String::new()) };
                if is_form && send.send(request).is_err() {
                    return;
                }
                let slow = *wait.lock().unwrap();
                if is_form {
                    thread::sleep(slow);
                }
                let answer = format!("HTTP/1.1 {status} Answer\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                let _ = tls.write_all(answer.as_bytes());
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });
        Self { port, ca, answers, pause, forms }
    }

    fn answers(&self, status: u16, body: &str, other: u16) {
        *self.answers.lock().unwrap() = (status, body.into(), other);
    }

    /// Name this service in the settings in `data`, with `more` settings.
    fn settings(&self, data: &std::path::Path, more: &str) {
        let ca = format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", STANDARD.encode(&self.ca));
        fs::write(data.join("ca.pem"), ca).unwrap();
        owner_only(&data.join(TOKEN_FILE), SENT);
        let text = format!(
            "[feedback]\nurl = \"https://localhost:{}/submit\"\nca-bundle = \"ca.pem\"\nbearer-token-file = \"{TOKEN_FILE}\"\n{more}",
            self.port
        );
        fs::write(data.join(FEEDBACK_FILE), text).unwrap();
    }

    fn form(&self) -> Vec<u8> {
        self.forms.recv_timeout(WAIT).unwrap()
    }
}

fn owner_only(path: &std::path::Path, content: &str) {
    fs::write(path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

/// One request with its whole body, or `None` when the other side gave up.
fn whole(tls: &mut impl Read) -> Option<Vec<u8>> {
    let mut request = Vec::new();
    loop {
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
            let length = head.lines().find_map(|line| line.strip_prefix("content-length:")).map_or(0, |n| n.trim().parse().unwrap());
            if request.len() >= end + 4 + length {
                return Some(request);
            }
        }
        let mut chunk = [0u8; 16 * 1024];
        let n = tls.read(&mut chunk).ok().filter(|n| *n > 0)?;
        request.extend_from_slice(&chunk[..n]);
    }
}

/// The value of the field `name` in the form.
fn field(form: &[u8], name: &str) -> Option<String> {
    let form = String::from_utf8_lossy(form).into_owned();
    let after = form.split_once(&format!("name=\"{name}\"\r\n\r\n"))?.1;
    Some(after.split_once("\r\n--")?.0.to_owned())
}

/// The picture in the form.
fn picture(form: &[u8]) -> Option<Vec<u8>> {
    let head = b"Content-Type: image/png\r\n\r\n";
    let start = form.windows(head.len()).position(|w| w == head)? + head.len();
    let end = form.windows(4).rposition(|w| w == b"\r\n--")?;
    Some(form[start..end].to_vec())
}

fn said(kind: Kind) -> Feedback {
    Feedback {
        kind,
        title: "Søk finds nothing".into(),
        details: "I looked for a word.\nIt was there.".into(),
        place: "Chat".into(),
        version: "2026.12.27".into(),
        platform: "linux x86_64".into(),
        picture: Vec::new(),
    }
}

fn taken(number: &str) -> Answer {
    Answer::Taken { number: number.into() }
}

#[test]
fn what_a_person_says_arrives_with_who_said_it_and_they_get_its_number() {
    let (fixture, service) = (Fixture::new(), Service::new());
    let running = fixture.run(Some(&service));
    let mut alice = fixture.sign_in(&running);
    assert!(alice.feedback_offered());
    assert_eq!(alice.send_feedback(&said(Kind::Problem(Severity::StopsMe))).unwrap(), taken("R-17"));

    let form = service.form();
    let head = String::from_utf8_lossy(&form).split_once("\r\n\r\n").unwrap().0.to_owned();
    assert!(head.starts_with("POST /submit HTTP/1.1\r\n"), "{head}");
    assert!(head.contains(&format!("Authorization: Bearer {SENT}")) && head.contains(&format!("X-Feedback-User: {ALICE}")), "{head}");
    let wanted = [
        ("project", "crewcraft"),
        ("kind", "bug"),
        ("severity", "high"),
        ("title", "Søk finds nothing"),
        ("description", "I looked for a word.\nIt was there."),
        ("app_route", "Chat"),
        ("agent_version", "2026.12.27"),
        ("os", "linux x86_64"),
    ];
    for (name, value) in wanted {
        assert_eq!(field(&form, name).as_deref(), Some(value), "{name}");
    }
    assert_eq!(picture(&form), None);

    // The session goes on, and the command line sends too.
    alice.post(&fixture.room, "still here").unwrap();
    let mut run = |line: &str| room_commands::run(&mut alice, &fixture.room, line).unwrap();
    assert!(run("feedback idea Darker nights | The dark theme could be darker.").unwrap().contains("R-17"));
    let form = service.form();
    assert_eq!((field(&form, "kind").as_deref(), field(&form, "title").as_deref()), (Some("feature"), Some("Darker nights")));
    assert!(run("feedback problem --stops-all No calls | Nobody hears anything.").is_ok());
    assert_eq!(field(&service.form(), "severity").as_deref(), Some("critical"));
    for wrong in ["feedback", "feedback idea only a title", "feedback idea --little a | b", "feedback problem --much a | b", "feedback praise a | b"]
    {
        assert!(run(wrong).is_err(), "{wrong}");
    }
    drop(alice);
    running.stop();
}

#[test]
fn the_app_sends_a_picture_that_fits_and_says_what_became_of_it() {
    let (fixture, service) = (Fixture::new(), Service::new());
    let running = fixture.run(Some(&service));
    let config =
        WorkerConfig { poll_interval: Duration::from_millis(100), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
    let (worker, events) = Worker::start(fixture.endpoint(&running), fixture.device.identity(&fixture.root_der), config, || {}).unwrap();
    assert!(worker.sign_in(fixture.credentials(&running)));
    let next = |want: &dyn Fn(&Event) -> bool| {
        let end = Instant::now() + WAIT;
        loop {
            let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
            if want(&event) {
                return event;
            }
        }
    };
    next(&|event| matches!(event, Event::FeedbackOffered(true)));
    next(&|event| matches!(event, Event::SignedIn { .. }));

    // A picture no PNG makes small: every pixel is another color.
    let noise = |i: u32| [(i.wrapping_mul(2_654_435_761) >> 24) as u8, (i.wrapping_mul(40_503) >> 8) as u8, (i ^ (i >> 7)) as u8, 255];
    let pixels: Vec<u8> = (0..1200 * 800).flat_map(noise).collect();
    let window = Arc::new(ColorImage::from_rgba_unmultiplied([1200, 800], &pixels));
    assert!(worker.send_feedback(said(Kind::Idea), Some(window)));
    let answered = next(&|event| matches!(event, Event::FeedbackAnswered(_)));
    assert!(matches!(answered, Event::FeedbackAnswered(Ok(number)) if number == "R-17"));
    let sent = picture(&service.form()).unwrap();
    // A PNG file says its width and height in bytes 16 to 23.
    let side = |at: usize| u32::from_be_bytes(sent[at..at + 4].try_into().unwrap());
    let (width, height) = (side(16), side(20));
    assert!(sent.starts_with(b"\x89PNG") && sent.len() <= MAX_PICTURE && width > 200, "{} bytes, {width} wide", sent.len());
    assert!((f64::from(width) / f64::from(height) - 1.5).abs() < 0.02, "the picture keeps its shape: {width} x {height}");

    // A refusal says why, and one from a service that is broken blames nobody.
    for (status, says) in [(400, "Title too short"), (500, "could not pass it on"), (429, "a lot of feedback")] {
        service.answers(status, "Title too short", 405);
        assert!(worker.send_feedback(said(Kind::Idea), None));
        let Event::FeedbackAnswered(Err(why)) = next(&|event| matches!(event, Event::FeedbackAnswered(_))) else { panic!("{status} was taken") };
        assert!(why.contains(says), "{status}: {why}");
    }
    drop(worker);
    running.stop();
}

/// The app waits as long as the server does for a slow service, longer than for any other answer (T525).
#[test]
fn a_slow_service_is_waited_for() {
    let (fixture, service) = (Fixture::new(), Service::new());
    let running = fixture.run(Some(&service));
    let mut alice = fixture.sign_in(&running);
    *service.pause.lock().unwrap() = Duration::from_secs(4);
    assert_eq!(alice.send_feedback(&said(Kind::Idea)).unwrap(), taken("R-17"));
    alice.post(&fixture.room, "still here").unwrap();
    drop(alice);
    running.stop();
}

#[test]
fn a_server_without_the_file_offers_nothing() {
    let fixture = Fixture::new();
    let running = fixture.run(None);
    let mut alice = fixture.sign_in(&running);
    assert!(!alice.feedback_offered());
    assert!(alice.send_feedback(&said(Kind::Idea)).is_err());
    let refused = room_commands::run(&mut alice, &fixture.room, "feedback idea One | Two").unwrap().unwrap_err();
    assert!(refused.contains("does not pass on feedback"), "{refused}");
    alice.post(&fixture.room, "still here").unwrap();
    drop(alice);
    running.stop();
}

#[test]
fn one_person_sends_only_so_much_an_hour_and_only_what_arrived_counts() {
    let (scratch, service) = (Scratch::new(), Service::new());
    service.settings(&scratch.0, "project = \"chat-2\"\n");
    let desk = load(&scratch.0).unwrap().unwrap();
    let idea = said(Kind::Idea);
    service.answers(503, "", 405);
    for _ in 0..MAX_AN_HOUR {
        assert_eq!(desk.pass_on(ALICE, &idea, 5), Answer::Unreachable);
    }
    service.answers(200, "no number", 405);
    for minute in 0..MAX_AN_HOUR as u64 {
        assert_eq!(desk.pass_on(ALICE, &idea, minute * 60_000), taken(""));
    }
    assert_eq!(field(&service.form(), "project").as_deref(), Some("chat-2"));
    assert_eq!(desk.pass_on(ALICE, &idea, 3_599_999), Answer::TooMany);
    assert_eq!(desk.pass_on("bo@example.org", &idea, 3_599_999), taken(""));
    assert_eq!(desk.pass_on(ALICE, &idea, 3_600_000), taken(""), "the first one is an hour ago");
    assert_eq!(desk.pass_on(ALICE, &idea, 3_600_001), Answer::TooMany);
}

#[test]
fn the_health_check_says_when_the_service_is_gone_or_does_not_let_the_server_in() {
    let (scratch, service) = (Scratch::new(), Service::new());
    service.settings(&scratch.0, "");
    let desk = load(&scratch.0).unwrap().unwrap();
    // It is asked without a report, so it may well say that this is no way to ask.
    for fine in [200, 404, 405] {
        service.answers(201, "{}", fine);
        assert_eq!(desk.check(), Ok(()), "{fine}");
    }
    assert!(service.forms.try_recv().is_err(), "a check is no report");
    for bad in [401, 403, 502] {
        service.answers(201, "{}", bad);
        assert!(desk.check().unwrap_err().contains(&bad.to_string()), "{bad}");
    }
    // It lets anybody ask, but takes no report with this token: known since the last report, until one is taken.
    service.answers(401, "", 405);
    assert_eq!(desk.pass_on(ALICE, &said(Kind::Idea), 1), Answer::Unreachable);
    assert!(desk.check().unwrap_err().contains("401"));
    service.answers(201, "{}", 405);
    assert_eq!(desk.pass_on(ALICE, &said(Kind::Idea), 2), taken(""));
    assert_eq!(desk.check(), Ok(()));

    // Nothing listens there.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    fs::write(scratch.0.join(FEEDBACK_FILE), format!("[feedback]\nurl = \"https://127.0.0.1:{port}/submit\"\n")).unwrap();
    assert!(load(&scratch.0).unwrap().unwrap().check().is_err());
}

#[test]
fn a_settings_file_that_does_not_check_out_is_refused_without_showing_the_token() {
    let scratch = Scratch::new();
    assert!(load(&scratch.0).unwrap().is_none());
    let refused = |text: &str| {
        fs::write(scratch.0.join(FEEDBACK_FILE), text).unwrap();
        load(&scratch.0).err().map(|error| error.to_string()).unwrap_or_default()
    };
    let url = "url = \"https://feedback.example.org/submit\"";
    assert_eq!(refused(&format!("[feedback]\n{url}\n")), "");
    for (wrong, named) in [
        ("[feedback]\n".to_owned(), "url"),
        ("[feedback]\nurl = \"http://feedback.example.org/submit\"\n".to_owned(), "https"),
        (format!("[feedback]\n{url}\nproject = \"two words\"\n"), "project"),
        (format!("[feedback]\n{url}\nclient-certificate = \"one.pem\"\n"), "client-key"),
        (format!("[feedback]\n{url}\nca-bundle = \"../ca.pem\"\n"), "ca-bundle"),
        (format!("[feedback]\n{url}\ntoken = \"x\"\n"), "token"),
        (format!("[feedback]\n{url}\nbearer-token-file = \"gone.token\"\n"), "gone.token"),
    ] {
        let why = refused(&wrong);
        assert!(why.contains(FEEDBACK_FILE) && why.contains(named), "{wrong}: {why}");
    }
    owner_only(&scratch.0.join(TOKEN_FILE), "fixture\nX-Other: fixture");
    let why = refused(&format!("[feedback]\n{url}\nbearer-token-file = \"{TOKEN_FILE}\"\n"));
    assert!(why.contains(TOKEN_FILE) && !why.contains("X-Other") && !why.contains("fixture"), "{why}");
}
