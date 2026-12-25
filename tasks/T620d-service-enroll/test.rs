//! T620d: `crewcraft service enroll`, the service account's side of enrollment. Against the real server program,
//! serving: an invitation file from `crewcraft-server service` enrolls this host as a device of that service and
//! leaves a record that connects as it; a refused or failed attempt leaves no folder and does not use the invitation;
//! a person's invitation enrolls nothing. Against a scripted server: the certificate that comes back is taken only if
//! it is for this device's key and from the pinned root. Unix (the server's commands reach it over its control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::device::DeviceError;
use crewcraft::device_store::DeviceStore;
use crewcraft::enroll_client::{CertificateProblem, EnrollmentError, ExchangeProblem, ServiceEnrollmentRequest, enroll_service};
use crewcraft::service_cli::{self, Enrolled, MAX_INVITATION_BYTES, PROFILE, ServiceError};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_enroll::{EnrollmentCode, InvitationLink};
use crewcraft_pki::{Authority, Claims};
use crewcraft_proto::bootstrap::{self, BootstrapRequest, BootstrapResponse};
use crewcraft_proto::frame;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};

const WAIT: Duration = Duration::from_secs(10);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        // Short: a Unix socket path has a small length limit.
        let path = std::env::temp_dir().join(format!("cc620d{}-{}", std::process::id(), nonce % 1_000_000_000));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// The server binary with no terminal, as a script or a service unit runs it.
fn server(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).args(args).stdin(Stdio::null()).output().unwrap()
}

fn succeeded(output: &Output) -> String {
    assert!(output.status.success(), "stdout {}\nstderr {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn install(dir: &Path) -> PathBuf {
    let data = dir.join("data");
    // A port that was free a moment ago: the recorded listen address cannot be port zero.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: format!("127.0.0.1:{port}").parse().unwrap() };
    drop(server_install::create(&data, &config, wall_ms()).unwrap());
    data
}

/// `serve`, running.
struct Serving {
    child: Child,
    lines: Receiver<String>,
}

impl Serving {
    fn start(data: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_crewcraft-server"))
            .arg("serve")
            .arg(data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let first = lines.recv_timeout(WAIT).unwrap();
        assert!(first.starts_with("CrewCraft listening on"), "{first}");
        Self { child, lines }
    }

    /// Stop it the way a service manager does, and check it stopped cleanly.
    fn terminate(mut self) {
        let pid = self.child.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "serve did not stop after SIGTERM");
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "serve exited with {status}");
        assert_eq!(self.lines.recv_timeout(Duration::from_secs(1)).unwrap(), "CrewCraft stopped.");
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The invitation in a file the server wrote, read the way `crewcraft service enroll` reads it.
fn invitation(file: &Path) -> InvitationLink {
    service_cli::read_invitation(&mut File::open(file).unwrap()).unwrap()
}

/// Whether the server admits the device recorded in `store` and answers it. (A server with no identity provider
/// answers the question "how do people sign in through the organization" with "they do not".)
fn admitted(store: &Path) -> bool {
    let device = DeviceStore::open(store).unwrap().load(PROFILE).unwrap();
    matches!(device.endpoint().begin_external(device.identity().unwrap()), Ok(None))
}

#[test]
fn a_service_enrolls_with_its_invitation_file_and_connects_as_itself() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    let serving = Serving::start(&data);
    succeeded(&server(&["service", d, "billing", "--invitation-file", path(&file("billing.txt"))]));
    let link = invitation(&file("billing.txt"));

    // A store that cannot be made, and a name too long to send: the invitation is not used, and nothing is left.
    assert!(matches!(service_cli::enroll(&link, &file("billing.txt").join("store"), "host-1", WAIT), Err(ServiceError::Store(_))));
    assert!(matches!(
        service_cli::enroll(&link, &file("store"), &"n".repeat(2000), WAIT),
        Err(ServiceError::Enroll(DeviceError::Enrollment(EnrollmentError::Setup(_))))
    ));
    // A device name the server refuses: nothing is enrolled, no folder is left, and the invitation still works.
    assert!(matches!(
        service_cli::enroll(&link, &file("store"), "  ", WAIT),
        Err(ServiceError::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmRefused(_))))
    ));
    assert!(!file("store").exists());
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "The service billing has no devices.\n");

    // The same invitation, now with a name: this host is a device of the service.
    let Enrolled { subject, record } = service_cli::enroll(&link, &file("store"), "host-1", WAIT).unwrap();
    assert_eq!(subject, "service:billing");
    assert_eq!(record.parent(), Some(file("store").as_path()));
    assert_eq!(fs::metadata(&record).unwrap().permissions().mode() & 0o777, 0o600, "the record holds the private key");
    assert_eq!(fs::metadata(file("store")).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "1\tlive\thost-1\n");
    assert!(admitted(&file("store")));

    // An invitation is good once: a second host cannot use it, and is told so.
    // The server answers a spent invitation with nothing at all, so the error lists what that can mean.
    let no_answer =
        ServiceError::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmationUnknown(ExchangeProblem::Io(std::io::ErrorKind::UnexpectedEof))));
    let spent = service_cli::enroll(&link, &file("store-2"), "host-2", WAIT).unwrap_err();
    assert_eq!(spent, no_answer);
    assert!(spent.to_string().contains("used") && spent.to_string().contains("made for a person"), "{spent}");
    assert!(!file("store-2").exists());

    // A folder that exists is never written into, and the invitation is not used for it.
    succeeded(&server(&["service-code", d, "billing", "--invitation-file", path(&file("billing-2.txt"))]));
    let second = invitation(&file("billing-2.txt"));
    fs::create_dir(file("taken")).unwrap();
    assert_eq!(service_cli::enroll(&second, &file("taken"), "host-2", WAIT), Err(ServiceError::StoreExists));
    assert_eq!(service_cli::enroll(&second, &file("store"), "host-2", WAIT), Err(ServiceError::StoreExists));
    assert_eq!(fs::read_dir(file("taken")).unwrap().count(), 0);
    service_cli::enroll(&second, &file("store-2"), "host-2", WAIT).unwrap();
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "1\tlive\thost-1\n2\tlive\thost-2\n");

    // A person's invitation enrolls no service: the server closes the connection.
    succeeded(&server(&["invite", d, "person@example.org", "--invitation-file", path(&file("person.txt"))]));
    let for_a_person = service_cli::enroll(&invitation(&file("person.txt")), &file("store-3"), "host-3", WAIT).unwrap_err();
    assert_eq!(for_a_person, no_answer);
    assert!(!file("store-3").exists());
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "1\tlive\thost-1\n2\tlive\thost-2\n");

    // The owner revokes one device: that record stops working, the other goes on.
    succeeded(&server(&["service-revoke", d, "billing", "1"]));
    assert!(!admitted(&file("store")));
    assert!(admitted(&file("store-2")));
    serving.terminate();

    // With no server to check against the invitation, nothing is made.
    assert!(matches!(service_cli::enroll(&second, &file("store-4"), "host-4", WAIT), Err(ServiceError::Server(_))));
    assert!(!file("store-4").exists());
}

/// A server that sends what the test scripted and keeps what the client sent.
struct Scripted {
    incoming: Cursor<Vec<u8>>,
    sent: Rc<RefCell<Vec<u8>>>,
}

impl Read for Scripted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.incoming.read(buffer)
    }
}

impl Write for Scripted {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.sent.borrow_mut().write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn scripted(response: Option<BootstrapResponse>) -> (Scripted, Rc<RefCell<Vec<u8>>>) {
    let incoming = response.map(|response| frame::encode(&bootstrap::encode_bootstrap_response(1, &response).unwrap()).unwrap());
    let sent = Rc::new(RefCell::new(Vec::new()));
    (Scripted { incoming: Cursor::new(incoming.unwrap_or_default()), sent: sent.clone() }, sent)
}

#[test]
fn the_certificate_is_taken_only_for_this_key_and_from_the_pinned_root() {
    let now_ms = wall_ms();
    let root = Authority::create_root("Synthetic Root", now_ms).unwrap();
    let mut issuer = root.create_issuing("Synthetic Issuer", now_ms).unwrap();
    let request_of = |key: &KeyPair| CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(key).unwrap().der().to_vec();
    let (key, other_key) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
    let (csr, spki) = (request_of(&key), key.subject_public_key_info());
    let claims = Claims { person: "service:billing", device_id: 1 };
    let mut activated = |csr: &[u8]| BootstrapResponse::Activated {
        certificate: issuer.issue_device(csr, &claims, now_ms).unwrap().certificate,
        issuer_certificate: issuer.certificate().to_vec(),
    };
    let (mine, another) = (activated(&csr), activated(&request_of(&other_key)));
    let request = || ServiceEnrollmentRequest { device_name: "host-1", csr: &csr, expected_spki: &spki };

    // One request goes out, and the chain that comes back is this device's.
    let (stream, sent) = scripted(Some(mine.clone()));
    let chain = enroll_service(stream, request(), root.certificate()).unwrap();
    let BootstrapResponse::Activated { certificate, issuer_certificate } = &mine else { panic!() };
    assert_eq!((chain.leaf.as_ref(), chain.issuer.as_ref()), (certificate.as_slice(), issuer_certificate.as_slice()));
    let sent = sent.borrow();
    let mut frames = Cursor::new(sent.as_slice());
    let first = frame::read_frame(&mut frames, frame::MAX_FRAME).unwrap().unwrap();
    let (_, asked) = bootstrap::decode_bootstrap_request(first.payload()).unwrap();
    assert!(asked == BootstrapRequest::EnrollService { device_name: "host-1".into(), csr: csr.clone() });
    assert!(frame::read_frame(&mut frames, frame::MAX_FRAME).unwrap().is_none(), "one request, nothing more");

    // A certificate for another key, or under another root, is refused.
    let refused = |response, pinned: &[u8]| enroll_service(scripted(response).0, request(), pinned).unwrap_err();
    assert_eq!(refused(Some(another), root.certificate()), EnrollmentError::ActivatedCertificateRejected(CertificateProblem::WrongDeviceKey));
    let stranger = Authority::create_root("Another Root", now_ms).unwrap();
    assert!(matches!(refused(Some(mine), stranger.certificate()), EnrollmentError::ActivatedCertificateRejected(_)));
    // A refusal is a refusal; anything else leaves the outcome unknown.
    assert_eq!(refused(Some(BootstrapResponse::Error { code: 5 }), root.certificate()), EnrollmentError::ConfirmRefused(5));
    let setup = BootstrapResponse::Setup { totp_uri: "otpauth://totp/x".into() };
    assert_eq!(refused(Some(setup), root.certificate()), EnrollmentError::ConfirmationUnknown(ExchangeProblem::UnexpectedReply));
    assert_eq!(refused(None, root.certificate()), EnrollmentError::ConfirmationUnknown(ExchangeProblem::Io(io::ErrorKind::UnexpectedEof)));
}

#[test]
fn the_invitation_is_found_in_the_file_the_server_writes() {
    let code = EnrollmentCode::from_bytes([7; 20]);
    let root = RootFingerprint::from_der(b"synthetic root certificate bytes");
    let link = format!("crewcraft://enroll?server=chat.example.org:7443&code={}&root_sha256={root}", code.to_display());
    let read = |text: String| service_cli::read_invitation(&mut text.as_bytes());
    let found = read(format!("Private invitation for service:billing\r\n  {link}\r\nServer chat.example.org\n")).unwrap();
    assert_eq!((found.server(), found.code().as_bytes()), ("chat.example.org:7443".to_string(), code.as_bytes()));
    assert_eq!(read("Private invitation for service:billing\nServer chat.example.org\n".into()), Err(ServiceError::NoLink));
    assert_eq!(read("Private invitation\ncrewcraft://enroll?server=chat.example.org:7443&code=nonsense\n".into()), Err(ServiceError::BadLink));
    // A file longer than an invitation is not an invitation, whatever its first lines say.
    assert_eq!(read(format!("{link}\n{}", "x".repeat(MAX_INVITATION_BYTES as usize))), Err(ServiceError::NoLink));
}
