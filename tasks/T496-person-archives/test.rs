//! T496: `person-archives`, against a running server and a stopped one: a person who came after an import reads and searches
//! what was imported. Unix.
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::chat_session::ChatSession;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft_client_core::notify::Settings;
use crewcraft_client_core::room_view::Shown;
use crewcraft_enroll::InvitationLink;
use crewcraft_proto::handshake::Hello;
use crewcraft_proto::request::FEATURE_LIST_ROOMS;
use crewcraft_proto::signin::SignIn;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_tls::{DeadlineSocket, client_config, connect};
use crewcraft_totp::{Totp, base32};
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::json;

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const NAME: &str = "127.0.0.1";
const PERSON: &str = "person@example.org";
/// Archive rooms besides the one-to-one conversation.
const ROOMS: usize = 200;
const PASSWORD: &str = "synthetic admin socket password";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn cutoff() -> Instant {
    Instant::now() + WAIT
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        // Short: a Unix socket path has a small length limit.
        let path = std::env::temp_dir().join(format!("cc496{label}{}-{}", std::process::id(), nonce % 1_000_000_000));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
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

fn install(dir: &Path) -> (PathBuf, u16) {
    let data = dir.join("data");
    // The recorded listen address cannot be port zero.
    let port = port::free_port();
    let config = ServerConfig { name: ServerName::parse(NAME).unwrap(), listen: format!("127.0.0.1:{port}").parse().unwrap() };
    drop(server_install::create(&data, &config, wall_ms()).unwrap());
    (data, port)
}

/// `serve`, running, with its standard output read line by line.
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

fn link_in(file: &Path) -> InvitationLink {
    let text = fs::read_to_string(file).unwrap();
    InvitationLink::parse(text.lines().find(|line| line.starts_with("crewcraft://")).unwrap()).unwrap()
}

fn totp_from(otpauth: &str) -> Totp {
    let secret = otpauth.split(['?', '&']).find_map(|part| part.strip_prefix("secret=")).unwrap();
    Totp::with_defaults(base32::decode(secret).unwrap()).unwrap()
}

/// Enroll a device from an invitation link, as the desktop app does, and return its client configuration and the
/// person's authenticator.
fn enroll(link: &InvitationLink) -> (Arc<ClientConfig>, Totp) {
    let endpoint = ServerEndpoint::from_invitation(link, WAIT).unwrap();
    let key = KeyPair::generate().unwrap();
    let csr = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
    let expected_spki = key.subject_public_key_info();
    let request =
        EnrollmentRequest { device_name: "Synthetic Test Device", csr: csr.der().as_ref(), password: PASSWORD, expected_spki: &expected_spki };
    let mut authenticator = None;
    let chain = endpoint
        .open_bootstrap(link.code(), WAIT)
        .unwrap()
        .enroll(request, |setup, _| {
            let totp = totp_from(setup.protected_uri());
            let code = totp.generate(wall_ms() / 1000);
            authenticator = Some(totp);
            FirstTotpCode::parse(code)
        })
        .unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(endpoint.root_der().to_vec())).unwrap();
    let identity = (vec![chain.leaf, chain.issuer], PrivatePkcs8KeyDer::from(key.serialize_der()).into());
    (client_config(roots, Some(identity)).unwrap(), authenticator.unwrap())
}

type ClientStream = StreamOwned<ClientConnection, DeadlineSocket>;
type Chat = ChatSession<ClientStream, fn(&mut ClientStream, Instant)>;

/// Sign in and keep the session open. The code is the next step's: the enrollment code's step is spent, and the
/// server accepts one step of skew.
fn sign_in(port: u16, config: Arc<ClientConfig>, authenticator: &Totp) -> Result<Chat, String> {
    let socket = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), WAIT).unwrap();
    let tls = connect(socket, config, rustls::pki_types::ServerName::try_from(NAME.to_owned()).unwrap()).map_err(|error| error.to_string())?;
    let stream = StreamOwned::new(tls.conn, DeadlineSocket::new(tls.sock, cutoff()));
    let code = authenticator.generate((wall_ms() + STEP_MS) / 1000);
    let request = SignIn { email: PERSON, password: PASSWORD, code: &code };
    let hello = Hello { min_version: 1, max_version: 1, features: FEATURE_LIST_ROOMS, client: "t496 test client".into() };
    let set_deadline: fn(&mut ClientStream, Instant) = |stream, deadline| stream.sock.set_deadline(deadline);
    ChatSession::connect(stream, set_deadline, &request, hello, Settings::new(PERSON), WAIT, cutoff()).map_err(|error| format!("{error:?}"))
}

fn refused(output: &Output, why: &str) {
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success() && said.contains(why), "{said}");
}

fn invited(scratch: &Scratch, data: &Path, email: &str, file: &str) -> InvitationLink {
    let file = scratch.0.join(file);
    succeeded(&server(&["invite", path(data), email, "--invitation-file", path(&file)]));
    link_in(&file)
}

/// Import `ROOMS` rooms with a message each, and one conversation of two others, into `data`.
fn import(scratch: &Scratch, data: &Path) {
    let (mut rooms, mut messages) = (Vec::new(), Vec::new());
    for n in 0..ROOMS {
        rooms.push(json!({"key": format!("c{n}"), "kind": "channel", "name": format!("Site {n}"), "members": []}));
        messages.push(json!({"room": format!("c{n}"), "key": "m", "author": "ana@example.org", "sent_ms": 1_700_000_000_000u64, "text": "the gate"}));
    }
    rooms.push(json!({"key": "d", "kind": "direct", "name": "", "members": ["ana@example.org", "bo@example.org"]}));
    messages.push(json!({"room": "d", "key": "m", "author": "ana@example.org", "sent_ms": 1_700_000_000_000u64, "text": "between us"}));
    let bundle = scratch.0.join("bundle");
    fs::create_dir_all(&bundle).unwrap();
    let value = json!({"format": "crewcraft-import/1", "source": "teams", "rooms": rooms, "messages": messages});
    fs::write(bundle.join("bundle.json"), serde_json::to_vec(&value).unwrap()).unwrap();
    succeeded(&server(&["import", path(data), "--bundle", path(&bundle)]));
}

#[test]
fn a_new_person_reads_the_archive() {
    let scratch = Scratch::new("a");
    let (data, port) = install(&scratch.0);
    import(&scratch, &data);
    let serving = Serving::start(&data);
    let d = path(&data);
    let run = |options: &[&str]| server(&[&["person-archives", d, "Person@Example.org"], options].concat());
    refused(&run(&[]), "no one has an account");
    let (device, authenticator) = enroll(&invited(&scratch, &data, PERSON, "1.txt"));
    let mut chat = sign_in(port, device, &authenticator).unwrap();
    // An ordinary room stays as it is.
    succeeded(&server(&["room", d, "ana@example.org", "Today"]));

    let left_out = "Left out: 1 archived one-to-one conversations of others (add --direct to include them).\n";
    let would = format!("Dry run: nothing was changed. Would put {PERSON} in {ROOMS} archive rooms. They were in 0 already.\n{left_out}");
    assert_eq!(succeeded(&run(&["--dry-run"])), would);
    assert!(chat.list_rooms(wall_ms(), cutoff()).unwrap().is_empty());
    assert_eq!(succeeded(&run(&[])), format!("Put {PERSON} in {ROOMS} archive rooms. They were in 0 already.\n{left_out}"));
    let rooms = chat.list_rooms(wall_ms(), cutoff()).unwrap();
    assert_eq!(rooms.len(), ROOMS);
    assert!(rooms.iter().any(|room| room == "site-7") && !rooms.iter().any(|room| room == "today"), "{rooms:?}");
    chat.sync("site-7", false, wall_ms(), 0, cutoff()).unwrap();
    let shown = chat.view("site-7").unwrap().shown();
    assert!(shown.iter().any(|line| matches!(line, Shown::Line(line) if line.html.contains("the gate"))));
    refused(&run(&["--everything"]), "unknown person-archives option");
    drop(chat);
    serving.terminate();

    // Stopped, the command opens the directory itself, and what was done before is still so.
    let both = succeeded(&run(&["--dry-run", "--direct"]));
    assert_eq!(both, format!("Dry run: nothing was changed. Would put {PERSON} in 1 archive rooms. They were in {ROOMS} already.\n"));
    assert_eq!(succeeded(&run(&["--direct"])), format!("Put {PERSON} in 1 archive rooms. They were in {ROOMS} already.\n"));
    assert_eq!(succeeded(&run(&[])), format!("Put {PERSON} in 0 archive rooms. They were in {} already.\n", ROOMS + 1));

    let audit = succeeded(&server(&["audit", d]));
    let told: Vec<&str> = audit.lines().filter_map(|line| line.split_once(": ")).map(|(_, action)| action).collect();
    let invite = format!("person.invite {PERSON}");
    let (all, one) = (format!("person.archives {PERSON} {ROOMS}"), format!("person.archives {PERSON} 1"));
    assert_eq!(told, [invite.as_str(), "room.create today by ana@example.org", &all, &one]);
}
