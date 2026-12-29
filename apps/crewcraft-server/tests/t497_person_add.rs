//! T497: `person-add`, against a running server and a stopped one: others find the person, write to them and put them in a
//! room before their first sign-in, and the person finds all of it when they come. Unix.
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
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::presence::{NOT_HERE, State};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE};
use crewcraft_proto::signin::SignIn;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_tls::{DeadlineSocket, client_config, connect};
use crewcraft_totp::{Totp, base32};
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS | FEATURE_MORE;
const NAME: &str = "127.0.0.1";
const PERSON: &str = "person@example.org";
/// Added before their first sign-in.
const LATER: &str = "later@example.org";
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
        let path = std::env::temp_dir().join(format!("cc497{label}{}-{}", std::process::id(), nonce % 1_000_000_000));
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
fn sign_in(port: u16, email: &str, config: Arc<ClientConfig>, authenticator: &Totp) -> Result<Chat, String> {
    let socket = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), WAIT).unwrap();
    let tls = connect(socket, config, rustls::pki_types::ServerName::try_from(NAME.to_owned()).unwrap()).map_err(|error| error.to_string())?;
    let stream = StreamOwned::new(tls.conn, DeadlineSocket::new(tls.sock, cutoff()));
    let code = authenticator.generate((wall_ms() + STEP_MS) / 1000);
    let request = SignIn { email, password: PASSWORD, code: &code };
    let hello = Hello { min_version: 1, max_version: 1, features: FEATURES, client: "t497 test client".into() };
    let set_deadline: fn(&mut ClientStream, Instant) = |stream, deadline| stream.sock.set_deadline(deadline);
    ChatSession::connect(stream, set_deadline, &request, hello, Settings::new(email), WAIT, cutoff()).map_err(|error| format!("{error:?}"))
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

/// How the person's session shows `LATER`, if it lists them.
fn state(chat: &mut Chat) -> Option<State> {
    let (_, presence) = chat.here(NOT_HERE, 0, cutoff()).unwrap().unwrap();
    presence.people.into_iter().find(|(person, _)| person == LATER).map(|(_, shown)| shown.state)
}

fn says(output: &Output) -> String {
    succeeded(output).trim_end().to_owned()
}

#[test]
fn what_is_written_to_a_person_waits_for_their_first_sign_in() {
    let scratch = Scratch::new("a");
    let (data, port) = install(&scratch.0);
    let serving = Serving::start(&data);
    let d = path(&data);
    let (device, authenticator) = enroll(&invited(&scratch, &data, PERSON, "1.txt"));
    let mut chat = sign_in(port, PERSON, device, &authenticator).unwrap();
    // An invitation alone does not show them to everybody.
    let link = invited(&scratch, &data, LATER, "2.txt");
    assert!(chat.find_people("later", cutoff()).unwrap().people.is_empty());
    assert!(chat.open_direct(LATER, cutoff()).is_err());

    let add = |email: &str| server(&["person-add", d, email]);
    let next = "Others can write to them now. To let them sign in, invite them.";
    assert_eq!(says(&add("Later@Example.org")), format!("{LATER} is added. {next}"));
    assert_eq!(says(&add(LATER)), format!("{LATER} was already added. {next}"));
    refused(&add(PERSON), "has an account already");

    assert_eq!(chat.find_people("later", cutoff()).unwrap().people, [LATER]);
    let direct = chat.open_direct(LATER, cutoff()).unwrap();
    chat.post(&direct, "welcome", wall_ms(), 0, cutoff()).unwrap();
    let group = chat.create_room("Workshop", &[LATER.to_owned()], cutoff()).unwrap();
    assert_eq!(state(&mut chat), Some(State::NotYet));
    // Nobody hands them a room: it would have no owner who is there.
    assert!(chat.change_member(&group, LATER, MemberChange::MakeOwner, MemberRole::Member, cutoff()).is_err());

    // They come with the invitation from before, and everything is there.
    let (device, authenticator) = enroll(&link);
    let mut later = sign_in(port, LATER, device, &authenticator).unwrap();
    let rooms = later.list_rooms(wall_ms(), cutoff()).unwrap();
    assert!(rooms.contains(&direct) && rooms.contains(&group), "{rooms:?}");
    later.sync(&direct, false, wall_ms(), 0, cutoff()).unwrap();
    let shown = later.view(&direct).unwrap().shown();
    assert!(shown.iter().any(|line| matches!(line, Shown::Line(line) if line.html.contains("welcome"))));
    assert_ne!(state(&mut chat), Some(State::NotYet));
    chat.change_member(&group, LATER, MemberChange::MakeOwner, MemberRole::Member, cutoff()).unwrap();
    refused(&add(LATER), "has an account already");
    drop((chat, later));
    serving.terminate();

    // Stopped, the command opens the directory itself. Who starts over is known no more, and can be added again.
    succeeded(&server(&["person-reset", d, LATER]));
    assert_eq!(says(&add(LATER)), format!("{LATER} is added. {next}"));
    succeeded(&server(&["person-reset", d, LATER]));
    refused(&server(&["person-archives", d, LATER]), "no one was added as that");
    assert_eq!(says(&add(LATER)), format!("{LATER} is added. {next}"));
    succeeded(&server(&["person-archives", d, LATER]));

    let audit = succeeded(&server(&["audit", d]));
    let told: Vec<&str> = audit.lines().filter_map(|line| line.split_once(": ")).map(|(_, action)| action).collect();
    let (add, reset) = (format!("person.add {LATER}"), format!("person.reset {LATER}"));
    let invites = [PERSON, LATER].map(|email| format!("person.invite {email}"));
    assert_eq!(told, [&invites[0], &invites[1], &add, &reset, &add, &reset, &add]);
}
