//! T242c: a device whose certificate has run out no longer counts toward the ten devices a person may have. Such a
//! device cannot connect, cannot renew and cannot enroll again with its key, so without this a person whose old
//! devices ran out could add no new one until somebody revoked them. A device that renewed in time still counts, a
//! revoked one still does not, and the journal replays to the same answer. Synthetic values only: the store treats a
//! certificate as opaque bytes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice, StoreError};
use crewcraft_server_core::devices::{CERTIFICATE_LIFE_MS, DeviceError, MAX_DEVICES};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::seal::ServiceKey;

const T0: u64 = 1_800_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;
const ANA: &str = "ana@example.org";

struct Scratch(PathBuf);

impl Scratch {
    fn new(kind: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("crewcraft-t242c-{kind}-{}-{}.journal", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    fn reopen(&self) -> AccountStore {
        AccountStore::open(&self.0, ServiceKey::from_bytes([7; 32])).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A stand-in for a leaf certificate.
fn cert(n: u8) -> Vec<u8> {
    vec![0x30, 0x82, n, n, n, n]
}

/// The key of the device enrolled with `cert(n)`.
fn key(n: u8) -> [u8; 32] {
    [n.wrapping_add(100); 32]
}

/// Ana's `n`th device is enrolled at `now` with `cert(n)`: its id, or why not. Each device comes with its own
/// invitation, as in the product.
fn enroll(store: &mut AccountStore, n: u8, now: u64) -> Result<u64, StoreError> {
    store.issue_invite(Invite { email: ANA.into(), bootstrap_pub: [n; 32], expires_ms: now + DAY }, now).unwrap();
    let activation = Activation {
        bootstrap_pub: [n; 32],
        device_name: "laptop",
        certificate: &cert(n),
        spki_sha256: key(n),
        counter: 1000 + u64::from(n),
        first_device: (n == 1).then_some(FirstDevice { password_phc: None, totp_secret: b"synthetic-totp-secret" }),
        expected_device_id: None,
    };
    let enrolled = store.activate(activation, now);
    if enrolled.is_err() {
        // The invitation was not used: withdraw it, so the next attempt can use the same number.
        assert!(store.revoke_invite(&[n; 32]).unwrap());
    }
    enrolled
}

const FULL: Result<u64, StoreError> = Err(StoreError::Device(DeviceError::TooMany));

#[test]
fn a_device_whose_certificate_ran_out_no_longer_counts_toward_the_limit() {
    let scratch = Scratch::new("limit");
    let mut store = AccountStore::create(&scratch.0, ServiceKey::from_bytes([7; 32])).unwrap();
    let limit = u8::try_from(MAX_DEVICES).unwrap();
    // Ana enrolls as many devices as she may have, one a day.
    for n in 1..=limit {
        assert_eq!(enroll(&mut store, n, T0 + u64::from(n) * DAY), Ok(u64::from(n)));
    }
    let last_day = T0 + u64::from(limit) * DAY;
    assert_eq!(enroll(&mut store, 50, last_day), FULL);

    // Device 1 renews in time; device 2 is revoked. Nothing has run out yet, so there is room for one.
    store.renew_device(&cert(1), &cert(101), key(1), T0 + 60 * DAY).unwrap();
    store.settle_renewal(&cert(101), T0 + 60 * DAY).unwrap();
    assert_eq!(enroll(&mut store, 50, T0 + 60 * DAY), FULL);
    assert!(store.revoke_device(ANA, 2).unwrap());
    let next = u64::from(limit) + 1;
    assert_eq!(enroll(&mut store, 51, T0 + 60 * DAY), Ok(next));
    assert_eq!(enroll(&mut store, 50, T0 + 60 * DAY), FULL);

    // While device 3's certificate lasts, it counts. One moment after it has run out there is room again, and only
    // for one: the renewed device, the new one and the seven that run out later all still count.
    let runs_out = T0 + 3 * DAY + CERTIFICATE_LIFE_MS;
    assert_eq!(enroll(&mut store, 50, runs_out), FULL);
    assert_eq!(enroll(&mut store, 52, runs_out + 1), Ok(next + 1));
    assert_eq!(enroll(&mut store, 50, runs_out + 1), FULL);
    // A device that ran out is still listed and was not revoked.
    let devices = store.devices_of(ANA);
    assert_eq!(devices.len(), MAX_DEVICES + 2);
    assert!(devices.iter().all(|device| device.revoked == (device.id == 2)));

    // The journal gives the same answers after a restart.
    drop(store);
    let mut reopened = scratch.reopen();
    assert_eq!(reopened.devices_of(ANA).len(), MAX_DEVICES + 2);
    assert_eq!(enroll(&mut reopened, 50, runs_out + 1), FULL);
    assert_eq!(enroll(&mut reopened, 53, T0 + 4 * DAY + CERTIFICATE_LIFE_MS + 1), Ok(next + 2));
    // Long after every certificate has run out, the renewed one included, there is room for a full set again.
    let later = T0 + 400 * DAY;
    for n in 60..60 + limit {
        assert!(enroll(&mut reopened, n, later).is_ok());
    }
    assert_eq!(enroll(&mut reopened, 50, later), FULL);
}
