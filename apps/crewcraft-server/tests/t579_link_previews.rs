//! T579: what is behind the link in a message. The server reads the page, and only at the sites `previews.toml` lists; the app
//! asks and shows it, and the command line prints it. A page elsewhere, one that sends the reader elsewhere, and one that is
//! no page give nothing, and nobody waits for a slow one.
//! Real parts: the settings file, the network server with its data directory, sign-in, the client session and the app's
//! worker, and TLS to a site in this test with a CA of its own. Keys and certificates are made at run time.
//! Synthetic fixture provenance: CrewCraft's own T506 fixtures. This includes real Argon2, certificate issuance and network
//! setup, so the case may exceed one second (testing standard F5).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crewcraft::room_commands;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::link_cards::LinkCard;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::link_previews::{Looked, Preview};
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_MORE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::link_previews::{AGAIN_MS, FRESH_MS, LinkPreviews, PREVIEWS_FILE, load};
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t579-{}-{nonce}", std::process::id()));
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

fn start(state: LabInstallation, links: Option<LinkPreviews>, clock: &Arc<AtomicU64>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features: FEATURE_LIST_ROOMS | FEATURE_MORE, name: "links test".into() },
    };
    let clock = clock.clone();
    let server_clock = clock.clone();
    // The server's own certificate starts when it is bound, and clients check it by the real clock.
    let set = clock.swap(wall_ms(), Ordering::SeqCst);
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let server = match links {
        Some(links) => server.with_link_previews(links),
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

    /// Run the server, which looks behind links to `site`, if there is one.
    fn run(&self, site: Option<&Site>) -> Running {
        if let Some(site) = site {
            site.settings(&self.data(), "private-addresses = \"yes\"");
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

/// What a site gives out, by path: the status, the other headers, and the page.
type Pages = BTreeMap<String, (u16, String, Vec<u8>)>;

/// A web site, until the test ends: a TLS server that gives out `pages` and keeps what it was asked.
struct Site {
    port: u16,
    ca: Vec<u8>,
    pages: Arc<Mutex<Pages>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Site {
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
        let listener = TcpListener::bind(("localhost", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let site = Self { port, ca, pages: Arc::default(), asked: Arc::default() };
        let (pages, asked) = (site.pages.clone(), site.asked.clone());
        thread::spawn(move || {
            for tcp in listener.incoming() {
                let (config, pages, asked) = (config.clone(), pages.clone(), asked.clone());
                thread::spawn(move || {
                    let tcp = tcp.unwrap();
                    tcp.set_read_timeout(Some(WAIT)).unwrap();
                    let mut tls = StreamOwned::new(ServerConnection::new(config).unwrap(), tcp);
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        let mut chunk = [0u8; 4096];
                        let Some(read) = tls.read(&mut chunk).ok().filter(|read| *read > 0) else { return };
                        request.extend_from_slice(&chunk[..read]);
                    }
                    let request = String::from_utf8(request).unwrap();
                    let path = request.split(' ').nth(1).unwrap().to_owned();
                    asked.lock().unwrap().push(request);
                    let (status, headers, page) = pages.lock().unwrap().get(&path).cloned().unwrap_or((404, String::new(), Vec::new()));
                    let mut answer = format!("HTTP/1.1 {status} Answer\r\n{headers}\r\n").into_bytes();
                    answer.extend(page);
                    let _ = tls.write_all(&answer);
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                });
            }
        });
        site
    }

    fn page(&self, path: &str, status: u16, headers: &str, page: impl Into<Vec<u8>>) {
        self.pages.lock().unwrap().insert(path.into(), (status, headers.into(), page.into()));
    }

    /// An HTML page with this head.
    fn html(&self, path: &str, head: &str) {
        let page = format!("<!DOCTYPE html><html><head>{head}</head><body><title>not this</title></body></html>");
        self.page(path, 200, &format!("Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n", page.len()), page);
    }

    fn at(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.port)
    }

    /// How often the page at `path` was asked for.
    fn times(&self, path: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|request| request.starts_with(&format!("GET {path} "))).count()
    }

    fn certificate(&self) -> String {
        format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", STANDARD.encode(&self.ca))
    }

    /// List this site in the settings in `data`, with `more` settings.
    fn settings(&self, data: &std::path::Path, more: &str) {
        fs::write(data.join("ca.pem"), self.certificate()).unwrap();
        let text = format!("[previews]\nhosts = \"example.org, *.site.invalid, LocalHost:{}\"\nca-bundle = \"ca.pem\"\n{more}\n", self.port);
        fs::write(data.join(PREVIEWS_FILE), text).unwrap();
    }
}

fn found(title: &str, text: &str) -> Looked {
    Looked::Found(Preview { title: title.into(), text: text.into() })
}

/// What is behind `addresses`, once the server knows.
fn behind(links: &LinkPreviews, addresses: &[String], now_ms: u64) -> Vec<Looked> {
    let end = Instant::now() + WAIT;
    loop {
        let rows = links.look(ALICE, addresses, now_ms);
        if !rows.contains(&Looked::Waiting) {
            return rows;
        }
        assert!(Instant::now() < end, "{rows:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_message_shows_what_its_link_leads_to_and_the_site_hears_nothing_about_who_reads_it() {
    let (fixture, site) = (Fixture::new(), Site::new());
    site.html("/plan", "<title>Plan &amp; beds</title><meta name=description content='What grows where'>");
    let running = fixture.run(Some(&site));
    let mut alice = fixture.sign_in(&running);
    let elsewhere = alice.post(&fixture.room, "https://wiki.example.com/a").unwrap();
    let both = alice.post(&fixture.room, &format!("See https://wiki.example.com/a and [the plan]({}#beds)", site.at("/plan"))).unwrap();
    let said = room_commands::run(&mut alice, &fixture.room, &format!("links {both}")).unwrap().unwrap();
    assert!(said.contains("nothing to show") && said.contains("  Plan & beds\n  What grows where"), "{said}");
    let said = room_commands::run(&mut alice, &fixture.room, &format!("links {elsewhere}")).unwrap().unwrap();
    assert!(!said.contains("Plan"), "{said}");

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
    let cards = || match next(&|event| matches!(event, Event::LinkCards { .. })) {
        Event::LinkCards { room, cards } if room == fixture.room => cards,
        other => panic!("{other:?}"),
    };
    next(&|event| matches!(event, Event::SignedIn { .. }));
    assert!(worker.send(Command::Sync { room: fixture.room.clone() }));
    let plan = LinkCard { address: site.at("/plan#beds"), title: "Plan & beds".into(), text: "What grows where".into() };
    assert_eq!(cards(), [(both, plan.clone())]);

    // One that comes while the room is open, whose page takes the server a moment.
    site.html("/new", "<title>New</title>");
    let later = alice.post(&fixture.room, &site.at("/new")).unwrap();
    let new = LinkCard { address: site.at("/new"), title: "New".into(), text: String::new() };
    assert_eq!(cards(), [(both, plan), (later, new.clone())]);
    // A message without its link has no card any more.
    alice.edit(&fixture.room, both, "Never mind").unwrap();
    assert_eq!(cards(), [(later, new)]);

    let asked = site.asked.lock().unwrap().join("\n").to_lowercase();
    assert!(!asked.contains("alice") && !asked.contains("cookie") && !asked.contains("referer") && !asked.contains("#"), "{asked}");
    assert_eq!(site.times("/plan"), 1, "everybody is shown what was read once");
    drop((worker, alice));
    running.stop();
}

#[test]
fn a_server_without_the_file_offers_nothing() {
    let fixture = Fixture::new();
    let running = fixture.run(None);
    let mut alice = fixture.sign_in(&running);
    assert!(!alice.link_previews_offered());
    assert!(alice.link_previews(&["https://example.org/".into()]).is_err());
    let refused = room_commands::run(&mut alice, &fixture.room, "links 2").unwrap().unwrap_err();
    assert!(refused.contains("does not look behind links"), "{refused}");
    alice.post(&fixture.room, "still here").unwrap();
    drop(alice);
    running.stop();
}

#[test]
fn only_listed_sites_are_asked_also_when_a_page_sends_the_reader_on() {
    let (scratch, site, other) = (Scratch::new(), Site::new(), Site::new());
    site.settings(&scratch.0, "private-addresses = \"yes\"");
    // The other one is trusted too: only the list keeps the server from it.
    let trusted = [&site, &other].map(|site| site.certificate()).concat();
    fs::write(scratch.0.join("ca.pem"), trusted).unwrap();
    let links = load(&scratch.0).unwrap().unwrap();
    site.html("/here", "<title>Here</title>");
    let here = "Location: /here\r\nContent-Length: 0\r\n";
    site.page("/moved", 302, here, "");
    site.page("/far", 301, &format!("Location: {}\r\nContent-Length: 0\r\n", site.at("/moved")), "");
    site.page("/away", 302, &format!("Location: {}\r\nContent-Length: 0\r\n", other.at("/")), "");
    site.page("/plain", 302, "Location: http://localhost/here\r\nContent-Length: 0\r\n", "");
    site.page("/names", 302, &format!("Location: //localhost:{}/\r\nContent-Length: 0\r\n", other.port), "");
    site.page("/own", 302, &format!("Location: //localhost:{}/here\r\nContent-Length: 0\r\n", site.port), "");
    site.page("/round", 302, "Location: /round\r\nContent-Length: 0\r\n", "");
    other.html("/", "<title>Elsewhere</title>");
    let own = ["/moved", "/far", "/own", "/away", "/plain", "/names", "/round", "/none"].map(|path| site.at(path));
    let mut expected = vec![found("Here", ""); 3];
    expected.extend(vec![Looked::Nothing; 5]);
    assert_eq!(behind(&links, &own, 1), expected);
    assert!(site.times("/round") < 10, "it is not followed for ever");

    // What is not on the list, whatever it is made to look like, gives nothing at once, and hears nothing.
    let port = site.port;
    let not = [
        other.at("/"),
        "https://localhost/".into(),
        format!("http://localhost:{port}/here"),
        format!("https://a.localhost:{port}/here"),
        format!("https://localhost.example.com:{port}/here"),
        format!("https://localhost:{port}@localhost:{}/", other.port),
        format!("https://127.0.0.1:{port}/here"),
        "https://a.example.org/".into(),
        "https://site.invalid/".into(),
        "https://mysite.invalid/".into(),
        "https://example.org:8443/".into(),
        "nothing".into(),
    ];
    let asked = site.asked.lock().unwrap().len();
    assert_eq!(links.look(ALICE, &not, 1), vec![Looked::Nothing; not.len()]);
    assert_eq!((other.asked.lock().unwrap().len(), site.asked.lock().unwrap().len()), (0, asked));
    assert_eq!(links.look(ALICE, &["https://my.site.invalid/".into()], 1), [Looked::Waiting]);
}

#[test]
fn a_site_that_is_not_on_the_public_internet_is_asked_only_when_the_file_says_so() {
    let (scratch, site) = (Scratch::new(), Site::new());
    site.html("/", "<title>Inside</title>");
    for more in ["", "private-addresses = \"no\""] {
        site.settings(&scratch.0, more);
        let links = load(&scratch.0).unwrap().unwrap();
        assert_eq!(behind(&links, &[site.at("/")], 1), [Looked::Nothing]);
    }
    assert!(site.asked.lock().unwrap().is_empty());
    site.settings(&scratch.0, "private-addresses = \"yes\"");
    let links = load(&scratch.0).unwrap().unwrap();
    assert_eq!(behind(&links, &[site.at("/")], 1), [found("Inside", "")]);
}

#[test]
fn a_page_says_what_it_is_in_its_head() {
    let (scratch, site) = (Scratch::new(), Site::new());
    site.settings(&scratch.0, "private-addresses = \"yes\"");
    let links = load(&scratch.0).unwrap().unwrap();
    let mut expected = Vec::new();
    let heads = [
        // What it says for being shared comes first, and the first of each.
        (
            "<title>Long | Site</title><META CONTENT=\"Short\" Property='og:title'><meta property=og:title content=Second>\
             <meta name=description content=plain><meta property=og:description content=\"To\n  share\">",
            found("Short", "To share"),
        ),
        ("<!-- > <title>no</title> --><script>'<title>no</title>'</script><title>\n Yes &#8212; it&rsquo;s\n</title>", found("Yes — it’s", "")),
        ("<title>&lt;b&gt;bold&lt;/b&gt; \u{202e}back\u{0}</title>", found("<b>bold</b> back", "")),
        ("<title></title><meta name=description content='No title'>", Looked::Nothing),
        ("<meta = content = 'x' name =description / ><title/ x>Odd</title>", found("Odd", "x")),
    ];
    for (at, (head, row)) in heads.into_iter().enumerate() {
        site.html(&format!("/{at}"), head);
        expected.push(row);
    }
    let long = "é".repeat(900);
    site.html("/5", &format!("<title>{long}</title><meta name=description content='{long}'>"));
    expected.push(found(&format!("{}…", "é".repeat(199)), &format!("{}…", "é".repeat(299))));
    // Only the start of a long page is read, whichever way it comes, also when that ends within a character.
    let page = format!("<title>Long</title>{}", "é".repeat(300_000)).into_bytes();
    let html = "Content-Type: text/html\r\n";
    site.page("/6", 200, &format!("{html}Content-Length: {}\r\n", page.len()), page.clone());
    let chunked = [format!("{:x}\r\n", page.len()).as_bytes(), &page, b"\r\n0\r\n\r\n"].concat();
    site.page("/7", 200, &format!("{html}Transfer-Encoding: chunked\r\n"), chunked);
    site.page("/8", 200, html, page);
    expected.extend(vec![found("Long", ""); 3]);
    // What is no page, or not in UTF-8, or not there.
    site.page("/9", 200, "Content-Type: image/svg+xml\r\nContent-Length: 17\r\n", "<title>no</title>");
    site.page("/10", 200, "Content-Length: 17\r\n", "<title>no</title>");
    site.page("/11", 200, &format!("{html}Content-Length: 19\r\n"), &b"<title>no</title>\xe9e"[..]);
    site.page("/12", 500, &format!("{html}Content-Length: 17\r\n"), "<title>no</title>");
    // Or that ends before its title does.
    site.page("/13", 200, html, "<title>never closed");
    site.page("/14", 200, html, "<title/><meta property='og:title' content='never closed>");
    expected.extend(vec![Looked::Nothing; 6]);
    let addresses: Vec<String> = (0..expected.len()).map(|at| site.at(&format!("/{at}"))).collect();
    for (address, (row, expected)) in addresses.iter().zip(behind(&links, &addresses, 1).into_iter().zip(expected)) {
        assert_eq!(row, expected, "{address}");
    }
}

#[test]
fn a_page_is_read_again_after_a_day_and_one_that_failed_after_ten_minutes() {
    let (scratch, site) = (Scratch::new(), Site::new());
    site.settings(&scratch.0, "private-addresses = \"yes\"");
    let links = load(&scratch.0).unwrap().unwrap();
    site.html("/a", "<title>One</title>");
    let both = [site.at("/a"), site.at("/b")];
    assert_eq!(behind(&links, &both, 1), [found("One", ""), Looked::Nothing]);
    assert_eq!(behind(&links, &[site.at("/a#part")], 1), [found("One", "")], "a part of a page is that page");
    site.html("/a", "<title>Two</title>");
    site.html("/b", "<title>Now</title>");
    assert_eq!(behind(&links, &both, AGAIN_MS), [found("One", ""), Looked::Nothing]);
    assert_eq!(behind(&links, &both, AGAIN_MS + 1), [found("One", ""), found("Now", "")]);
    // What it said before is shown until it has been read again.
    assert_eq!(links.look(ALICE, &both[..1], FRESH_MS + 1), [found("One", "")]);
    let end = Instant::now() + WAIT;
    while links.look(ALICE, &both[..1], FRESH_MS + 1) != [found("Two", "")] {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!((site.times("/a"), site.times("/b")), (2, 2));
}

#[test]
fn a_slow_site_holds_nobody_up_and_one_person_does_not_take_all_the_places() {
    let scratch = Scratch::new();
    // It takes connections and never answers.
    let silent = TcpListener::bind(("localhost", 0)).unwrap();
    let port = silent.local_addr().unwrap().port();
    fs::write(scratch.0.join(PREVIEWS_FILE), format!("[previews]\nhosts = \"localhost:{port}, localhost:1\"\nprivate-addresses = \"yes\"\n"))
        .unwrap();
    let links = load(&scratch.0).unwrap().unwrap();
    let slow: Vec<String> = (0..200).map(|at| format!("https://localhost:{port}/{at}")).collect();
    let began = Instant::now();
    assert_eq!(links.look(ALICE, &slow, 1), vec![Looked::Waiting; slow.len()]);
    assert!(began.elapsed() < Duration::from_secs(2));
    // Nothing listens there, so it fails at once when its turn comes: behind Alice's fifty, not behind all of them.
    let quick = ["https://localhost:1/".to_owned()];
    assert_eq!(links.look("bo@example.org", &quick, 1), [Looked::Waiting]);
    drop(silent);
    let end = Instant::now() + 4 * WAIT;
    while links.look("bo@example.org", &quick, 1) != [Looked::Nothing] {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(links.look("bo@example.org", &slow[199..], 1), [Looked::Waiting], "Alice's last was never in line");
}

#[test]
fn a_settings_file_that_does_not_check_out_is_refused() {
    let scratch = Scratch::new();
    assert!(load(&scratch.0).unwrap().is_none());
    for (settings, says) in [
        ("hosts = \"\"", "hosts"),
        ("hosts = \"*\"", "hosts"),
        ("hosts = \"*.org\"", "hosts"),
        ("hosts = \"https://example.org\"", "hosts"),
        ("hosts = \"example.org/a\"", "hosts"),
        ("hosts = \"example.org:0\"", "hosts"),
        ("hosts = \"example.org,\"", "hosts"),
        ("private-addresses = \"yes\"", "hosts"),
        ("hosts = \"example.org\"\nprivate-addresses = \"maybe\"", "private-addresses"),
        ("hosts = \"example.org\"\nhost = \"example.com\"", "host"),
        ("hosts = \"example.org\"\nca-bundle = \"missing.pem\"", "missing.pem"),
    ] {
        fs::write(scratch.0.join(PREVIEWS_FILE), format!("[previews]\n{settings}\n")).unwrap();
        let why = load(&scratch.0).err().unwrap_or_else(|| panic!("{settings} was taken")).to_string();
        assert!(why.starts_with(PREVIEWS_FILE) && why.contains(says), "{settings}: {why}");
    }
}
