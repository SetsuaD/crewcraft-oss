//! Enrollment when the device's clock is behind the server's (task T221b). The server starts every certificate it
//! issues five minutes before the moment of issue (`crewcraft_pki::CLOCK_SKEW_SECS`), so a device whose clock is a
//! little behind still accepts the server's certificate, the issuing authority and its own new device certificate. A
//! certificate that starts further in the device's future than that is still refused.
//!
//! The device's clock is the real clock (the enrollment client and the TLS verifier read it); the server's clock is
//! simulated by issuing at the real time plus an offset. Synthetic names only (example.org), no real keys.

#![allow(clippy::unwrap_used)]

use std::io::{self, Cursor, Read, Write};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{CertificateProblem, EnrollmentError, EnrollmentRequest, FirstTotpCode, enroll};
use crewcraft_pki::{Authority, CLOCK_SKEW_SECS, Claims, DEVICE_LIFETIME_SECS, Issued};
use crewcraft_proto::bootstrap::{self, BootstrapResponse};
use crewcraft_proto::frame;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::ring;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, RootCertStore};

const PASSWORD: &str = "synthetic test password";

/// A stream that replays the server's replies and swallows what the device sends.
struct Scripted(Cursor<Vec<u8>>);

impl Read for Scripted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Scripted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn script(responses: [(u32, BootstrapResponse); 2]) -> Scripted {
    let mut incoming = Vec::new();
    for (id, response) in responses {
        let payload = bootstrap::encode_bootstrap_response(id, &response).unwrap();
        incoming.extend(frame::encode(&payload).unwrap());
    }
    Scripted(Cursor::new(incoming))
}

/// The device's clock, in milliseconds.
fn device_now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn ahead(now_ms: u64, secs: i64) -> u64 {
    now_ms.checked_add_signed(secs * 1000).unwrap()
}

struct Device {
    key: KeyPair,
    csr: Vec<u8>,
}

impl Device {
    fn new() -> Self {
        let key = KeyPair::generate().unwrap();
        let csr = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap().der().to_vec();
        Self { key, csr }
    }

    /// Run the whole bootstrap exchange against a server that answers with `issued` from `issuer`.
    fn enroll(&self, root: &Authority, issuer: &Authority, issued: &Issued) -> Result<(), EnrollmentError> {
        let totp_uri = crewcraft_totp::Totp::with_defaults(vec![7; 20]).unwrap().otpauth_uri("CrewCraft Lab", "pilot@example.org");
        let activated = BootstrapResponse::Activated { certificate: issued.certificate.clone(), issuer_certificate: issuer.certificate().to_vec() };
        let stream = script([(1, BootstrapResponse::Setup { totp_uri }), (2, activated)]);
        let spki = self.key.subject_public_key_info();
        let request = EnrollmentRequest { device_name: "Test Device", csr: &self.csr, password: PASSWORD, expected_spki: &spki };
        let chain = enroll(stream, request, root.certificate(), |_| FirstTotpCode::parse("287082".into()))?;
        assert_eq!(chain.leaf.as_ref(), issued.certificate);
        assert_eq!(chain.issuer.as_ref(), issuer.certificate());
        Ok(())
    }
}

/// Check the server's TLS certificate as the device does before it enrolls (WebPKI under the pinned root), at the
/// device's own time.
fn check_server_certificate(root: &Authority, chain: &[Vec<u8>]) -> Result<(), rustls::Error> {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(root.certificate().to_vec())).unwrap();
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::new(ring::default_provider())).build().unwrap();
    let name = ServerName::try_from("server.example.org").unwrap();
    let issuers = [CertificateDer::from(chain[1].clone())];
    verifier.verify_server_cert(&CertificateDer::from(chain[0].clone()), &issuers, &name, &[], UnixTime::now()).map(|_| ())
}

fn is_not_valid_yet(error: &rustls::Error) -> bool {
    matches!(error, rustls::Error::InvalidCertificate(CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. }))
}

#[test]
fn enrollment_succeeds_when_the_device_clock_is_30_seconds_behind_a_freshly_installed_server() {
    // The server's clock is 30 s ahead of the device's. It is a fresh installation: the root, the issuing authority,
    // its TLS certificate and the device certificate are all made at the server's "now".
    let server_now_ms = ahead(device_now_ms(), 30);
    let root = Authority::create_root("Test Root", server_now_ms).unwrap();
    let mut issuer = root.create_issuing("Test Issuer", server_now_ms).unwrap();
    let server = issuer.server_certificate("server.example.org", server_now_ms).unwrap();
    let device = Device::new();
    let issued = issuer.issue_device(&device.csr, &Claims { person: "reader@example.org", device_id: 1 }, server_now_ms).unwrap();

    // The device certificate starts five minutes before the server issued it and ends 90 days after.
    let issued_at = i64::try_from(server_now_ms / 1000).unwrap();
    assert_eq!(CLOCK_SKEW_SECS, 300);
    assert_eq!((issued.not_before, issued.not_after), (issued_at - 300, issued_at + DEVICE_LIFETIME_SECS));

    // The device accepts the server's TLS certificate, then the whole enrollment.
    check_server_certificate(&root, &server.chain).unwrap();
    device.enroll(&root, &issuer, &issued).unwrap();
}

#[test]
fn enrollment_succeeds_within_the_allowance_and_is_refused_beyond_it() {
    let device_now = device_now_ms();
    let root = Authority::create_root("Test Root", device_now).unwrap();
    let mut issuer = root.create_issuing("Test Issuer", device_now).unwrap();

    // Four minutes ahead: inside the five-minute allowance.
    let device = Device::new();
    let within = ahead(device_now, 4 * 60);
    let issued = issuer.issue_device(&device.csr, &Claims { person: "reader@example.org", device_id: 2 }, within).unwrap();
    device.enroll(&root, &issuer, &issued).unwrap();
    check_server_certificate(&root, &issuer.server_certificate("server.example.org", within).unwrap().chain).unwrap();

    // Negative control: ten minutes ahead, so the certificates start five minutes in the device's future. The device
    // certificate is refused exactly as before this change, and so is the server's TLS certificate.
    let device = Device::new();
    let beyond = ahead(device_now, 10 * 60);
    let issued = issuer.issue_device(&device.csr, &Claims { person: "reader@example.org", device_id: 3 }, beyond).unwrap();
    assert!(issued.not_before > i64::try_from(device_now_ms() / 1000).unwrap() + 4 * 60);
    assert_eq!(
        device.enroll(&root, &issuer, &issued).unwrap_err(),
        EnrollmentError::ActivatedCertificateRejected(CertificateProblem::ClientAuthentication)
    );
    let error = check_server_certificate(&root, &issuer.server_certificate("server.example.org", beyond).unwrap().chain).unwrap_err();
    assert!(is_not_valid_yet(&error), "{error:?}");

    // An issuing authority made ten minutes ahead is refused too (the device checks its validity before the leaf's).
    let mut early_issuer = root.create_issuing("Test Issuer", beyond).unwrap();
    let device = Device::new();
    let issued = early_issuer.issue_device(&device.csr, &Claims { person: "reader@example.org", device_id: 4 }, device_now).unwrap();
    assert_eq!(
        device.enroll(&root, &early_issuer, &issued).unwrap_err(),
        EnrollmentError::ActivatedCertificateRejected(CertificateProblem::WrongIssuer)
    );
}
