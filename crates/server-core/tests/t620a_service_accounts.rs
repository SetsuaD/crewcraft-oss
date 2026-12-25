//! T620a (first part): service accounts in the account store. A service is the identity of another program that posts
//! into chat. It has a name that is never used twice, no way to sign in, and devices enrolled with an invitation the
//! server recorded for that service. Which of the two an invitation enrolls, a person's device or a service's, is
//! decided by that record alone. Removing a service ends its devices and invitations for good. Synthetic values
//! only: the store treats a certificate as opaque bytes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice, ServiceEnrollment, StoreError};
use crewcraft_server_core::devices::DeviceError;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::seal::ServiceKey;
use crewcraft_server_core::service;

const T0: u64 = 1_800_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;
const ANA: &str = "ana@example.org";

struct Scratch(PathBuf);

impl Scratch {
    fn new(kind: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("crewcraft-t620a-{kind}-{}-{}.journal", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    fn create(&self) -> AccountStore {
        AccountStore::create(&self.0, ServiceKey::from_bytes([7; 32])).unwrap()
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

/// An invitation for `who` (a person's email or a service's address) with bootstrap key `[n; 32]`.
fn invite(store: &mut AccountStore, who: &str, n: u8) -> Result<(), StoreError> {
    store.issue_invite(Invite { email: who.into(), bootstrap_pub: [n; 32], expires_ms: T0 + 30 * DAY }, T0)
}

/// Invitation `n` is redeemed as a person's first device, with `cert(n)`.
fn as_person(store: &mut AccountStore, n: u8) -> Result<u64, StoreError> {
    let activation = Activation {
        bootstrap_pub: [n; 32],
        device_name: "laptop",
        certificate: &cert(n),
        spki_sha256: key(n),
        counter: 1000,
        first_device: Some(FirstDevice { password_phc: None, totp_secret: &[9; 20] }),
        expected_device_id: None,
    };
    store.activate(activation, T0)
}

/// Invitation `n` is redeemed as a service's device, with `cert(n)`.
fn as_service(store: &mut AccountStore, n: u8) -> Result<u64, StoreError> {
    let enrollment =
        ServiceEnrollment { bootstrap_pub: [n; 32], device_name: "host", certificate: &cert(n), spki_sha256: key(n), expected_device_id: None };
    store.enroll_service(enrollment, T0)
}

/// Who the device presenting `cert(n)` is admitted as, or why not.
fn admitted(store: &mut AccountStore, n: u8) -> Result<String, StoreError> {
    store.admit(&cert(n), T0).map(|device| device.user)
}

#[test]
fn a_service_has_a_name_of_its_own_that_is_never_used_twice() {
    let scratch = Scratch::new("names");
    let mut store = scratch.create();
    assert_eq!(store.create_service("billing", T0), Ok(()));
    assert_eq!(store.create_service("ops-notices", T0 + 1), Ok(()));
    for bad in ["", "Billing", "9lives", "a b", "ana@example.org", "service:billing"] {
        assert_eq!(store.create_service(bad, T0), Err(StoreError::BadField), "{bad}");
    }
    assert_eq!(store.create_service("billing", T0 + 2), Err(StoreError::ServiceExists));

    assert_eq!(store.remove_service("billing"), Ok(()));
    assert_eq!(store.remove_service("billing"), Err(StoreError::NoSuchService), "it is removed once");
    assert_eq!(store.remove_service("never-made"), Err(StoreError::NoSuchService));
    // A name that was used stays taken, so nothing the old service had can pass to a new one of that name.
    assert_eq!(store.create_service("billing", T0 + 3), Err(StoreError::ServiceExists));

    let listed = |store: &AccountStore| store.services().into_iter().map(|(name, account)| (name, account.removed)).collect::<Vec<_>>();
    let expected = vec![("billing".to_string(), true), ("ops-notices".to_string(), false)];
    assert_eq!(listed(&store), expected);
    drop(store);
    let mut reopened = scratch.reopen();
    assert_eq!(listed(&reopened), expected, "the journal gives the same services after a restart");
    assert_eq!(reopened.service("ops-notices").map(|account| account.created_ms), Some(T0 + 1));
    assert_eq!(reopened.create_service("billing", T0 + 4), Err(StoreError::ServiceExists));
}

#[test]
fn an_invitation_enrolls_only_what_the_server_recorded_it_for() {
    let scratch = Scratch::new("paths");
    let mut store = scratch.create();
    store.create_service("billing", T0).unwrap();
    let billing = service::address("billing");

    // An invitation is for a person or for a service that exists, and for nothing else.
    assert_eq!(invite(&mut store, &service::address("never-made"), 9), Err(StoreError::NoSuchService));
    assert_eq!(invite(&mut store, "service:Billing", 9), Err(StoreError::NotCanonical), "not an address, and not an email");
    assert_eq!(invite(&mut store, ANA, 1), Ok(()));
    assert_eq!(invite(&mut store, &billing, 2), Ok(()));

    // The service's invitation, redeemed the way a person's is: refused, and nothing changed.
    assert_eq!(store.preview_activation(&[2; 32], T0), Err(StoreError::NoInvite));
    assert_eq!(as_person(&mut store, 2), Err(StoreError::NoInvite));
    // The person's invitation, redeemed the way a service's is: the same.
    assert_eq!(store.preview_service(&[1; 32], T0), Err(StoreError::NoInvite));
    assert_eq!(as_service(&mut store, 1), Err(StoreError::NoInvite));
    assert!(store.is_invite_pending(&[1; 32], T0) && store.is_invite_pending(&[2; 32], T0), "a refusal uses up no invitation");
    assert!(store.devices_of(ANA).is_empty() && store.devices_of(&billing).is_empty());
    assert_eq!(store.device_by_key(&key(1)), None);
    assert_eq!(store.device_by_key(&key(2)), None);

    // Each on its own path.
    assert_eq!(store.preview_activation(&[1; 32], T0), Ok((ANA.to_string(), 1)));
    assert_eq!(as_person(&mut store, 1), Ok(1));
    assert_eq!(store.preview_service(&[2; 32], T0), Ok(("billing".to_string(), 2)));
    assert_eq!(as_service(&mut store, 2), Ok(2));
    assert_eq!(admitted(&mut store, 1), Ok(ANA.to_string()));
    assert_eq!(admitted(&mut store, 2), Ok(billing.clone()), "the service's device is admitted as the service");

    // The invitation is used up, and the key it enrolled is registered for good, on either path.
    assert!(!store.is_invite_pending(&[2; 32], T0));
    assert_eq!(as_service(&mut store, 2), Err(StoreError::NoInvite));
    invite(&mut store, &billing, 3).unwrap();
    let again =
        ServiceEnrollment { bootstrap_pub: [3; 32], device_name: "host", certificate: &cert(3), spki_sha256: key(2), expected_device_id: None };
    assert_eq!(store.enroll_service(again, T0), Err(StoreError::KeyInUse));
    // A device id that moved since the certificate was made is reported, and nothing is enrolled with it.
    let moved =
        ServiceEnrollment { bootstrap_pub: [3; 32], device_name: "host", certificate: &cert(3), spki_sha256: key(3), expected_device_id: Some(2) };
    assert_eq!(store.enroll_service(moved, T0), Err(StoreError::DeviceIdMoved { expected: 2, next: 3 }));
    assert_eq!(as_service(&mut store, 3), Ok(3));

    // A service's device gets its next certificate as a person's does.
    assert_eq!(store.renew_device(&cert(2), &cert(20), key(2), T0 + 2 * DAY), Ok(()));
    assert_eq!(store.admit(&cert(20), T0 + 2 * DAY).map(|device| device.user), Ok(billing.clone()));

    drop(store);
    let mut reopened = scratch.reopen();
    assert_eq!(admitted(&mut reopened, 3), Ok(billing.clone()), "the journal enrolls the same devices after a restart");
    assert_eq!(admitted(&mut reopened, 1), Ok(ANA.to_string()));
    assert_eq!(reopened.devices_of(&billing).iter().map(|device| device.id).collect::<Vec<_>>(), vec![2, 3]);
    assert_eq!(reopened.device_by_key(&key(3)), Some(3));
}

#[test]
fn a_service_can_never_sign_in() {
    let scratch = Scratch::new("sign-in");
    let mut store = scratch.create();
    store.create_service("billing", T0).unwrap();
    let billing = service::address("billing");
    invite(&mut store, ANA, 1).unwrap();
    invite(&mut store, &billing, 2).unwrap();
    assert_eq!(as_person(&mut store, 1), Ok(1));
    assert_eq!(as_service(&mut store, 2), Ok(2));

    // No session as the service, on its own device or on a person's.
    assert_eq!(store.sign_in([1; 32], &billing, 2, 5000, T0).map(|_| ()), Err(StoreError::NoSuchPerson));
    assert_eq!(store.create_session([2; 32], &billing, 2, T0).map(|_| ()), Err(StoreError::NoSuchPerson));
    assert_eq!(store.create_session([3; 32], &billing, 1, T0).map(|_| ()), Err(StoreError::NoSuchPerson));
    // No session as a person on the service's device.
    assert_eq!(store.create_session([4; 32], ANA, 2, T0).map(|_| ()), Err(StoreError::Device(DeviceError::NoSuchDevice)));
    assert_eq!(store.sign_in([5; 32], ANA, 2, 5000, T0).map(|_| ()), Err(StoreError::Device(DeviceError::NoSuchDevice)));
    // And nothing a person signs in with can be given to it.
    assert_eq!(store.set_password(&billing, "$argon2id$synthetic"), Err(StoreError::NoSuchPerson));
    assert_eq!(store.accept_totp(&billing, 5000), Err(StoreError::NoSuchPerson));
    assert_eq!(store.bind_external(&billing, "https://id.example.org", "subject-1"), Err(StoreError::NotCanonical));
    // The person still signs in on her own device.
    assert!(store.sign_in([6; 32], ANA, 1, 5000, T0).is_ok());
}

#[test]
fn removing_a_service_ends_its_devices_and_invitations_for_good() {
    let scratch = Scratch::new("removal");
    let mut store = scratch.create();
    store.create_service("billing", T0).unwrap();
    store.create_service("ops-notices", T0).unwrap();
    let (billing, ops) = (service::address("billing"), service::address("ops-notices"));
    invite(&mut store, ANA, 1).unwrap();
    assert_eq!(as_person(&mut store, 1), Ok(1));
    for n in [2, 3, 4] {
        invite(&mut store, &billing, n).unwrap();
        assert_eq!(as_service(&mut store, n), Ok(u64::from(n)));
    }
    invite(&mut store, &ops, 5).unwrap();
    assert_eq!(as_service(&mut store, 5), Ok(5));
    invite(&mut store, &billing, 6).unwrap();
    invite(&mut store, &ops, 7).unwrap();

    // One device of a service is revoked by itself.
    assert_eq!(store.revoke_device(&billing, 3), Ok(true));
    assert_eq!(admitted(&mut store, 3), Err(StoreError::Device(DeviceError::Revoked)));
    assert_eq!(admitted(&mut store, 2), Ok(billing.clone()));

    assert_eq!(store.remove_service("billing"), Ok(()));
    let after = |store: &mut AccountStore| {
        for n in [2, 3, 4] {
            assert_eq!(admitted(store, n), Err(StoreError::Device(DeviceError::Revoked)), "device {n}");
        }
        assert!(store.devices_of(&billing).iter().all(|device| device.revoked));
        assert_eq!(store.devices_of(&billing).len(), 3, "the removed service's devices stay on record");
        assert!(!store.is_invite_pending(&[6; 32], T0), "its unused invitation is withdrawn");
        assert_eq!(as_service(store, 6), Err(StoreError::NoInvite));
        assert_eq!(invite(store, &billing, 8), Err(StoreError::NoSuchService), "and it gets no new one");
        // Nobody else lost anything.
        assert_eq!(admitted(store, 1), Ok(ANA.to_string()));
        assert_eq!(admitted(store, 5), Ok(ops.clone()));
        assert!(store.is_invite_pending(&[7; 32], T0));
    };
    after(&mut store);
    drop(store);
    let mut reopened = scratch.reopen();
    after(&mut reopened);
    assert_eq!(as_service(&mut reopened, 7), Ok(6), "the other service still enrolls");
}
