//! A service account's side of enrollment (task T620d): `crewcraft service enroll`. A service is another program's
//! identity on a CrewCraft server; the server's owner makes it and hands over a one-time invitation
//! (`crewcraft-server service`).
//!
//! Owns: reading the invitation link out of the file the server wrote, the order of the steps (below), and the
//! sentence the operator reads when one fails. Called by `main`. Calls `server_endpoint` (the server's root, pinned
//! by the link's fingerprint), `device` (the key and the enrollment) and `device_store` (the record).
//!
//! The store is a NEW folder that holds one plain record, `service.device`: the server's address, name and root, the
//! device certificate and its issuer, and the private key, protected by file permissions (owner-only on Unix). A
//! service host has no person to unlock a key store.
//!
//! Order: the folder must not exist; the server's root is fetched and pinned; the key is made; the folder is made
//! (so a place that cannot be written fails before the one-time invitation is used); the device enrolls; the record
//! is saved. If enrollment fails the folder is removed again, so the command can be repeated as typed.

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crewcraft_enroll::InvitationLink;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::device::{DeviceError, NewDevice};
use crate::device_store::{DeviceStore, StoreError};
use crate::enroll_client::{EnrollmentError, ExchangeProblem};
use crate::lab_client::LabError;
use crate::server_endpoint::ServerEndpoint;

/// The one record's name in a service's store folder.
pub const PROFILE: &str = "service";
/// The most bytes read from an invitation file.
pub const MAX_INVITATION_BYTES: u64 = 8 * 1024;
const LINK_PREFIX: &str = "crewcraft://";
/// `crewcraft_bootstrap::ERR_BAD_REQUEST`: the server refused the device name or the certificate request.
const ERR_BAD_REQUEST: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceError {
    /// The invitation could not be read.
    Read(io::ErrorKind),
    /// The invitation has no `crewcraft://` line, or more than `MAX_INVITATION_BYTES`.
    NoLink,
    /// The `crewcraft://` line is not an invitation link.
    BadLink,
    /// The store folder exists already. Nothing was sent.
    StoreExists,
    /// The store folder could not be made. Nothing was sent.
    Store(StoreError),
    /// The server's root could not be fetched and pinned. The invitation was not used.
    Server(LabError),
    /// The enrollment failed; see `Display` for what that means for the invitation.
    Enroll(DeviceError),
    /// The device is enrolled on the server, but its record could not be written, so the key is lost.
    NotSaved(StoreError),
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(kind) => write!(f, "the invitation could not be read ({kind})"),
            Self::NoLink => f.write_str("the invitation has no crewcraft:// link in it"),
            Self::BadLink => f.write_str("the crewcraft:// link in the invitation is not an invitation link"),
            Self::StoreExists => f.write_str("the store folder exists already; name a new folder (nothing was sent to the server)"),
            Self::Store(error) => write!(f, "the store folder could not be made ({error:?}); nothing was sent to the server"),
            Self::Server(error) => {
                write!(f, "the server could not be reached and checked against the invitation ({error:?}); the invitation was not used")
            }
            Self::Enroll(DeviceError::Bootstrap(error)) => {
                write!(f, "the enrollment connection could not be opened ({error:?}); the invitation was not used")
            }
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmRefused(ERR_BAD_REQUEST))) => {
                f.write_str("the server refused the device name; the invitation was not used, so try again with another name")
            }
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmRefused(code))) => {
                write!(f, "the server could not enroll this device now (code {code}); nothing is enrolled here")
            }
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmationUnknown(ExchangeProblem::Io(io::ErrorKind::UnexpectedEof)))) => f
                .write_str(
                    "the server closed the connection without an answer. It does that when the invitation is used, replaced by a newer one, expired \
                 or withdrawn, and when it was made for a person: a service enrolls only with an invitation from crewcraft-server service or \
                 service-code. If it is none of these, the answer was lost: ask the server's owner whether service-devices lists a new device, \
                 and to revoke it, before trying again",
                ),
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmationUnknown(problem))) => write!(
                f,
                "the server's answer was lost ({problem:?}), so the device may be enrolled without a record here: ask the server's owner whether \
                 service-devices lists a new device, and to revoke it, before trying again"
            ),
            Self::Enroll(error) => write!(f, "the enrollment failed ({error:?}); nothing is enrolled here"),
            Self::NotSaved(error) => write!(
                f,
                "the device is enrolled, but its record could not be saved ({error:?}), so its key is lost: ask the server's owner to revoke the \
                 new device and give out another invitation"
            ),
        }
    }
}

impl std::error::Error for ServiceError {}

/// What `enroll` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    /// The name in the certificate the server issued (`service:<name>`), control characters left out.
    pub subject: String,
    /// The record file in the store folder.
    pub record: PathBuf,
}

/// The invitation link in what the server's `service` command wrote: the first line that starts with `crewcraft://`.
pub fn read_invitation(source: &mut dyn Read) -> Result<InvitationLink, ServiceError> {
    let mut text = String::new();
    let read = source.take(MAX_INVITATION_BYTES + 1).read_to_string(&mut text).map_err(|error| ServiceError::Read(error.kind()))?;
    if read as u64 > MAX_INVITATION_BYTES {
        return Err(ServiceError::NoLink);
    }
    let line = text.lines().map(str::trim).find(|line| line.starts_with(LINK_PREFIX)).ok_or(ServiceError::NoLink)?;
    InvitationLink::parse(line).map_err(|_| ServiceError::BadLink)
}

/// Enroll this host as a device of the service the invitation `link` was made for, and save its record in the new
/// folder `store_dir`. `timeout` bounds fetching the server's root, and then the enrollment exchange.
pub fn enroll(link: &InvitationLink, store_dir: &Path, device_name: &str, timeout: Duration) -> Result<Enrolled, ServiceError> {
    if fs::symlink_metadata(store_dir).is_ok() {
        return Err(ServiceError::StoreExists);
    }
    let endpoint = ServerEndpoint::from_invitation(link, timeout).map_err(ServiceError::Server)?;
    let device = NewDevice::generate().map_err(ServiceError::Enroll)?;
    let store = DeviceStore::open(store_dir).map_err(ServiceError::Store)?;
    let device = match device.enroll_service(&endpoint, link.code(), timeout, device_name) {
        Ok(device) => device,
        Err(error) => {
            // Still empty: take it away, so the same command can be run again.
            let _ = fs::remove_dir(store_dir);
            return Err(ServiceError::Enroll(error));
        }
    };
    store.save(PROFILE, &device).map_err(ServiceError::NotSaved)?;
    let record = store.path(PROFILE).map_err(ServiceError::NotSaved)?;
    Ok(Enrolled { subject: subject_name(device.certificate()), record })
}

fn subject_name(certificate: &[u8]) -> String {
    let Ok((_, certificate)) = X509Certificate::from_der(certificate) else { return String::new() };
    let name = certificate.subject().iter_common_name().next().and_then(|name| name.as_str().ok()).unwrap_or_default();
    name.chars().filter(|c| !c.is_control()).collect()
}
