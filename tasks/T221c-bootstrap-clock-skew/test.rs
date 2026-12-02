//! Enrollment when the device's clock differs from the server's, through the real bootstrap handshake (task T221c).
//! The bootstrap certificate the device makes for itself starts 5 minutes before the moment it is made and ends 5
//! minutes after its 3-minute life, so the server admits it while the device clock is up to 5 minutes ahead of the
//! server's (or behind it). The server checks the certificate's validity against its own clock, during the handshake
//! (the verifier, through the TLS configuration's clock) and again in `admit`, so a device clock 10 minutes ahead is
//! refused.
//!
//! The device's clock is the real clock; the server's clock is simulated: its TLS configuration gets a clock offset
//! from the real one, `admit` is given the same time, and its certificates are issued at that time. Synthetic names
//! only (example.org), no real keys.

#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::bootstrap_transport::BootstrapEndpoint;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft_admission::{Admission, AdmitError, Admitted, Class, Refusal, admit, classify, server_config};
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::{Authority, CLOCK_SKEW_SECS, Claims, ServerIdentity};
use crewcraft_proto::bootstrap::{self, BootstrapRequest, BootstrapResponse};
use crewcraft_proto::frame;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, UnixTime};
use rustls::time_provider::TimeProvider;
use x509_parser::prelude::{FromDer, X509Certificate};

const NAME: &str = "localhost";
const IO: Duration = Duration::from_secs(5);
const PASSWORD: &str = "fixture password";
const MINUTE: i64 = 60;

#[derive(Debug)]
struct Invite([u8; 32]);

impl Admission for Invite {
    fn device_ok(&self, _: &[u8]) -> bool {
        false
    }

    fn bootstrap_key_live(&self, public_key: &[u8; 32]) -> bool {
        self.0 == *public_key
    }
}

/// The device's clock, Unix seconds.
fn device_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

/// The server's clock: the real clock plus `offset` seconds (negative: the server is behind the device).
fn server_secs(offset: i64) -> i64 {
    device_secs() + offset
}

fn server_ms(offset: i64) -> u64 {
    (SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64).checked_add_signed(offset * 1000).unwrap()
}

/// The server's clock for its TLS configuration, so the handshake's certificate check uses it too.
#[derive(Debug)]
struct ServerClock(i64);

impl TimeProvider for ServerClock {
    fn current_time(&self) -> Option<UnixTime> {
        let secs = u64::try_from(server_secs(self.0)).ok()?;
        Some(UnixTime::since_unix_epoch(Duration::from_secs(secs)))
    }
}

fn test_uri() -> String {
    crewcraft_totp::Totp::with_defaults(vec![7; 20]).unwrap().otpauth_uri("CrewCraft Lab", "pilot@example.org")
}

/// A freshly installed server whose clock is `offset` seconds from the device's.
struct Fixture {
    offset: i64,
    root: Vec<u8>,
    server: ServerIdentity,
    issuer: Authority,
    code: EnrollmentCode,
}

impl Fixture {
    fn new(offset: i64) -> Self {
        let root = Authority::create_root("Test Root", server_ms(offset)).unwrap();
        let issuer = root.create_issuing("Test Issuer", server_ms(offset)).unwrap();
        let server = issuer.server_certificate(NAME, server_ms(offset)).unwrap();
        let code = EnrollmentCode::from_bytes([0xa1; 20]);
        Self { offset, root: root.certificate().to_vec(), server, issuer, code }
    }
}

/// Serve one bootstrap connection with the server's clock, and hand what `admit` decided to `script`.
fn serve<T: Send + 'static>(
    fixture_root: &[u8],
    server: ServerIdentity,
    offset: i64,
    expected: [u8; 32],
    script: impl FnOnce(Result<Admitted, AdmitError>) -> T + Send + 'static,
) -> (SocketAddr, JoinHandle<T>) {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(fixture_root)).unwrap();
    let admission = Arc::new(Invite(expected));
    let chain = server.chain.into_iter().map(CertificateDer::from).collect();
    let key = PrivatePkcs8KeyDer::from(server.key_pkcs8).into();
    let mut config = (*server_config((chain, key), roots, admission.clone()).unwrap()).clone();
    config.time_provider = Arc::new(ServerClock(offset));
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        script(admit(socket, config, IO, &*admission, server_secs(offset)))
    });
    (address, handle)
}

fn read_request(stream: &mut impl Read) -> (u32, BootstrapRequest) {
    let next = frame::read_frame(stream, frame::MAX_FRAME).unwrap().unwrap();
    bootstrap::decode_bootstrap_request(next.payload()).unwrap()
}

fn respond(stream: &mut impl Write, id: u32, reply: &BootstrapResponse) {
    let payload = bootstrap::encode_bootstrap_response(id, reply).unwrap();
    stream.write_all(&frame::encode(&payload).unwrap()).unwrap();
    stream.flush().unwrap();
}

/// A whole enrollment through the bootstrap handshake against a server whose clock is `offset` seconds from the
/// device's. Returns the bootstrap certificate the server was shown.
fn enroll_against(offset: i64) -> Vec<u8> {
    let mut fixture = Fixture::new(offset);
    let device = KeyPair::generate().unwrap();
    let csr = CertificateParams::default().serialize_request(&device).unwrap();
    let issued = fixture.issuer.issue_device(csr.der(), &Claims { person: "reader@example.org", device_id: 1 }, server_ms(offset)).unwrap();
    let expected_leaf = issued.certificate.clone();
    let issuer_certificate = fixture.issuer.certificate().to_vec();
    let expected = fixture.code.bootstrap_public_key();
    let (address, handle) = serve(&fixture.root, fixture.server, fixture.offset, expected, move |peer| {
        let mut peer = peer.unwrap();
        assert_eq!(peer.class, Class::Bootstrap(expected));
        peer.stream.sock.set_read_timeout(Some(IO)).unwrap();
        peer.stream.sock.set_write_timeout(Some(IO)).unwrap();
        let shown = peer.certificate().to_vec();
        let (id, request) = read_request(&mut peer.stream);
        assert!(matches!(request, BootstrapRequest::Redeem { password, .. } if password == PASSWORD));
        respond(&mut peer.stream, id, &BootstrapResponse::Setup { totp_uri: test_uri() });
        let (id, request) = read_request(&mut peer.stream);
        assert!(matches!(request, BootstrapRequest::ConfirmTotp { .. }));
        respond(&mut peer.stream, id, &BootstrapResponse::Activated { certificate: issued.certificate, issuer_certificate });
        shown
    });
    let root = &fixture.root;
    let endpoint = BootstrapEndpoint::new(&address.to_string(), NAME, RootFingerprint::from_der(root), root).unwrap();
    let connection = endpoint.open(&fixture.code, IO).unwrap();
    let spki = device.subject_public_key_info();
    let request = EnrollmentRequest { device_name: "Test Device", csr: csr.der(), password: PASSWORD, expected_spki: &spki };
    let chain = connection.enroll(request, |_, _| FirstTotpCode::parse("287082".into())).unwrap();
    assert_eq!(chain.leaf.as_ref(), expected_leaf);
    handle.join().unwrap()
}

#[test]
fn enrollment_succeeds_when_the_device_clock_is_30_seconds_ahead_of_the_server() {
    enroll_against(-30);
}

#[test]
fn enrollment_succeeds_when_the_device_clock_is_4_minutes_ahead_of_or_behind_the_server() {
    enroll_against(-4 * MINUTE);
    enroll_against(4 * MINUTE);
}

#[test]
fn a_device_clock_10_minutes_ahead_is_refused_by_the_server() {
    let offset = -10 * MINUTE;
    let fixture = Fixture::new(offset);
    let expected = fixture.code.bootstrap_public_key();
    let (address, handle) = serve(&fixture.root, fixture.server, offset, expected, |peer| {
        assert!(matches!(peer, Err(AdmitError::Tls(_) | AdmitError::Refused(Refusal::NotValidNow))), "{peer:?}");
    });
    let root = &fixture.root;
    let endpoint = BootstrapEndpoint::new(&address.to_string(), NAME, RootFingerprint::from_der(root), root).unwrap();
    // The device may see the refusal at the handshake or at its first read; either way nothing enrolls.
    let enrolled = endpoint.open(&fixture.code, IO).is_ok_and(|connection| {
        let request = EnrollmentRequest { device_name: "Test Device", csr: b"fixture", password: PASSWORD, expected_spki: b"fixture" };
        connection.enroll(request, |_, _| FirstTotpCode::parse("287082".into())).is_ok()
    });
    assert!(!enrolled);
    handle.join().unwrap();
}

#[test]
fn the_bootstrap_certificate_covers_five_minutes_either_side_and_the_server_checks_it() {
    let before = device_secs();
    let shown = enroll_against(0);
    let after = device_secs();
    let (rest, certificate) = X509Certificate::from_der(&shown).unwrap();
    assert!(rest.is_empty());
    let (start, end) = (certificate.validity().not_before.timestamp(), certificate.validity().not_after.timestamp());

    // The same 5-minute margin as the server's own certificates, on both sides of a 3-minute life.
    assert_eq!(CLOCK_SKEW_SECS, 5 * MINUTE);
    let made = start + CLOCK_SKEW_SECS;
    assert!((before..=after).contains(&made), "made at {made}, expected between {before} and {after}");
    assert_eq!(end, made + 3 * MINUTE + CLOCK_SKEW_SECS);

    // The server's admission check, at the server's time: device 4 minutes ahead or behind passes, 10 minutes does not.
    let invite = Invite(EnrollmentCode::from_bytes([0xa1; 20]).bootstrap_public_key());
    assert!(matches!(classify(&shown, made - 4 * MINUTE, &invite), Ok(Class::Bootstrap(_))));
    assert!(matches!(classify(&shown, made + 4 * MINUTE, &invite), Ok(Class::Bootstrap(_))));
    assert_eq!(classify(&shown, made - 10 * MINUTE, &invite), Err(Refusal::NotValidNow));
    assert_eq!(classify(&shown, made + 3 * MINUTE + 10 * MINUTE, &invite), Err(Refusal::NotValidNow));
}
