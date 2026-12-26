//! An enrolled device that outlives the process: a fresh P-256 key, enrollment against any server endpoint, and the
//! record (`StoredDevice`) that `device_store` writes to disk and reads back. Tasks T304 and T403.
//!
//! Owns: device key generation (in software, or inside a hardware key store through `hardware_key`), attaching the
//! issued chain to that exact key, and rebuilding a TLS client identity from a record. Called by the window (enroll
//! once, then load at each start) and by `worker`. Calls `server_endpoint` for the enrollment and sign-in connections.
//! The in-process lab device (`lab_device`, T229) is separate and still never exports its key.
//!
//! Renewal (task T242b): `StoredDevice::renewal_due` says when the certificate should be replaced,
//! `StoredDevice::renewal_request` signs a certificate request with the device's own key, and `StoredDevice::renewed`
//! is the record with the certificate the server answered with, after checking it is for that key. `renewal` uses them.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_enroll::EnrollmentCode;
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData};
use rustls::client::ResolvesClientCert;
use rustls::crypto::ring::sign::any_ecdsa_type;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::sign::{CertifiedKey, SigningKey, SingleCertAndKey};
use x509_parser::prelude::{FromDer, X509Certificate};
use zeroize::Zeroizing;

use crate::bootstrap_transport::BootstrapTransportError;
use crate::chat_session::ExternalStart;
use crate::enroll_client::{
    BrowserProblem, EnrollmentError, EnrollmentRequest, ExternalEnrollmentRequest, FirstTotpCode, ServiceEnrollmentRequest, TotpSetup,
};
use crate::external_flow::Redirect;
use crate::hardware_key::{HardwareKey, HardwareKeys, RequestSigner, TlsSigningKey, valid_alias};
use crate::lab_client::LabError;
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::{Credentials, SignedInSession};

/// Longest PKCS#8 device key a record may hold. A P-256 key is about 140 bytes.
pub const MAX_KEY_DER: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceError {
    /// The key or the certificate request could not be made.
    Generate,
    Bootstrap(BootstrapTransportError),
    Enrollment(EnrollmentError),
    /// The issued certificate does not belong to this device's key.
    KeyMismatch,
    /// A record's endpoint, chain or key is unusable.
    Invalid,
}

/// Where a device's private key is: in the record (software, the desktop default), or inside a hardware key store
/// that the record only names.
pub(crate) enum DeviceKey {
    Software(Zeroizing<Vec<u8>>),
    Hardware(Arc<dyn HardwareKey>),
}

impl DeviceKey {
    /// The same key again: a copy of a software key's bytes, or another handle on a hardware key.
    fn duplicate(&self) -> Self {
        match self {
            Self::Software(pkcs8) => Self::Software(pkcs8.clone()),
            Self::Hardware(key) => Self::Hardware(key.clone()),
        }
    }

    fn signing_key(&self) -> Option<Arc<dyn SigningKey>> {
        match self {
            Self::Software(pkcs8) => {
                if pkcs8.is_empty() || pkcs8.len() > MAX_KEY_DER {
                    return None;
                }
                load_key(pkcs8)
            }
            Self::Hardware(key) => {
                if !valid_alias(key.alias()) {
                    return None;
                }
                TlsSigningKey::new(key.clone()).ok().map(|key| Arc::new(key) as Arc<dyn SigningKey>)
            }
        }
    }
}

/// A fresh device key and its signed certificate request, before enrollment. Nothing is on disk yet; a hardware key
/// already exists in its key store and is deleted again if enrollment fails.
pub struct NewDevice {
    key: DeviceKey,
    signing_key: Arc<dyn SigningKey>,
    csr: Vec<u8>,
    spki: Vec<u8>,
    store: Option<Arc<dyn HardwareKeys>>,
}

impl fmt::Debug for NewDevice {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("NewDevice { .. }")
    }
}

impl NewDevice {
    /// A software key, kept in the record (sealed by the device store on the desktop).
    pub fn generate() -> Result<Self, DeviceError> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|_| DeviceError::Generate)?;
        let csr = CertificateParams::default().serialize_request(&key).map_err(|_| DeviceError::Generate)?;
        let key_pkcs8 = Zeroizing::new(key.serialize_der());
        let signing_key = load_key(&key_pkcs8).ok_or(DeviceError::Generate)?;
        Ok(Self { key: DeviceKey::Software(key_pkcs8), signing_key, csr: csr.der().to_vec(), spki: key.subject_public_key_info(), store: None })
    }

    /// A key generated inside `store` under `alias`. The certificate request is signed there, and the private key
    /// never reaches this process.
    pub fn generate_in(store: Arc<dyn HardwareKeys>, alias: &str) -> Result<Self, DeviceError> {
        if !valid_alias(alias) {
            return Err(DeviceError::Generate);
        }
        let key = store.generate(alias).map_err(|_| DeviceError::Generate)?;
        let made = (|| {
            let request = RequestSigner::new(key.clone()).map_err(|_| DeviceError::Generate)?;
            let csr = CertificateParams::default().serialize_request(&request).map_err(|_| DeviceError::Generate)?;
            let signing_key: Arc<dyn SigningKey> = Arc::new(TlsSigningKey::new(key.clone()).map_err(|_| DeviceError::Generate)?);
            Ok((csr.der().to_vec(), signing_key))
        })();
        match made {
            Ok((csr, signing_key)) => {
                let spki = key.public_key().to_vec();
                Ok(Self { key: DeviceKey::Hardware(key), signing_key, csr, spki, store: Some(store) })
            }
            Err(error) => {
                let _ = store.delete(alias);
                Err(error)
            }
        }
    }

    /// As `enroll`, through the server's identity provider instead of a password and an authenticator (task T611i).
    /// `browse` runs the browser part for the server's start before the cutoff it is given.
    pub fn enroll_external(
        self,
        endpoint: &ServerEndpoint,
        code: &EnrollmentCode,
        confirmation_window: Duration,
        device_name: &str,
        browse: impl FnOnce(&ExternalStart, Instant) -> Result<Redirect, BrowserProblem>,
    ) -> Result<StoredDevice, DeviceError> {
        let Self { key, signing_key, csr, spki, store } = self;
        let enrolled = (|| {
            let connection = endpoint.open_bootstrap_external(code, confirmation_window).map_err(DeviceError::Bootstrap)?;
            let request = ExternalEnrollmentRequest { device_name, csr: &csr, expected_spki: &spki };
            let chain = connection.enroll_external(request, browse).map_err(DeviceError::Enrollment)?;
            let identity = CertifiedKey::new(vec![chain.leaf.clone(), chain.issuer.clone()], signing_key);
            identity.keys_match().map_err(|_| DeviceError::KeyMismatch)?;
            Ok((chain.leaf.to_vec(), chain.issuer.to_vec()))
        })();
        match enrolled {
            Ok((leaf, issuer)) => Ok(StoredDevice { endpoint: endpoint.clone(), leaf, issuer, key }),
            Err(error) => {
                if let (DeviceKey::Hardware(key), Some(store)) = (&key, &store) {
                    let _ = store.delete(key.alias());
                }
                Err(error)
            }
        }
    }

    /// As `enroll`, for a device of a service account (task T620d): the invitation code is a service's, and there is
    /// no password, authenticator or browser.
    pub fn enroll_service(
        self,
        endpoint: &ServerEndpoint,
        code: &EnrollmentCode,
        window: Duration,
        device_name: &str,
    ) -> Result<StoredDevice, DeviceError> {
        let Self { key, signing_key, csr, spki, store } = self;
        let enrolled = (|| {
            let connection = endpoint.open_bootstrap(code, window).map_err(DeviceError::Bootstrap)?;
            let request = ServiceEnrollmentRequest { device_name, csr: &csr, expected_spki: &spki };
            let chain = connection.enroll_service(request).map_err(DeviceError::Enrollment)?;
            let identity = CertifiedKey::new(vec![chain.leaf.clone(), chain.issuer.clone()], signing_key);
            identity.keys_match().map_err(|_| DeviceError::KeyMismatch)?;
            Ok((chain.leaf.to_vec(), chain.issuer.to_vec()))
        })();
        match enrolled {
            Ok((leaf, issuer)) => Ok(StoredDevice { endpoint: endpoint.clone(), leaf, issuer, key }),
            Err(error) => {
                if let (DeviceKey::Hardware(key), Some(store)) = (&key, &store) {
                    let _ = store.delete(key.alias());
                }
                Err(error)
            }
        }
    }

    /// Enroll at `endpoint` with an invitation code and return the record to save. `prompt` shows the authenticator
    /// setup and returns the first code before the deadline it is given (see `BootstrapConnection::enroll`).
    pub fn enroll(
        self,
        endpoint: &ServerEndpoint,
        code: &EnrollmentCode,
        confirmation_window: Duration,
        device_name: &str,
        password: &str,
        prompt: impl FnOnce(TotpSetup<'_>, Instant) -> Option<FirstTotpCode>,
    ) -> Result<StoredDevice, DeviceError> {
        let Self { key, signing_key, csr, spki, store } = self;
        let enrolled = (|| {
            let connection = endpoint.open_bootstrap(code, confirmation_window).map_err(DeviceError::Bootstrap)?;
            let request = EnrollmentRequest { device_name, csr: &csr, password, expected_spki: &spki };
            let chain = connection.enroll(request, prompt).map_err(DeviceError::Enrollment)?;
            let identity = CertifiedKey::new(vec![chain.leaf.clone(), chain.issuer.clone()], signing_key);
            identity.keys_match().map_err(|_| DeviceError::KeyMismatch)?;
            Ok((chain.leaf.to_vec(), chain.issuer.to_vec()))
        })();
        match enrolled {
            Ok((leaf, issuer)) => Ok(StoredDevice { endpoint: endpoint.clone(), leaf, issuer, key }),
            Err(error) => {
                // A key nobody can use any more: remove it from the key store rather than leave it behind.
                if let (DeviceKey::Hardware(key), Some(store)) = (&key, &store) {
                    let _ = store.delete(key.alias());
                }
                Err(error)
            }
        }
    }
}

/// Everything needed to reconnect as an enrolled device: the server endpoint (address, name, pinned root), the
/// device certificate and its issuer, and the device's private key or, for a hardware key, the key store's handle on
/// it. `Debug` shows only the endpoint; there is no `Display`, and software key bytes are wiped when the record is
/// dropped.
pub struct StoredDevice {
    endpoint: ServerEndpoint,
    leaf: Vec<u8>,
    issuer: Vec<u8>,
    key: DeviceKey,
}

impl fmt::Debug for StoredDevice {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.debug_struct("StoredDevice").field("endpoint", &self.endpoint).finish_non_exhaustive()
    }
}

impl StoredDevice {
    /// Rebuild a record and check that its parts fit together: a usable endpoint whose root matches its
    /// fingerprint, and a key that matches the device certificate.
    pub(crate) fn from_parts(endpoint: ServerEndpoint, leaf: Vec<u8>, issuer: Vec<u8>, key: DeviceKey) -> Result<Self, DeviceError> {
        let device = Self { endpoint, leaf, issuer, key };
        device.certified_key()?;
        Ok(device)
    }

    /// A device from its parts, with a software key in PKCS#8: for a device that was registered some other way than
    /// by `NewDevice::enroll` (tests register theirs with the server directly). Checked as a loaded record is.
    pub fn with_software_key(endpoint: ServerEndpoint, leaf: Vec<u8>, issuer: Vec<u8>, key_pkcs8: Vec<u8>) -> Result<Self, DeviceError> {
        Self::from_parts(endpoint, leaf, issuer, DeviceKey::Software(Zeroizing::new(key_pkcs8)))
    }

    pub fn endpoint(&self) -> &ServerEndpoint {
        &self.endpoint
    }

    /// The moment, in Unix seconds, from which this device's certificate should be replaced: when a third of its life
    /// is left (task T242b). `None` for a certificate whose dates cannot be read.
    pub fn renewal_due(&self) -> Option<i64> {
        let (start, end) = self.dates()?;
        end.checked_sub(end.checked_sub(start)? / 3)
    }

    /// The moment, in Unix seconds, after which the server no longer lets this device in (task T242d). `None` as for
    /// `renewal_due`.
    pub fn runs_out(&self) -> Option<i64> {
        Some(self.dates()?.1)
    }

    /// The first and the last moment of this device's certificate, in Unix seconds.
    fn dates(&self) -> Option<(i64, i64)> {
        let (_, certificate) = X509Certificate::from_der(&self.leaf).ok()?;
        Some((certificate.validity().not_before.timestamp(), certificate.validity().not_after.timestamp()))
    }

    /// A certificate request signed with this device's own key, for `SignedInSession::renew_certificate` (task
    /// T242b). A hardware key signs it inside its key store.
    pub fn renewal_request(&self) -> Result<Vec<u8>, DeviceError> {
        let request = match &self.key {
            DeviceKey::Software(pkcs8) => {
                let key = KeyPair::from_pkcs8_der_and_sign_algo(&PrivatePkcs8KeyDer::from(pkcs8.as_slice()), &PKCS_ECDSA_P256_SHA256)
                    .map_err(|_| DeviceError::Invalid)?;
                CertificateParams::default().serialize_request(&key)
            }
            DeviceKey::Hardware(key) => {
                let signer = RequestSigner::new(key.clone()).map_err(|_| DeviceError::Invalid)?;
                CertificateParams::default().serialize_request(&signer)
            }
        };
        Ok(request.map_err(|_| DeviceError::Generate)?.der().to_vec())
    }

    /// This device with the certificate a renewal returned in place of the one it has (task T242b). `Invalid` when
    /// the certificate does not come from this server's root through `issuer`, `KeyMismatch` when it is not for this
    /// device's key: the record a device saves must be one the server will accept.
    pub fn renewed(&self, leaf: Vec<u8>, issuer: Vec<u8>) -> Result<Self, DeviceError> {
        let signed = {
            let parsed = (X509Certificate::from_der(&leaf), X509Certificate::from_der(&issuer), X509Certificate::from_der(self.endpoint.root_der()));
            let (Ok((_, leaf)), Ok((_, issuer)), Ok((_, root))) = parsed else {
                return Err(DeviceError::Invalid);
            };
            issuer.verify_signature(Some(root.public_key())).is_ok() && leaf.verify_signature(Some(issuer.public_key())).is_ok()
        };
        if !signed {
            return Err(DeviceError::Invalid);
        }
        Self::from_parts(self.endpoint.clone(), leaf, issuer, self.key.duplicate()).map_err(|_| DeviceError::KeyMismatch)
    }

    /// The device certificate, DER. Public: the server sees it in every handshake.
    pub fn certificate(&self) -> &[u8] {
        &self.leaf
    }

    pub(crate) fn issuer_certificate(&self) -> &[u8] {
        &self.issuer
    }

    /// The PKCS#8 private key, for a software key; `None` for a hardware key.
    pub(crate) fn key_pkcs8(&self) -> Option<&[u8]> {
        match &self.key {
            DeviceKey::Software(pkcs8) => Some(pkcs8),
            DeviceKey::Hardware(_) => None,
        }
    }

    /// The key store's alias for a hardware key; `None` for a software key.
    pub fn hardware_alias(&self) -> Option<&str> {
        match &self.key {
            DeviceKey::Software(_) => None,
            DeviceKey::Hardware(key) => Some(key.alias()),
        }
    }

    /// A TLS client identity for this device, for `ServerEndpoint::sign_in` or `worker::Worker::start`.
    pub fn identity(&self) -> Result<Arc<dyn ResolvesClientCert>, DeviceError> {
        Ok(Arc::new(SingleCertAndKey::from(self.certified_key()?)))
    }

    /// Connect to the recorded server as this device and sign in.
    pub fn sign_in(&self, credentials: &Credentials) -> Result<SignedInSession, LabError> {
        let identity = self.identity().map_err(|_| LabError::Device)?;
        self.endpoint.sign_in(identity, credentials)
    }

    fn certified_key(&self) -> Result<CertifiedKey, DeviceError> {
        let key = self.key.signing_key().ok_or(DeviceError::Invalid)?;
        let chain = vec![CertificateDer::from(self.leaf.clone()), CertificateDer::from(self.issuer.clone())];
        let identity = CertifiedKey::new(chain, key);
        identity.keys_match().map_err(|_| DeviceError::Invalid)?;
        Ok(identity)
    }
}

fn load_key(pkcs8: &[u8]) -> Option<Arc<dyn SigningKey>> {
    any_ecdsa_type(&PrivatePkcs8KeyDer::from(pkcs8).into()).ok()
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use crewcraft_enroll::server_trust::RootFingerprint;
    use crewcraft_pki::{Authority, Claims};

    use super::*;
    use crate::hardware_key::{MemoryKeys, new_alias};

    /// A device enrolled at a made-up authority with `new`'s key, then renewed there with the request the device
    /// itself makes: the device with its next certificate, and the certificate it had before.
    fn renewed_at_its_authority(new: NewDevice) -> Option<(StoredDevice, Vec<u8>)> {
        let now_ms = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()?;
        let root = Authority::create_root("Test Root", now_ms).ok()?;
        let mut issuing = root.create_issuing("Test Issuing", now_ms).ok()?;
        let endpoint = ServerEndpoint::new("localhost:4242", "localhost", RootFingerprint::from_der(root.certificate()), root.certificate()).ok()?;
        let claims = Claims { person: "reader@example.org", device_id: 1 };
        let first = issuing.issue_device(&new.csr, &claims, now_ms).ok()?;
        let device = StoredDevice::from_parts(endpoint, first.certificate.clone(), first.chain.get(1)?.clone(), new.key).ok()?;
        let next = issuing.issue_device(&device.renewal_request().ok()?, &claims, now_ms).ok()?;
        Some((device.renewed(next.certificate, next.chain.get(1)?.clone()).ok()?, first.certificate))
    }

    #[test]
    fn a_device_asks_for_its_next_certificate_with_the_key_it_has_wherever_that_key_lives() {
        let keys: Arc<dyn HardwareKeys> = Arc::new(MemoryKeys::new());
        for new in [NewDevice::generate(), NewDevice::generate_in(keys.clone(), &new_alias("default"))] {
            let renewed = new.ok().and_then(renewed_at_its_authority);
            assert!(renewed.is_some_and(|(device, first)| device.certificate() != first.as_slice() && device.identity().is_ok()));
        }
    }
}
