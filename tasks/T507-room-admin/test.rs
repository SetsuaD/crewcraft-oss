//! T507: the lists of people and rooms, taking a person out of a room, and a person who left, against a running server and
//! a stopped one. Unix.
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
use crewcraft_enroll::InvitationLink;
use crewcraft_proto::handshake::Hello;
use crewcraft_proto::request::{FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS};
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
const NAME: &str = "127.0.0.1";
const PASSWORD: &str = "synthetic admin socket password";
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
/// Enough rooms that their list does not fit in one answer.
const ROOMS: usize = 90;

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
        let path = std::env::temp_dir().join(format!("cc507{label}{}-{}", std::process::id(), nonce % 1_000_000_000));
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
    let (mut installation, _root) = server_install::create(&data, &config, wall_ms()).unwrap();
    for n in 0..ROOMS {
        installation.rooms.create_room("zoe@example.org", &format!("Site {n} with a longer name")).unwrap();
    }
    drop(installation);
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
fn sign_in(person: &str, port: u16, config: Arc<ClientConfig>, authenticator: &Totp) -> Result<Chat, String> {
    let socket = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), WAIT).unwrap();
    let tls = connect(socket, config, rustls::pki_types::ServerName::try_from(NAME.to_owned()).unwrap()).map_err(|error| error.to_string())?;
    let stream = StreamOwned::new(tls.conn, DeadlineSocket::new(tls.sock, cutoff()));
    let code = authenticator.generate((wall_ms() + STEP_MS) / 1000);
    let request = SignIn { email: person, password: PASSWORD, code: &code };
    let hello =
        Hello { min_version: 1, max_version: 1, features: FEATURE_LIST_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS, client: "t507 test client".into() };
    let set_deadline: fn(&mut ClientStream, Instant) = |stream, deadline| stream.sock.set_deadline(deadline);
    ChatSession::connect(stream, set_deadline, &request, hello, Settings::new(person), WAIT, cutoff()).map_err(|error| format!("{error:?}"))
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

fn columns(output: &Output) -> Vec<Vec<String>> {
    succeeded(output).lines().map(|line| line.split('\t').map(str::to_owned).collect()).collect()
}

#[test]
fn an_operator_sees_who_and_what_there_is_and_ends_the_place_of_somebody_who_left() {
    let scratch = Scratch::new("a");
    let (data, port) = install(&scratch.0);
    let serving = Serving::start(&data);
    let d = path(&data);
    let run = |command: &str, words: &[&str]| server(&[&[command, d], words].concat());

    let (device, authenticator) = enroll(&invited(&scratch, &data, "Ana@Example.org", "1.txt"));
    let mut ana = sign_in(ANA, port, device.clone(), &authenticator).unwrap();
    enroll(&invited(&scratch, &data, BO, "2.txt"));
    enroll(&invited(&scratch, &data, CY, "3.txt"));
    succeeded(&run("person-add", &[DEE]));
    succeeded(&run("person-moderator", &[BO, "on"]));
    let people =
        [format!("{ANA}\tactive\t1\t-"), format!("{BO}\tactive\t1\tmoderator"), format!("{CY}\tactive\t1\t-"), format!("{DEE}\tadded\t0\t-")];
    assert_eq!(succeeded(&run("people", &[])).lines().collect::<Vec<_>>(), people);

    assert_eq!(succeeded(&run("room", &[ANA, "Gate"])), "Room gate\n");
    succeeded(&run("room", &[ANA, "Alone"]));
    for member in [BO, CY, DEE] {
        succeeded(&run("add-member", &["gate", ANA, member]));
    }
    let direct = ana.open_direct(BO, cutoff()).unwrap();
    let notes = ana.open_direct("", cutoff()).unwrap();

    // The whole list comes in several answers of the running server, each room once.
    let all = columns(&run("rooms", &[]));
    assert_eq!(all.len(), ROOMS + 2);
    assert!(all.windows(2).all(|two| two[0][0] < two[1][0]), "in order, none twice");
    assert!(all.contains(&["gate", "room", "4", ANA, "Gate"].map(str::to_owned).to_vec()), "{all:?}");
    let with_direct = columns(&run("rooms", &["--direct"]));
    assert_eq!(with_direct.len(), ROOMS + 3, "nobody's notes are listed");
    assert!(with_direct.iter().any(|line| line[0] == direct && line[1] == "direct" && line[2] == "2"), "{with_direct:?}");
    assert!(!with_direct.iter().any(|line| line[0] == notes));
    let names = |output: &Output| columns(output).into_iter().map(|mut line| line.remove(0)).collect::<Vec<_>>();
    assert_eq!(names(&run("rooms", &["Ana@Example.org"])), ["alone", "gate"]);
    assert_eq!(succeeded(&run("rooms", &["zoe@example.org"])).lines().count(), ROOMS, "also of somebody who has no account");
    refused(&run("rooms", &["nobody@example.org"]), "no one has an account as nobody@example.org");
    refused(&run("rooms", &[ANA, BO]), "one address");
    refused(&run("room-members", &["nowhere"]), "there is no room nowhere");
    let members = [format!("{ANA}\towner"), format!("{BO}\tmember"), format!("{CY}\tmember"), format!("{DEE}\tmember")];
    assert_eq!(succeeded(&run("room-members", &["gate"])).lines().collect::<Vec<_>>(), members);

    refused(&run("remove-member", &["gate", BO, CY]), "may not take cy@example.org out of gate");
    refused(&run("remove-member", &["gate", "zoe@example.org", CY]), "zoe@example.org is not in it");
    refused(&run("remove-member", &[&direct, ANA, BO]), "never changes");
    refused(&run("remove-member", &["alone", ANA, ANA]), "the only owner of alone");
    assert_eq!(succeeded(&run("remove-member", &["gate", ANA, CY])), "cy@example.org is out of gate.\n");
    assert_eq!(succeeded(&run("remove-member", &["gate", ANA, CY])), "cy@example.org was not in gate.\n");
    assert_eq!(succeeded(&run("rooms", &[CY])), "No rooms.\n");
    ana.sync("gate", false, wall_ms(), 0, cutoff()).unwrap();
    ana.ping(wall_ms(), cutoff()).unwrap();
    let said: Vec<&String> = ana.view("gate").unwrap().room_lines().values().collect();
    assert_eq!(said, ["ana@example.org removed cy@example.org."], "the room says so");

    refused(&run("person-left", &["nobody@example.org"]), "no one has an account");
    refused(&run("person-left", &[ANA, "--to", DEE]), "dee@example.org cannot take over");
    refused(&run("person-left", &[ANA, "--to", ANA]), "ana@example.org cannot take over");
    refused(&run("person-left", &[ANA, "--now"]), "unknown person-left option");
    let what = format!(
        "{ANA} no longer signs in. Devices that stopped working: 1. Rooms they are out of: 1.\n\
         Direct messages and archives that stay as they are: 2.\nRooms with a new owner:\ngate\t{BO}\n\
         Rooms that are still theirs, because nobody else there can become the owner:\nalone\n"
    );
    let dry = succeeded(&run("person-left", &[ANA, "--to", CY, "--dry-run"]));
    assert_eq!(dry, format!("Dry run: nothing was changed. This is what would be so:\n{what}"));
    assert_eq!(ana.list_rooms(wall_ms(), cutoff()).unwrap().len(), 4);
    assert_eq!(succeeded(&run("person-left", &[ANA, "--to", CY])), what);
    assert!(ana.list_rooms(wall_ms(), cutoff()).is_err(), "whoever has it open is out");
    assert!(sign_in(ANA, port, device, &authenticator).is_err());
    assert_eq!(succeeded(&run("room-members", &["gate"])), format!("{BO}\towner\n{DEE}\tmember\n"));
    assert_eq!(names(&run("people", &[])), [BO, CY, DEE]);

    // Stopped, the commands open the directory themselves and say the same.
    let running = succeeded(&run("rooms", &["--direct"]));
    serving.terminate();
    assert_eq!(succeeded(&run("rooms", &["--direct"])), running);
    assert_eq!(succeeded(&run("rooms", &[CY])), "No rooms.\n");
    succeeded(&run("add-member", &["alone", ANA, CY]));
    let rest = succeeded(&run("person-left", &[ANA]));
    assert!(rest.contains("stopped working: 0. Rooms they are out of: 1.") && rest.contains(&format!("alone\t{CY}")), "{rest}");
    refused(&run("remove-member", &["alone", CY, CY]), "the only owner of alone");

    let audit = succeeded(&run("audit", &[]));
    let told: Vec<&str> = audit.lines().filter_map(|line| line.split_once(": ")).map(|(_, action)| action).collect();
    let expected = [
        "person.invite ana@example.org",
        "person.invite bo@example.org",
        "person.invite cy@example.org",
        "person.add dee@example.org",
        "person.moderator bo@example.org on",
        "room.create gate by ana@example.org",
        "room.create alone by ana@example.org",
        "room.add gate bo@example.org by ana@example.org",
        "room.add gate cy@example.org by ana@example.org",
        "room.add gate dee@example.org by ana@example.org",
        "room.remove gate cy@example.org by ana@example.org",
        "person.reset ana@example.org",
        "person.left ana@example.org 1",
        "room.add alone cy@example.org by ana@example.org",
        "person.left ana@example.org 1",
    ];
    assert_eq!(told, expected);
}
