//! T620c: the operator's commands for service accounts: `service`, `service-code`, `service-devices`, `service-revoke`
//! and `service-remove`. Each works with the server stopped, on the data directory itself, and while `serve` runs, over
//! its control socket, and says the same thing either way. What they changed is read back from the account store.
//! The real server binary, with no terminal. Unix.
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft_enroll::InvitationLink;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_store::{ServiceEnrollment, StoreError};

const WAIT: Duration = Duration::from_secs(10);
/// An identity provider's settings, as `identity.toml` holds them.
const IDENTITY: &str = "[identity]\nsource = \"oidc\"\nissuer = \"https://id.example.org/application/o/chat/\"\nclient-id = \"chat\"\n";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        // Short: a Unix socket path has a small length limit.
        let path = std::env::temp_dir().join(format!("cc620c{}-{}", std::process::id(), nonce % 1_000_000_000));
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

/// The command failed, said `why`, and printed nothing as done.
fn refused(output: &Output, why: &str) {
    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success() && stderr.contains(why), "expected a refusal saying {why:?}\nstdout {stdout}\nstderr {stderr}");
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

/// The bootstrap key of the invitation a command wrote to `file`, after checking the file is a private invitation
/// for `address`.
fn invitation_key(file: &Path, address: &str) -> [u8; 32] {
    assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600, "an invitation file is its owner's only");
    let text = fs::read_to_string(file).unwrap();
    assert!(text.starts_with(&format!("Private invitation for {address}\n")), "{text}");
    let link = text.lines().find(|line| line.starts_with("crewcraft://")).unwrap();
    assert!(!link.contains("signin"), "a service's link says nothing about signing in: {link}");
    InvitationLink::parse(link).unwrap().code().bootstrap_public_key()
}

/// What the account store says the invitation with this key will enroll.
fn enrolls(data: &Path, key: &[u8; 32]) -> Result<(String, u64), StoreError> {
    let (installation, _) = server_install::open(data, wall_ms()).unwrap();
    installation.accounts.preview_service(key, wall_ms())
}

#[test]
fn the_service_commands_work_with_the_server_stopped_and_while_it_serves() {
    let scratch = Scratch::new();
    let data = install(&scratch.0);
    let (d, file) = (path(&data), |name: &str| scratch.0.join(name));
    let never = file("never.txt");

    // With the server stopped. `service` makes the account and an invitation for its first device.
    let stdout = succeeded(&server(&["service", d, "billing", "--invitation-file", path(&file("billing.txt"))]));
    assert!(stdout.contains("Service billing made.") && stdout.contains("written to"), "{stdout}");
    let billing_key = invitation_key(&file("billing.txt"), "service:billing");
    assert_eq!(enrolls(&data, &billing_key), Ok(("billing".to_string(), 1)));
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "The service billing has no devices.\n");

    // Refusals say why, and make nothing.
    refused(&server(&["service", d, "Billing", "--invitation-file", path(&never)]), "is not a service name");
    refused(&server(&["service", d, "billing", "--invitation-file", path(&never)]), "a name is never used twice");
    refused(&server(&["service-code", d, "ledger", "--invitation-file", path(&never)]), "there is no service named ledger");
    refused(&server(&["service-code", d, "Billing", "--invitation-file", path(&never)]), "is not a service name");
    refused(&server(&["service-devices", d, "ledger"]), "there is no service named ledger");
    // With nowhere private to show the invitation, the account is not made either.
    refused(&server(&["service", d, "ledger"]), "--invitation-file");
    refused(&server(&["service-devices", d, "ledger"]), "there is no service named ledger");
    assert!(!never.exists());

    // Two devices of billing, enrolled as its invitations will enroll them.
    {
        let (mut installation, _) = server_install::open(&data, wall_ms()).unwrap();
        let device = |bootstrap_pub, device_name, n: u8| ServiceEnrollment {
            bootstrap_pub,
            device_name,
            certificate: if n == 1 { b"synthetic leaf 1" } else { b"synthetic leaf 2" },
            spki_sha256: [n; 32],
            expected_device_id: None,
        };
        assert_eq!(installation.accounts.enroll_service(device(billing_key, "host-1", 1), wall_ms()), Ok(1));
        drop(installation);
        // `service-code`, with the server stopped: one more invitation.
        succeeded(&server(&["service-code", d, "billing", "--invitation-file", path(&file("billing-2.txt"))]));
        let second_key = invitation_key(&file("billing-2.txt"), "service:billing");
        let (mut installation, _) = server_install::open(&data, wall_ms()).unwrap();
        assert_eq!(installation.accounts.enroll_service(device(second_key, "host-2", 2), wall_ms()), Ok(2));
    }
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "1\tlive\thost-1\n2\tlive\thost-2\n");
    assert!(succeeded(&server(&["service-revoke", d, "billing", "2"])).contains("Device 2 of the service billing is revoked."));

    // While the server runs: the same commands, through its control socket.
    let serving = Serving::start(&data);
    let stdout = succeeded(&server(&["service", d, "ops", "--invitation-file", path(&file("ops.txt"))]));
    assert!(stdout.contains("Service ops made.") && stdout.contains("written to"), "{stdout}");
    succeeded(&server(&["service-code", d, "ops", "--invitation-file", path(&file("ops-2.txt"))]));
    assert_eq!(succeeded(&server(&["service-devices", d, "ops"])), "The service ops has no devices.\n");
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "1\tlive\thost-1\n2\trevoked\thost-2\n");
    refused(&server(&["service", d, "ops", "--invitation-file", path(&never)]), "a name is never used twice");
    refused(&server(&["service", d, "9lives", "--invitation-file", path(&never)]), "is not a service name");
    refused(&server(&["service-code", d, "ledger", "--invitation-file", path(&never)]), "there is no service named ledger");
    refused(&server(&["service-code", d, "Billing", "--invitation-file", path(&never)]), "is not a service name");
    refused(&server(&["service-devices", d, "ledger"]), "there is no service named ledger");
    assert!(succeeded(&server(&["service-revoke", d, "billing", "1"])).contains("Device 1 of the service billing is revoked."));
    assert!(succeeded(&server(&["service-revoke", d, "billing", "1"])).contains("was already revoked."));
    refused(&server(&["service-revoke", d, "billing", "9"]), "has no device with that number");
    refused(&server(&["service-revoke", d, "billing", "one"]), "a device number is a whole number");
    refused(&server(&["service-revoke", d, "ledger", "1"]), "there is no service named ledger");
    assert_eq!(succeeded(&server(&["service-devices", d, "billing"])), "1\trevoked\thost-1\n2\trevoked\thost-2\n");
    assert!(succeeded(&server(&["service-remove", d, "billing"])).contains("Service billing removed."));
    refused(&server(&["service-remove", d, "billing"]), "there is no service named billing");
    refused(&server(&["service-code", d, "billing", "--invitation-file", path(&never)]), "there is no service named billing");
    assert!(!never.exists());
    serving.terminate();

    // What the running server did is in the account store.
    let (ops_key, ops_key_2) = (invitation_key(&file("ops.txt"), "service:ops"), invitation_key(&file("ops-2.txt"), "service:ops"));
    assert_eq!(enrolls(&data, &ops_key), Err(StoreError::NoInvite), "a new invitation replaced the service's first");
    assert_eq!(enrolls(&data, &ops_key_2), Ok(("ops".to_string(), 3)));
    {
        let (installation, _) = server_install::open(&data, wall_ms()).unwrap();
        assert_eq!(installation.accounts.service("billing").map(|account| account.removed), Some(true));
        assert_eq!(installation.accounts.service("ops").map(|account| account.removed), Some(false));
    }

    // And with the server stopped again.
    assert!(succeeded(&server(&["service-revoke", d, "billing", "1"])).contains("was already revoked."));
    refused(&server(&["service-revoke", d, "ops", "1"]), "has no device with that number");
    assert!(succeeded(&server(&["service-remove", d, "ops"])).contains("Service ops removed."));
    refused(&server(&["service-remove", d, "ops"]), "there is no service named ops");
    assert_eq!(enrolls(&data, &ops_key_2), Err(StoreError::NoInvite), "a removed service's invitation is withdrawn");

    // Where people sign in through the organization, their links say so. A service never signs in, so its link does not.
    fs::write(data.join("identity.toml"), IDENTITY).unwrap();
    succeeded(&server(&["invite", d, "person@example.org", "--invitation-file", path(&file("person.txt"))]));
    assert!(fs::read_to_string(file("person.txt")).unwrap().contains("signin=org"));
    succeeded(&server(&["service", d, "late", "--invitation-file", path(&file("late.txt"))]));
    assert_eq!(enrolls(&data, &invitation_key(&file("late.txt"), "service:late")), Ok(("late".to_string(), 3)));
}
