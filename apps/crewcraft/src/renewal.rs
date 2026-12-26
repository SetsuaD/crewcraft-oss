//! Renewing the saved device's certificate before it runs out (task T242b). A certificate lasts 90 days; when a third
//! of that is left, the signed-in app asks the server for the next one, for the key it already has.
//!
//! Owns: deciding when it is time, making the certificate request, checking that the answer is for this device's key,
//! and saving the record with the new certificate; and when the person is told that it runs out (task T242d). Called by
//! the connection worker, through `worker::CertificateKeeper`, and by the controller (`access_ends`). Calls
//! `device_store` (load, save) and `device` (the request and the check).
//!
//! The record is replaced only by a certificate that fits the device's key, and the worker is given the new identity
//! only after the record was saved: the server stops accepting the old certificate the first time the new one is used,
//! so a certificate that is not on disk must never be used. If the answer is lost or cannot be saved, the device still
//! has its old certificate, the server still accepts it, and the worker asks again later.

use std::sync::Arc;

use crewcraft_desktop_ui::AccessEnds;
use rustls::client::ResolvesClientCert;

use crate::device::StoredDevice;
use crate::device_store::DeviceStore;
use crate::worker::CertificateKeeper;

/// How long before its certificate runs out a person hears of it, in days. The app renews it from day 60 of 90, so by
/// then two weeks went by in which nobody signed in, or in which that did not work.
const WARNING_DAYS: i64 = 14;
const DAY_SECS: i64 = 24 * 60 * 60;

/// What to tell the person at `now_secs` of a certificate whose last moment is `runs_out` (both Unix seconds): nothing
/// until its last two weeks. `renewable` is false once a renewal was tried and did not work (task T242d).
pub fn access_ends(runs_out: i64, renewable: bool, now_secs: i64) -> Option<AccessEnds> {
    let left = runs_out.saturating_sub(now_secs);
    if left < 0 {
        return Some(AccessEnds::Over);
    }
    (left < WARNING_DAYS * DAY_SECS).then(|| AccessEnds::In { days: u32::try_from(left / DAY_SECS).unwrap_or(0), renewable })
}

/// The device saved as `profile` in a device store, and its certificate's renewal.
#[derive(Debug)]
pub struct SavedCertificate {
    store: DeviceStore,
    profile: String,
    /// The record as last loaded or saved.
    device: Option<StoredDevice>,
}

impl SavedCertificate {
    /// For the device saved as `profile` in `store`. The record is read when the worker first asks.
    pub fn new(store: DeviceStore, profile: &str) -> Self {
        Self { store, profile: profile.to_owned(), device: None }
    }

    fn device(&mut self) -> Option<&StoredDevice> {
        if self.device.is_none() {
            self.device = self.store.load(&self.profile).ok();
        }
        self.device.as_ref()
    }
}

impl CertificateKeeper for SavedCertificate {
    fn runs_out(&mut self) -> Option<i64> {
        self.device()?.runs_out()
    }

    fn request(&mut self, now_secs: i64) -> Option<Vec<u8>> {
        let device = self.device()?;
        if now_secs < device.renewal_due()? {
            return None;
        }
        device.renewal_request().ok()
    }

    fn renewed(&mut self, leaf: Vec<u8>, issuer: Vec<u8>) -> Option<Arc<dyn ResolvesClientCert>> {
        let renewed = self.device()?.renewed(leaf, issuer).ok()?;
        let identity = renewed.identity().ok()?;
        self.store.save(&self.profile, &renewed).ok()?;
        self.device = Some(renewed);
        Some(identity)
    }
}
