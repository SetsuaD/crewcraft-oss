//! T491: the chat server's health check knows whether people can join calls. The check that `media.toml` describes asks
//! a real media server (its control listener and its serving loop) over mutual TLS. It passes only when that server
//! would take this chat server's credentials, and it says in time that a certificate of the connection ends.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft_media::{config, intake, serve};
use crewcraft_media_auth::Issuer;
use crewcraft_media_server::control::{ControlListener, tls_config};
use crewcraft_server::media_link;
use rcgen::{BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, date_time_ymd};

const MEDIA: &str = "media.example.org";
const DAY_MS: u64 = 86_400_000;
/// 2100-01-01, when the test's certificates end unless it says otherwise.
const CENTURY_MS: u64 = 4_102_444_800_000;

fn now_ms() -> u64 {
    u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pem(label: &str, der: &[u8]) -> String {
    use base64::Engine;
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    let lines: Vec<&str> = text.as_bytes().chunks(64).map(|line| std::str::from_utf8(line).unwrap()).collect();
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n"))
}

/// Both servers' files: `chat` and `media` in a directory of their own, removed when dropped.
struct Files(PathBuf);

impl Files {
    /// Certificates from one new CA, the chat server's good until `mine` and the media server's until `theirs` (years).
    fn new(mine: i32, theirs: i32) -> Files {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let files = Files(std::env::temp_dir().join(format!("crewcraft-t491-{}-{nanos}", std::process::id())));
        std::fs::create_dir_all(files.0.join("chat")).unwrap();
        std::fs::create_dir_all(files.0.join("media")).unwrap();
        files.certificates(mine, theirs);
        let media_key = Issuer::generate().unwrap();
        files.write("chat/media.key", &media_key);
        files.trust(&media_key);
        files.write(
            "media/media.toml",
            format!("[media]\nserver-name = \"{MEDIA}\"\nlisten = \"127.0.0.1:0\"\nchat-server-key = \"chat-server.key\"\n\n[control]\nlisten = \"127.0.0.1:0\"\ncertificate = \"media.pem\"\nkey = \"media-key.pem\"\nchat-server-ca = \"ca.pem\"\n").as_bytes(),
        );
        files
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn certificates(&self, mine: i32, theirs: i32) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, "Link CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let ca = pem("CERTIFICATE", params.self_signed(&key).unwrap().der());
        let issuer = rcgen::Issuer::new(params, key);
        self.write("chat/ca.pem", ca.as_bytes());
        self.write("media/ca.pem", ca.as_bytes());
        let chat = (vec![], ExtendedKeyUsagePurpose::ClientAuth, mine, "chat/link");
        let media = (vec![MEDIA.to_owned()], ExtendedKeyUsagePurpose::ServerAuth, theirs, "media/media");
        for (names, usage, year, file) in [chat, media] {
            let key = KeyPair::generate().unwrap();
            let mut params = CertificateParams::new(names).unwrap();
            params.extended_key_usages = vec![usage];
            params.not_after = date_time_ymd(year, 1, 1);
            self.write(&format!("{file}.pem"), pem("CERTIFICATE", params.signed_by(&key, &issuer).unwrap().der()).as_bytes());
            self.write(&format!("{file}-key.pem"), pem("PRIVATE KEY", &key.serialize_der()).as_bytes());
        }
    }

    /// The media server trusts this media key from its next start.
    fn trust(&self, media_key: &[u8]) {
        let public = Issuer::from_pkcs8(media_key).unwrap().public_key();
        self.write("media/chat-server.key", format!("{}\n", hex(&public)).as_bytes());
    }

    /// What the chat server's health check says at `now_ms` with the media server at `control`.
    fn check(&self, name: &str, control: SocketAddr, now_ms: u64) -> Result<(), String> {
        let settings = format!(
            "[media]\nserver-name = \"{name}\"\naddress = \"127.0.0.1:3478\"\ncontrol = \"{control}\"\nkey = \"media.key\"\nca-bundle = \"ca.pem\"\nclient-certificate = \"link.pem\"\nclient-key = \"link-key.pem\"\n"
        );
        self.write("chat/media.toml", settings.as_bytes());
        let (_, link) = media_link::load(&self.0.join("chat")).unwrap().unwrap();
        link.check().unwrap().run(now_ms)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A media server, running until it is dropped.
struct Media {
    control: SocketAddr,
    stop: Arc<AtomicBool>,
    threads: Option<(ControlListener, JoinHandle<()>)>,
}

impl Media {
    fn start(files: &Files) -> Media {
        let dir = files.0.join("media");
        let loaded = config::load(&dir.join("media.toml")).unwrap();
        let settings = loaded.settings.control.clone().unwrap();
        let (socket, server) = serve::bind(&loaded).unwrap();
        let (handle, mut requests) = intake::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let listener = ControlListener::start(settings.listen, tls_config(&dir, &settings).unwrap(), handle, stop.clone()).unwrap();
        let flag = stop.clone();
        let serving = std::thread::spawn(move || {
            let _ = serve::run(&socket, server, &mut requests, &flag);
        });
        Media { control: listener.local_addr(), stop, threads: Some((listener, serving)) }
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some((listener, serving)) = self.threads.take() {
            listener.join();
            let _ = serving.join();
        }
    }
}

#[test]
fn it_passes_while_the_media_server_would_let_people_in() {
    let files = Files::new(2100, 2100);
    let media = Media::start(&files);
    for _ in 0..3 {
        assert_eq!(files.check(MEDIA, media.control, now_ms()), Ok(()));
    }

    let control = media.control;
    drop(media);
    let gone = files.check(MEDIA, control, now_ms()).unwrap_err();
    assert!(gone.starts_with("cannot talk to the media server"), "{gone}");
}

#[test]
fn a_media_server_that_would_refuse_everyone_is_named_with_the_reason() {
    let files = Files::new(2100, 2100);
    let media = Media::start(&files);
    // Its clock and this one are far apart: every credential has expired when it arrives.
    let late = files.check(MEDIA, media.control, now_ms() - DAY_MS).unwrap_err();
    assert!(late.contains("refuses this server's credentials"), "{late}");
    // It is another media server than `media.toml` says.
    assert!(files.check("other.example.org", media.control, now_ms()).is_err());
    drop(media);

    // It trusts another chat server's media key.
    files.trust(&Issuer::generate().unwrap());
    let media = Media::start(&files);
    let refused = files.check(MEDIA, media.control, now_ms()).unwrap_err();
    assert!(refused.contains("chat-server-key"), "{refused}");

    // The certificates were made new on this side only.
    let other = Files::new(2100, 2100);
    for name in ["link.pem", "link-key.pem"] {
        std::fs::copy(other.0.join("chat").join(name), files.0.join("chat").join(name)).unwrap();
    }
    let unknown = files.check(MEDIA, media.control, now_ms()).unwrap_err();
    assert!(unknown.contains("may not accept this server's certificate"), "{unknown}");
}

#[test]
fn a_certificate_that_ends_soon_is_reported_while_calls_still_work() {
    let soon = CENTURY_MS - 3 * DAY_MS;
    for (mine, theirs, whose) in [(2100, 2200, "this server's certificate"), (2200, 2100, "the media server's certificate")] {
        let files = Files::new(mine, theirs);
        let media = Media::start(&files);
        assert_eq!(files.check(MEDIA, media.control, now_ms()), Ok(()));
        let said = files.check(MEDIA, media.control, soon).unwrap_err();
        assert!(said.starts_with("calls work, but ") && said.contains(whose) && said.contains("ends in 3 days"), "{said}");
    }

    // One that has ended is refused by the media server without a word; the check still says why.
    let files = Files::new(2020, 2100);
    let media = Media::start(&files);
    let said = files.check(MEDIA, media.control, now_ms()).unwrap_err();
    assert!(said.starts_with("this server's certificate for the media server has ended"), "{said}");
}

/// A media server that takes the connection and then says nothing is a failure too, not a check that never ends.
#[test]
fn a_silent_media_server_is_given_up_on() {
    let files = Files::new(2100, 2100);
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let started = Instant::now();
    assert!(files.check(MEDIA, silent.local_addr().unwrap(), now_ms()).is_err());
    assert!(started.elapsed() < Duration::from_secs(30));
}
