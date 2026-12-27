//! T620h: a service account's device gets its next certificate. Against the network server with its issuing
//! authority, TLS and the service's own store folder: a command run in the certificate's last third gets the next one
//! when its own work is done, saves it in place of the old one and goes on with it at the next connection, after
//! which the server admits the old one no more; a certificate that is not due asks for nothing; a lost answer locks
//! the host out of nothing and the next day's command gets a certificate again; a server that renews nothing leaves
//! the command's own work done. Against a scripted server: the client takes only the certificate that answers its
//! own request.
//! Synthetic fixture provenance: CrewCraft's own T242 fixture, here for a service: each device is registered with the
//! account store's service enrollment and a certificate from the server's own authority, dated back, because TLS
//! checks certificate dates by the real clock, so a device can only be "61 days old" if its certificate says so.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::device::StoredDevice;
use crewcraft::device_store::DeviceStore;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::service_cli::{self, Certificate, NotRenewed, PROFILE};
use crewcraft::service_link::{LinkError, ServiceLink};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::frame;
use crewcraft_proto::handshake::{Reply, ServerSide, encode_reply};
use crewcraft_proto::renewal::{Renewed, encode_renewed};
use crewcraft_proto::request::{FEATURE_RENEWAL, Response, encode_response};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::account_store::ServiceEnrollment;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use rcgen::{CertificateParams, KeyPair};

const WAIT: Duration = Duration::from_secs(10);
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const OWNER: &str = "owner@example.org";
const SERVICE: &str = "service:billing";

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
        let path = std::env::temp_dir().join(format!("cc620h-{}-{nonce}", std::process::id()));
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
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Running {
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

fn start(state: LabInstallation, clock: &Arc<AtomicU64>, features: u32) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "renewal test".into() },
    };
    let clock = clock.clone();
    let server_clock = clock.clone();
    // The server's own certificate starts when it is bound, and clients check it by the real clock.
    let set = clock.swap(wall_ms(), Ordering::SeqCst);
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let address = server.local_addr().unwrap();
    clock.store(set, Ordering::SeqCst);
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::new() };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
    Running { address, stop, thread: Some(thread) }
}

/// A running server with the service `billing` in the room `invoices`, and two hosts enrolled for it: the first 61
/// days ago, so two thirds of its certificate's 90 days are over, the second two days ago.
struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    clock: Arc<AtomicU64>,
    /// Each host's key, the certificate it was enrolled with, and its issuer's.
    hosts: Vec<(KeyPair, Vec<u8>, Vec<u8>)>,
}

impl Fixture {
    /// `behind_ms` is how far the server's clock starts behind the real one.
    fn new(features: u32, behind_ms: u64) -> (Self, Running) {
        let directory = Scratch::new();
        let installed_at = wall_ms() - 61 * DAY_MS;
        let state = LabInstallation::initialize(&directory.0.join("server"), installed_at).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let LabInstallation { ownership, issuer, mut accounts, mut rooms } = state;
        let (root_der, mut authority) = issuer.into_parts();
        accounts.create_service("billing", installed_at).unwrap();
        let mut hosts = Vec::new();
        for (invitation, enrolled_at) in [([1; 32], installed_at), ([2; 32], installed_at + 59 * DAY_MS)] {
            accounts
                .issue_invite(Invite { email: SERVICE.into(), bootstrap_pub: invitation, expires_ms: enrolled_at + 600_000 }, enrolled_at)
                .unwrap();
            let (_, device_id) = accounts.preview_service(&invitation, enrolled_at).unwrap();
            let key = KeyPair::generate().unwrap();
            let request = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
            let mut issued = authority.issue_device(request.der(), &Claims { person: SERVICE, device_id }, enrolled_at).unwrap();
            let enrollment = ServiceEnrollment {
                bootstrap_pub: invitation,
                device_name: "host",
                certificate: &issued.certificate,
                spki_sha256: issued.key_id,
                expected_device_id: Some(device_id),
            };
            accounts.enroll_service(enrollment, enrolled_at).unwrap();
            hosts.push((key, issued.certificate, issued.chain.swap_remove(1)));
        }
        let room = rooms.create_room(OWNER, "Invoices").unwrap();
        rooms.add_member(&room, OWNER, SERVICE, Role::Member).unwrap();
        drop((authority, accounts, rooms, ownership));
        let clock = Arc::new(AtomicU64::new(wall_ms() - behind_ms));
        let fixture = Self { directory, fingerprint, root_der, clock, hosts };
        let running = fixture.restart(features);
        (fixture, running)
    }

    fn restart(&self, features: u32) -> Running {
        let state = LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap();
        start(state, &self.clock, features)
    }

    /// A store folder `name` holding `host`'s record with the certificate `leaf`, as `crewcraft service enroll` saves it.
    fn store(&self, running: &Running, host: usize, leaf: &[u8], name: &str) -> PathBuf {
        let (key, _, issuer) = &self.hosts[host];
        let endpoint =
            ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap();
        let record = StoredDevice::with_software_key(endpoint, leaf.to_vec(), issuer.clone(), key.serialize_der()).unwrap();
        let folder = self.directory.0.join(name);
        DeviceStore::open(&folder).unwrap().save(PROFILE, &record).unwrap();
        folder
    }
}

/// The certificate saved in the store folder.
fn saved(folder: &Path) -> Vec<u8> {
    DeviceStore::open(folder).unwrap().load(PROFILE).unwrap().certificate().to_vec()
}

fn admitted(folder: &Path) -> bool {
    service_cli::check(folder, WAIT).is_ok()
}

#[test]
fn a_service_command_gets_the_hosts_next_certificate_saves_it_and_goes_on_with_it() {
    let (fixture, running) = Fixture::new(FEATURE_RENEWAL, 0);
    let first = fixture.hosts[0].1.clone();
    let (old, young) = (fixture.store(&running, 0, &first, "old"), fixture.store(&running, 1, &fixture.hosts[1].1, "young"));
    // A second folder with the same record: the host as it was before the command.
    let as_it_was = fixture.store(&running, 0, &first, "as-it-was");

    // Not in its last third: the command does its work and asks for nothing.
    assert_eq!(service_cli::check_keeping(&young, WAIT), Ok((SERVICE.to_owned(), Certificate::NotDue)));
    assert_eq!(saved(&young), fixture.hosts[1].1);

    // In its last third: the command's own work is done, and the next certificate is in the store.
    let (posted, certificate) = service_cli::post_keeping(&old, "invoices", "inv-1", "Invoice 1 is paid", WAIT).unwrap();
    assert!(!posted.found);
    let Certificate::Renewed { until } = certificate else { panic!("not renewed: {certificate:?}") };
    let next = saved(&old);
    assert_ne!(next, first);
    // It lasts longer than the one it replaces had left: more than the 29 days of a 90-day certificate at day 61.
    assert!(until > (wall_ms() + 30 * DAY_MS) / 1000);
    // Until the host uses the new one, the server admits the old one too: a lost answer locks nobody out.
    assert!(admitted(&as_it_was));

    // The next command connects with the saved certificate and asks for nothing: it is new.
    assert_eq!(
        service_cli::post_keeping(&old, "invoices", "inv-1", "Invoice 1 is paid", WAIT),
        Ok((service_cli::Posted { found: true, ..posted }, Certificate::NotDue))
    );
    assert_eq!(saved(&old), next);
    // From that connection on the old certificate is admitted no more, and the other host is not touched.
    assert!(!admitted(&as_it_was));
    assert!(admitted(&young));

    // All of it is on record: after a restart the server admits the new certificate and not the old one.
    running.stop();
    let running = fixture.restart(FEATURE_RENEWAL);
    let (again, before) = (fixture.store(&running, 0, &next, "again"), fixture.store(&running, 0, &first, "before"));
    assert!(admitted(&again));
    assert!(!admitted(&before));
}

#[test]
fn a_certificate_that_is_not_renewed_stays_and_the_command_still_does_its_work() {
    // The server's clock starts two days behind, so the test can let a day pass without waiting for one.
    let (fixture, running) = Fixture::new(FEATURE_RENEWAL, 2 * DAY_MS);
    let first = fixture.hosts[0].1.clone();
    let host = fixture.store(&running, 0, &first, "host");
    let post = |key: &str| service_cli::post_keeping(&host, "invoices", key, "an invoice", WAIT).unwrap();

    // The server issued a certificate, and the host lost the answer: its store has the old record again.
    assert!(matches!(service_cli::check_keeping(&host, WAIT), Ok((_, Certificate::Renewed { .. }))));
    let lost = saved(&host);
    fixture.store(&running, 0, &first, "host");
    // The old certificate still works. The server renews a device once a day, so it issues no second one yet; the
    // post is made all the same.
    let (posted, certificate) = post("inv-2");
    assert!(!posted.found);
    assert_eq!(certificate, Certificate::NotRenewed(NotRenewed::Link(LinkError::Refused(E_NOT_ALLOWED))));
    assert_eq!(saved(&host), first);

    // A day and more later the command gets a certificate again, another one than the one that was lost.
    fixture.clock.store(wall_ms(), Ordering::SeqCst);
    assert!(matches!(post("inv-3").1, Certificate::Renewed { .. }));
    let next = saved(&host);
    assert!(next != first && next != lost);
    assert!(admitted(&host));
    // The lost certificate was replaced by that one: the server does not admit it.
    assert!(!admitted(&fixture.store(&running, 0, &lost, "lost")));
    running.stop();

    // A server that renews nothing: the host connects, and its certificate is asked for at no moment. Eighty days
    // on, the certificate that was just saved will be in its last third.
    let running = fixture.restart(0);
    let host = fixture.store(&running, 0, &next, "moved");
    let mut link = service_cli::connect(&host, WAIT).unwrap();
    assert!(!link.renewal_offered());
    let now = i64::try_from(wall_ms() / 1000).unwrap();
    assert_eq!(service_cli::keep_certificate(&host, &mut link, now + 80 * 24 * 60 * 60), Certificate::NotRenewed(NotRenewed::NotOffered));
    assert_eq!(service_cli::keep_certificate(&host, &mut link, now), Certificate::NotDue);
    link.ping().unwrap();
    assert_eq!(saved(&host), next);

    // A server that answers with a certificate that is not this host's: it is not saved, and not called renewed.
    let welcome = encode_reply(&Reply::Welcome { version: 1, features: FEATURE_RENEWAL, server: "test".to_owned() }).unwrap();
    let another = Renewed { certificate: fixture.hosts[1].1.clone(), issuer_certificate: fixture.hosts[1].2.clone() };
    let answer = encode_response(1, &Response::Ok { cursor: 99 }).unwrap();
    let mut link = ServiceLink::open(scripted(&[welcome, answer, encode_renewed(1, &another).unwrap()])).unwrap();
    assert_eq!(service_cli::keep_certificate(&host, &mut link, now + 80 * 24 * 60 * 60), Certificate::NotRenewed(NotRenewed::NotKept));
    assert_eq!(saved(&host), next);
}

/// A server that sends what the test scripted.
struct Scripted(Cursor<Vec<u8>>);

impl Read for Scripted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for Scripted {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn scripted(frames: &[Vec<u8>]) -> Scripted {
    Scripted(Cursor::new(frames.iter().flat_map(|payload| frame::encode(payload).unwrap()).collect()))
}

#[test]
fn the_client_takes_only_the_certificate_that_answers_its_own_request() {
    let welcome = |features: u32| encode_reply(&Reply::Welcome { version: 1, features, server: "test".to_owned() }).unwrap();
    let ok = |id: u32, cursor: u64| encode_response(id, &Response::Ok { cursor }).unwrap();
    let renewed = Renewed { certificate: vec![7; 4096], issuer_certificate: vec![8; 4096] };
    let frame_for = |id: u32| encode_renewed(id, &renewed).unwrap();
    let refusal = encode_response(3, &Response::Error { code: E_NOT_ALLOWED, detail: "too soon".to_owned() }).unwrap();

    let script = [welcome(FEATURE_RENEWAL), ok(1, 99), frame_for(1), ok(2, 99), frame_for(9), refusal, ok(4, 99)];
    let mut link = ServiceLink::open(scripted(&script)).unwrap();
    assert!(link.renewal_offered());
    // Certificates as long as they may be are read.
    assert_eq!(link.renew(&[1]), Ok((renewed.clone(), 99)));
    // A certificate for a request this connection did not make.
    assert_eq!(link.renew(&[1]), Err(LinkError::Protocol));
    assert_eq!(link.renew(&[1]), Err(LinkError::Refused(E_NOT_ALLOWED)));
    // An answer, and then silence where the certificate should be.
    assert_eq!(link.renew(&[1]), Err(LinkError::Closed));
    // A request that is no request is not sent.
    assert_eq!(link.renew(&[]), Err(LinkError::Unsendable));

    assert!(!ServiceLink::open(scripted(&[welcome(0)])).unwrap().renewal_offered());
}
