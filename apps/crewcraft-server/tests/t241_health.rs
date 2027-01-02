//! T241: `crewcraft-server health` tells the truth about a running server. It passes only when the stores, the disk,
//! the listener and (when configured) the identity provider and the external authorizer all work now; each failure is
//! named, exits non-zero and leaves the others' results intact; and checking changes nothing in the stores. The
//! provider and the authorizer are one real HTTPS server in the test. Unix (the control socket).
#![allow(clippy::unwrap_used, clippy::panic)]
#![cfg(unix)]

mod port;

use std::cell::Cell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crewcraft_https::{Client, Roots};
use crewcraft_server::external_signin::{HEALTH_SUBJECT, HttpsProvider, Provider};
use crewcraft_server::health::{PROBE_FILE, check_listener};
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::account_journal::{AccountJournal, AppendError};
use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::seal::ServiceKey;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::crypto::ring;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConnection, StreamOwned};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        // Short: a Unix socket path has a small length limit.
        let path = std::env::temp_dir().join(format!("cc241{label}{}-{}", std::process::id(), wall_ms() % 1_000_000));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn install(dir: &Path, name: &str) -> (PathBuf, ServerConfig) {
    let data = dir.join(name);
    // The recorded listen address cannot be port zero.
    let port = port::free_port();
    let config = ServerConfig { name: ServerName::parse("chat.example.org").unwrap(), listen: format!("0.0.0.0:{port}").parse().unwrap() };
    drop(server_install::create(&data, &config, wall_ms()).unwrap());
    (data, config)
}

fn command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crewcraft-server"));
    command.args(args).stdin(Stdio::null());
    command
}

/// `serve`, running.
struct Serving(Child);

impl Serving {
    fn start(data: &Path) -> Self {
        let mut child = command(&["serve", data.to_str().unwrap()]).stdout(Stdio::piped()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let serving = Self(child);
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        while !lines.recv_timeout(WAIT).unwrap().starts_with("CrewCraft listening on") {}
        serving
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Run `health`. Its exit status must always agree with the `status` it prints.
fn health(data: &Path) -> (bool, Value) {
    let output = command(&["health", data.to_str().unwrap()]).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "one line of JSON: {text:?} {}", String::from_utf8_lossy(&output.stderr));
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(output.status.success(), report["status"] == "ok", "{report}");
    (output.status.success(), report["checks"].clone())
}

/// The names of the checks that are failing.
fn failing(checks: &Value) -> Vec<&str> {
    checks.as_object().unwrap().iter().filter(|(_, check)| check["state"] == "failing").map(|(name, _)| name.as_str()).collect()
}

#[test]
fn a_working_server_is_healthy_and_checking_it_changes_nothing() {
    let scratch = Scratch::new("ok");
    let (data, _) = install(&scratch.0, "d");
    let serving = Serving::start(&data);
    let stores = || (fs::read(data.join("accounts.journal")).unwrap(), fs::read(data.join("rooms.journal")).unwrap());
    let before = stores();
    // A file left by a server that stopped in the middle of a check does not matter.
    fs::write(data.join(PROBE_FILE), "torn").unwrap();
    for _ in 0..2 {
        let (ok, checks) = health(&data);
        assert!(ok, "{checks}");
        for name in ["accounts", "rooms", "disk", "listener"] {
            assert_eq!(checks[name]["state"], "ok", "{name}: {checks}");
        }
        for name in ["identity_provider", "authorizer", "media_server", "feedback", "guest_entrance"] {
            assert_eq!(checks[name]["state"], "not configured", "{name}: {checks}");
        }
    }
    assert!(!data.join(PROBE_FILE).exists());
    assert_eq!(stores(), before);

    // After a change the stores have grown, and are still as they should be.
    assert!(command(&["room", data.to_str().unwrap(), "ana@example.org", "General"]).output().unwrap().status.success());
    assert!(health(&data).0);

    drop(serving);
    let (ok, checks) = health(&data);
    assert!(!ok);
    assert_eq!(failing(&checks), ["listener", "server"], "{checks}");
}

#[test]
fn a_store_or_disk_that_fails_is_named() {
    let scratch = Scratch::new("bad");
    let (data, _) = install(&scratch.0, "d");
    assert!(command(&["room", data.to_str().unwrap(), "ana@example.org", "General"]).output().unwrap().status.success());
    let _serving = Serving::start(&data);

    // Something is in the way of the disk check's file.
    fs::create_dir(data.join(PROBE_FILE)).unwrap();
    assert_eq!(failing(&health(&data).1), ["disk"]);
    fs::remove_dir(data.join(PROBE_FILE)).unwrap();
    assert!(health(&data).0);

    // The rooms journal was cut short, and the accounts journal deleted, under the running server.
    let rooms = data.join("rooms.journal");
    let length = fs::metadata(&rooms).unwrap().len();
    fs::OpenOptions::new().write(true).open(&rooms).unwrap().set_len(length - 1).unwrap();
    assert_eq!(failing(&health(&data).1), ["rooms"]);
    // A copy of the accounts journal took its place: the same bytes, but not the file the server writes.
    let accounts = data.join("accounts.journal");
    fs::copy(&accounts, data.join("copy")).unwrap();
    fs::rename(data.join("copy"), &accounts).unwrap();
    assert_eq!(failing(&health(&data).1), ["accounts", "rooms"]);
    fs::remove_file(&accounts).unwrap();
    assert_eq!(failing(&health(&data).1), ["accounts", "rooms"]);

    // Settings that cannot be read are a failure in the report too.
    fs::remove_file(data.join("server.conf")).unwrap();
    assert_eq!(failing(&health(&data).1), ["accounts", "listener", "rooms"]);
}

/// The media server of `media.toml` is asked too (task T491; what it is asked is tested beside the media server).
#[test]
fn a_media_server_out_of_reach_is_named() {
    let scratch = Scratch::new("med");
    let (data, _) = install(&scratch.0, "d");
    let out = scratch.0.join("m");
    assert!(command(&["media-link-cert", data.to_str().unwrap(), "media.example.org", out.to_str().unwrap()]).output().unwrap().status.success());
    // Taken, so that nothing else can answer there, and closed to whoever connects.
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap();
    let control = nobody.local_addr().unwrap();
    thread::spawn(move || nobody.incoming().for_each(drop));
    fs::write(
        data.join("media.toml"),
        format!(
            "[media]\nserver-name = \"media.example.org\"\naddress = \"127.0.0.1:3478\"\ncontrol = \"{control}\"\nkey = \"media.key\"\nca-bundle = \"media-ca.pem\"\nclient-certificate = \"media-client.pem\"\nclient-key = \"media-client-key.pem\"\n"
        ),
    )
    .unwrap();
    let _serving = Serving::start(&data);
    let checks = health(&data).1;
    assert_eq!(failing(&checks), ["media_server"], "{checks}");
}

#[test]
fn a_service_for_feedback_out_of_reach_is_named() {
    let scratch = Scratch::new("fb");
    let (data, _) = install(&scratch.0, "d");
    // Taken, so that nothing else can answer there, and closed to whoever connects.
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = nobody.local_addr().unwrap();
    thread::spawn(move || nobody.incoming().for_each(drop));
    fs::write(data.join("feedback.toml"), format!("[feedback]\nurl = \"https://{service}/submit\"\n")).unwrap();
    let _serving = Serving::start(&data);
    let checks = health(&data).1;
    assert_eq!(failing(&checks), ["feedback"], "{checks}");
}

/// The real journal, whose disk can refuse a write.
struct FullDisk(AccountJournal, Rc<Cell<bool>>);

impl AppendLog for FullDisk {
    fn append(&mut self, record: &[u8]) -> Result<(), AppendError> {
        if self.1.get() { Err(AppendError::NotWritten(std::io::ErrorKind::StorageFull)) } else { self.0.append(record) }
    }
}

#[test]
fn the_account_store_says_when_its_last_write_failed() {
    let scratch = Scratch::new("acc");
    let path = scratch.0.join("accounts.journal");
    let key = || ServiceKey::from_bytes([3; 32]);
    drop(AccountStore::create(&path, key()).unwrap());
    let (journal, records) = AccountJournal::open(&path).unwrap();
    let full = Rc::new(Cell::new(false));
    let mut store = AccountStore::from_records(FullDisk(journal, full.clone()), key(), records).unwrap();
    let invite = |n: u8| Invite { email: "ana@example.org".into(), bootstrap_pub: [n; 32], expires_ms: 2_000 };
    assert!(store.writable());
    full.set(true);
    assert!(store.issue_invite(invite(1), 1_000).is_err());
    assert!(!store.writable() && store.healthy(), "devices are still admitted: the change can be retried");
    full.set(false);
    store.issue_invite(invite(1), 1_000).unwrap();
    assert!(store.writable());
}

#[test]
fn a_listener_clients_would_refuse_is_not_healthy() {
    let scratch = Scratch::new("tls");
    let (data, config) = install(&scratch.0, "d");
    let (other, _) = install(&scratch.0, "o");
    let _serving = Serving::start(&data);
    check_listener(&data, &config).unwrap();
    assert!(check_listener(&other, &config).is_err(), "a certificate from another root");
    let renamed = ServerConfig { name: ServerName::parse("other.example.org").unwrap(), listen: config.listen };
    assert!(check_listener(&data, &renamed).is_err(), "a certificate for another name");

    // Something else listens there and never speaks.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let elsewhere = ServerConfig { name: config.name.clone(), listen: silent.local_addr().unwrap() };
    let started = Instant::now();
    assert!(check_listener(&data, &elsewhere).is_err());
    assert!(started.elapsed() < WAIT);
}

/// What the test's provider and authorizer do.
#[derive(Clone, Copy, PartialEq)]
enum Upstream {
    Works,
    /// The provider's key set is empty.
    NoKeys,
    ProviderDown,
    /// Only the discovery document is gone; the keys are still served.
    DiscoveryDown,
    /// The provider has moved the page people sign in on, and changed its key without changing the key's id.
    Moved,
    /// The authorizer allows whoever it is asked about.
    AuthorizerAllows,
    /// The authorizer refuses this server's credentials.
    AuthorizerRefuses,
    /// Both take the request and never answer.
    Hangs,
}

struct Fake {
    mode: Arc<Mutex<Upstream>>,
    asked: Arc<Mutex<Vec<Value>>>,
    port: u16,
    ca_pem: String,
}

fn pem(der: &[u8]) -> String {
    let body = STANDARD.encode(der);
    let lines: Vec<&str> = body.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))
}

/// Read one HTTP request: its path and body.
fn request(tls: &mut StreamOwned<ServerConnection, TcpStream>) -> Option<(String, Vec<u8>)> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = tls.read(&mut chunk).ok().filter(|n| *n != 0)?;
        bytes.extend_from_slice(&chunk[..n]);
        let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
        let head = String::from_utf8_lossy(&bytes[..end]).to_string();
        let length = head.to_lowercase().lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()));
        if bytes.len() >= end + 4 + length.unwrap_or(0) {
            return Some((head.split(' ').nth(1)?.to_owned(), bytes[end + 4..].to_vec()));
        }
    }
}

impl Fake {
    fn start() -> Self {
        let ca_key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_pem = pem(params.self_signed(&ca_key).unwrap().der());
        let issuer = Issuer::new(params, ca_key);
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().signed_by(&key, &issuer).unwrap();
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())))
            .unwrap();
        let tls = Arc::new(tls);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mode = Arc::new(Mutex::new(Upstream::Works));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (modes, questions) = (mode.clone(), asked.clone());
        thread::spawn(move || {
            for tcp in listener.incoming().map_while(Result::ok) {
                let (tls, mode, questions) = (tls.clone(), *modes.lock().unwrap(), questions.clone());
                thread::spawn(move || {
                    let mut stream = StreamOwned::new(ServerConnection::new(tls).unwrap(), tcp);
                    let Some((path, body)) = request(&mut stream) else { return };
                    if mode == Upstream::Hangs {
                        thread::sleep(WAIT);
                        return;
                    }
                    let base = format!("https://localhost:{port}");
                    let (status, answer) = match path.as_str() {
                        "/v1/authorize" => {
                            questions.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
                            let status = if mode == Upstream::AuthorizerRefuses { 401 } else { 200 };
                            let decision = if mode == Upstream::AuthorizerAllows { "allow" } else { "deny" };
                            (status, json!({"api": 1, "decision": decision, "capabilities": [], "revision": 1}))
                        }
                        _ if mode == Upstream::ProviderDown => (503, json!({})),
                        "/.well-known/openid-configuration" if mode == Upstream::DiscoveryDown => (503, json!({})),
                        "/.well-known/openid-configuration" => (
                            200,
                            json!({
                                "issuer": base,
                                "authorization_endpoint": format!("{base}/{}", if mode == Upstream::Moved { "moved" } else { "authorize" }),
                                "token_endpoint": format!("{base}/token"),
                                "jwks_uri": format!("{base}/keys"),
                            }),
                        ),
                        "/keys" if mode == Upstream::NoKeys => (200, json!({"keys": []})),
                        "/keys" => (
                            200,
                            json!({"keys": [{"kty": "RSA", "kid": "k", "n": if mode == Upstream::Moved { "AQAD" } else { "AQAB" }, "e": "AQAB"}]}),
                        ),
                        _ => (404, json!({})),
                    };
                    let answer = answer.to_string();
                    let head = format!("HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", answer.len());
                    let _ = stream.write_all(format!("{head}{answer}").as_bytes());
                    stream.conn.send_close_notify();
                    let _ = stream.flush();
                });
            }
        });
        Self { mode, asked, port, ca_pem }
    }

    fn set(&self, mode: Upstream) {
        *self.mode.lock().unwrap() = mode;
    }
}

#[test]
fn sign_ins_use_the_endpoints_and_keys_the_check_found_good() {
    let fake = Fake::start();
    let base = format!("https://localhost:{}", fake.port);
    let client = Client::new(&Roots::Pem(fake.ca_pem.clone().into_bytes()), None).unwrap();
    let provider = HttpsProvider::new(client, &base, "chat");
    let first = provider.authorization_endpoint().unwrap();
    let key = provider.keys(false).unwrap();
    fake.set(Upstream::Moved);
    assert_eq!(provider.authorization_endpoint().unwrap(), first, "remembered between sign-ins");
    assert_eq!(provider.keys(false).unwrap(), key);
    provider.check().unwrap();
    assert_ne!(provider.authorization_endpoint().unwrap(), first);
    assert_ne!(provider.keys(false).unwrap(), key);
}

#[test]
fn the_identity_provider_and_the_authorizer_are_asked_each_time() {
    let scratch = Scratch::new("up");
    let (data, _) = install(&scratch.0, "d");
    let fake = Fake::start();
    let base = format!("https://localhost:{}", fake.port);
    fs::write(data.join("ca.pem"), &fake.ca_pem).unwrap();
    fs::write(
        data.join("identity.toml"),
        format!(
            "[identity]\nsource = \"oidc\"\nissuer = \"{base}\"\nclient-id = \"chat\"\nca-bundle = \"ca.pem\"\n\n[authorizer]\nurl = \"{base}\"\nca-bundle = \"ca.pem\"\n"
        ),
    )
    .unwrap();
    let _serving = Serving::start(&data);

    let (ok, checks) = health(&data);
    assert!(ok, "{checks}");
    assert_eq!(checks["identity_provider"]["state"], "ok");
    assert_eq!(checks["authorizer"]["state"], "ok", "a denial is an answer");
    let question = fake.asked.lock().unwrap().last().unwrap().clone();
    assert_eq!(question["identity"]["subject"], HEALTH_SUBJECT);
    assert_eq!(question["purpose"], "recheck");

    // The provider worked a moment ago; nothing remembered from then may hide that it does not now.
    for (mode, broken) in [
        (Upstream::ProviderDown, "identity_provider"),
        (Upstream::DiscoveryDown, "identity_provider"),
        (Upstream::NoKeys, "identity_provider"),
        (Upstream::AuthorizerRefuses, "authorizer"),
    ] {
        fake.set(mode);
        assert_eq!(failing(&health(&data).1), [broken]);
    }
    fake.set(Upstream::AuthorizerAllows);
    assert!(health(&data).0, "any decision is an answer");

    // Both hang: the report still arrives, and the control socket serves the next command.
    fake.set(Upstream::Hangs);
    assert_eq!(failing(&health(&data).1), ["authorizer", "identity_provider"]);
    assert!(command(&["room", data.to_str().unwrap(), "ana@example.org", "General"]).output().unwrap().status.success());

    // And once they are back, it says so.
    fake.set(Upstream::Works);
    let deadline = Instant::now() + 2 * WAIT;
    while !health(&data).0 {
        assert!(Instant::now() < deadline, "still unhealthy after the outage ended");
        thread::sleep(Duration::from_millis(500));
    }
}
