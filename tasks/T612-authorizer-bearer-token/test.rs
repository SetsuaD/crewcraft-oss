//! T612: `bearer-token-file` in `identity.toml`, from the settings file to the request an authorizer receives. The
//! authorizer is a TLS server in the test with its own CA; tokens, keys and certificates are made at run time or are
//! plainly fake, in a scratch directory.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crewcraft_authz::Answer;
use crewcraft_oidc::Identity;
use crewcraft_server::identity_config::{IDENTITY_FILE, load, parse};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::crypto::ring;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

const IDENTITY: &str = "[identity]\nsource = \"oidc\"\nissuer = \"https://id.example.org/\"\nclient-id = \"chat\"\n";
const TOKEN_FILE: &str = "authorizer.token";
/// Every kind of character RFC 6750 allows in a token.
const TOKEN: &str = "fixture-Token._~+/0123456789==";
const ALLOW: &str = r#"{"api":1,"decision":"allow","capabilities":["use"],"revision":7}"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("crewcraft-t612-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn settings(&self, authorizer: &str) {
        fs::write(self.0.join(IDENTITY_FILE), format!("{IDENTITY}[authorizer]\n{authorizer}")).unwrap();
    }

    fn token(&self, content: &[u8]) {
        let path = self.0.join(TOKEN_FILE);
        fs::write(&path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    /// Why loading failed.
    fn refusal(&self) -> String {
        match load(&self.0) {
            Ok(_) => panic!("the settings loaded"),
            Err(e) => e.to_string(),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An authorizer for one request: it gives `answer` and hands back the request. Its CA goes to `ca.pem` in `scratch`.
fn authorizer(scratch: &Scratch, status: &str, body: &str) -> (u16, mpsc::Receiver<String>) {
    let ca_key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, "test ca");
    let encoded = STANDARD.encode(params.self_signed(&ca_key).unwrap().der());
    fs::write(scratch.0.join("ca.pem"), format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----\n")).unwrap();
    let issuer = Issuer::new(params, ca_key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().signed_by(&key, &issuer).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())))
        .unwrap();
    let answer = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let listener = TcpListener::bind(("localhost", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut tls = StreamOwned::new(ServerConnection::new(Arc::new(config)).unwrap(), tcp);
        let mut request = Vec::new();
        while !is_whole(&request) {
            let mut chunk = [0u8; 4096];
            let n = tls.read(&mut chunk).unwrap();
            assert!(n > 0, "the request ended early");
            request.extend_from_slice(&chunk[..n]);
        }
        tx.send(String::from_utf8(request).unwrap()).unwrap();
        tls.write_all(answer.as_bytes()).unwrap();
        tls.conn.send_close_notify();
        let _ = tls.flush();
    });
    (port, rx)
}

/// Headers, then a complete JSON body.
fn is_whole(request: &[u8]) -> bool {
    let end = request.windows(4).position(|w| w == b"\r\n\r\n");
    end.is_some_and(|end| serde_json::from_slice::<serde_json::Value>(&request[end + 4..]).is_ok())
}

/// Load the settings in `scratch` and ask the authorizer they name about one person.
fn ask(scratch: &Scratch) -> Answer {
    let person = Identity {
        issuer: "https://id.example.org/".into(),
        subject: "ana".into(),
        email: Some("ana@example.org".into()),
        email_verified: true,
        name: None,
        amr: vec!["mfa".into()],
    };
    load(&scratch.0).unwrap().unwrap().authorizer().unwrap().ask(&person, "sign-in")
}

fn authorization_lines(request: &str) -> Vec<&str> {
    request.lines().filter(|line| line.to_ascii_lowercase().starts_with("authorization:")).collect()
}

#[test]
fn the_authorizer_receives_the_token_from_the_file() {
    let scratch = Scratch::new("sent");
    let (port, seen) = authorizer(&scratch, "200 OK", ALLOW);
    scratch.settings(&format!("url = \"https://localhost:{port}\"\nca-bundle = \"ca.pem\"\nbearer-token-file = \"{TOKEN_FILE}\"\n"));
    scratch.token(format!("{TOKEN}\n").as_bytes());
    assert!(matches!(ask(&scratch), Answer::Allow { revision: 7, .. }));
    let request = seen.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(request.starts_with("POST /v1/authorize HTTP/1.1\r\n"), "{request}");
    assert_eq!(authorization_lines(&request), [format!("Authorization: Bearer {TOKEN}")]);
}

#[test]
fn without_the_setting_no_token_is_sent() {
    let scratch = Scratch::new("unset");
    let (port, seen) = authorizer(&scratch, "200 OK", ALLOW);
    scratch.settings(&format!("url = \"https://localhost:{port}\"\nca-bundle = \"ca.pem\"\n"));
    scratch.token(TOKEN.as_bytes());
    assert!(matches!(ask(&scratch), Answer::Allow { .. }));
    assert!(authorization_lines(&seen.recv_timeout(Duration::from_secs(10)).unwrap()).is_empty());
}

#[test]
fn a_refused_token_is_no_answer_and_not_a_denial() {
    let scratch = Scratch::new("refused");
    let (port, seen) = authorizer(&scratch, "401 Unauthorized", r#"{"api":1,"decision":"deny","revision":9}"#);
    scratch.settings(&format!("url = \"https://localhost:{port}\"\nca-bundle = \"ca.pem\"\nbearer-token-file = \"{TOKEN_FILE}\"\n"));
    scratch.token(TOKEN.as_bytes());
    assert!(matches!(ask(&scratch), Answer::NoAnswer));
    assert_eq!(authorization_lines(&seen.recv_timeout(Duration::from_secs(10)).unwrap()).len(), 1);
}

#[test]
fn a_bad_token_file_stops_loading_and_is_never_shown() {
    let scratch = Scratch::new("bad");
    scratch.settings(&format!("url = \"https://authz.example.org\"\nbearer-token-file = \"{TOKEN_FILE}\"\n"));
    assert!(scratch.refusal().contains(TOKEN_FILE), "a missing file is named");

    let too_long = "fixture".repeat(1000);
    for content in [
        "",
        "\n",
        "==",
        "fixture token",
        "fixture\ttoken",
        " fixture",
        "fixture\nX-Injected: fixture",
        "fixture\r\nX-Injected: fixture\r\n",
        "fixture\n\n",
        "fix=ture",
        "fixture\u{e9}",
        &too_long,
    ] {
        scratch.token(content.as_bytes());
        let error = scratch.refusal();
        assert!(error.contains(TOKEN_FILE) && !error.contains("fixture"), "{content:?}: {error}");
    }
    for content in [TOKEN.to_owned(), format!("{TOKEN}\n"), format!("{TOKEN}\r\n")] {
        scratch.token(content.as_bytes());
        assert!(load(&scratch.0).is_ok(), "{content:?}");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(scratch.0.join(TOKEN_FILE), fs::Permissions::from_mode(0o640)).unwrap();
        assert!(scratch.refusal().contains("owner-only"));
    }
}

#[test]
fn the_token_file_is_a_plain_name_and_goes_with_mutual_tls() {
    let with = |extra: &str| format!("{IDENTITY}[authorizer]\nurl = \"https://authz.example.org\"\n{extra}");
    for name in ["../authorizer.token", "/run/authorizer.token", ".token", ""] {
        let error = parse(&with(&format!("bearer-token-file = \"{name}\"\n"))).unwrap_err().to_string();
        assert!(error.contains("bearer-token-file"), "{name:?}: {error}");
    }
    let both = "client-certificate = \"client.pem\"\nclient-key = \"client.key\"\nbearer-token-file = \"authorizer.token\"\n";
    let authorizer = parse(&with(both)).unwrap().authorizer.unwrap();
    assert!(authorizer.client_certificate.is_some());
    assert_eq!(authorizer.bearer_token_file.as_deref(), Some(TOKEN_FILE));
}
