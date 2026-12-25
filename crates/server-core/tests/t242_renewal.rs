//! T242: a device's certificate is renewed for the key it already has. The account store then admits the device with
//! the new certificate and, until the device connects with that one, with the one the request came in on, and with no
//! other; it refuses a certificate for another key, one asked for too soon, and one for a revoked device. The connection hands the request to its caller only when
//! the session agreed to renewal. Synthetic values only: the store treats a certificate as opaque bytes.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::message::CodecError;
use crewcraft_proto::request::{FEATURE_RENEWAL, Request, Response, decode_response, encode_request};
use crewcraft_server_core::account_op::{AccountOp, decode_account_op, encode_account_op};
use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice, RENEWAL_REST_MS, StoreError, fingerprint};
use crewcraft_server_core::connection::{Connection, PendingRenewal};
use crewcraft_server_core::devices::DeviceError;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::seal::ServiceKey;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BEN: &str = "ben@example.org";

struct Scratch(PathBuf);

impl Scratch {
    fn new(kind: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("crewcraft-t242-{kind}-{}-{}.journal", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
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

/// A store where Ana's device 1 holds `cert(1)` and Ben's device 2 holds `cert(2)`, both issued at `T0`.
fn store() -> (Scratch, AccountStore) {
    let scratch = Scratch::new("accounts");
    let mut store = AccountStore::create(&scratch.0, ServiceKey::from_bytes([7; 32])).unwrap();
    for (n, email) in [(1, ANA), (2, BEN)] {
        store.issue_invite(Invite { email: email.into(), bootstrap_pub: [n; 32], expires_ms: T0 + RENEWAL_REST_MS }, T0).unwrap();
        let activation = Activation {
            bootstrap_pub: [n; 32],
            device_name: "laptop",
            certificate: &cert(n),
            spki_sha256: key(n),
            counter: 1000,
            first_device: Some(FirstDevice { password_phc: None, totp_secret: b"synthetic-totp-secret" }),
            expected_device_id: None,
        };
        assert_eq!(store.activate(activation, T0).unwrap(), u64::from(n));
    }
    (scratch, store)
}

/// Which of `certificates` the store admits at `now`, and as which device. A certificate that is not admitted is not
/// known by its fingerprint either.
fn admitted(store: &mut AccountStore, certificates: &[u8], now: u64) -> Vec<Option<u64>> {
    let by_leaf: Vec<_> = certificates.iter().map(|n| store.admit(&cert(*n), now).ok().map(|device| device.id)).collect();
    let by_fingerprint: Vec<_> = certificates.iter().map(|n| store.authenticate(&fingerprint(&cert(*n)), now).ok().map(|device| device.id)).collect();
    assert_eq!(by_leaf, by_fingerprint);
    by_leaf
}

#[test]
fn a_renewed_device_keeps_the_certificate_it_asked_with_until_it_connects_with_the_new_one() {
    let (scratch, mut store) = store();
    let day = RENEWAL_REST_MS;

    // The renewal: the old certificate stays good, so a device that never got the answer is not locked out.
    let device = store.renewal_claims(&cert(1), T0 + day).unwrap();
    assert_eq!((device.id, device.user.as_str()), (1, ANA));
    store.renew_device(&cert(1), &cert(11), key(1), T0 + day).unwrap();
    assert_eq!(admitted(&mut store, &[1, 11, 2], T0 + day), [Some(1), Some(1), Some(2)]);
    assert_eq!(store.device_certificate(1), Some(cert(11).as_slice()), "the newest certificate is the device's certificate");
    assert_eq!(store.devices_of(ANA).len(), 1, "a renewal adds no device");

    // The answer was lost: the device connects with the old certificate, which settles nothing, and asks again the
    // next day. The certificate it never got is forgotten.
    store.settle_renewal(&cert(1), T0 + day).unwrap();
    store.renew_device(&cert(1), &cert(12), key(1), T0 + 2 * day).unwrap();
    assert_eq!(admitted(&mut store, &[1, 11, 12], T0 + 2 * day), [Some(1), None, Some(1)]);

    // This answer arrived. The device connects with the new certificate, and the old one is no longer good.
    store.settle_renewal(&cert(12), T0 + 2 * day).unwrap();
    assert_eq!(admitted(&mut store, &[1, 11, 12, 2], T0 + 2 * day), [None, None, Some(1), Some(2)]);
    let written = std::fs::metadata(&scratch.0).unwrap().len();
    store.settle_renewal(&cert(12), T0 + 2 * day).unwrap();
    assert_eq!(std::fs::metadata(&scratch.0).unwrap().len(), written, "a later connection writes nothing");
    assert!(store.settle_renewal(&cert(1), T0 + 2 * day).is_err(), "a certificate that is no longer good settles nothing");

    // All of it is in the journal, and the next renewal starts from the new certificate.
    drop(store);
    let mut reopened = scratch.reopen();
    assert_eq!(admitted(&mut reopened, &[1, 11, 12, 2], T0 + 2 * day), [None, None, Some(1), Some(2)]);
    assert_eq!(reopened.renewal_claims(&cert(12), T0 + 3 * day - 1), Err(StoreError::RenewedTooSoon), "the rest counts from the journal too");
    reopened.renew_device(&cert(12), &cert(13), key(1), T0 + 3 * day).unwrap();
    assert_eq!(admitted(&mut reopened, &[12, 13], T0 + 3 * day), [Some(1), Some(1)]);

    // Revoking the device ends both of its certificates.
    assert!(reopened.revoke_device(ANA, 1).unwrap());
    assert_eq!(admitted(&mut reopened, &[12, 13, 2], T0 + 4 * day), [None, None, Some(2)]);
    assert_eq!(reopened.renew_device(&cert(13), &cert(14), key(1), T0 + 4 * day), Err(StoreError::Device(DeviceError::Revoked)));
    assert!(reopened.settle_renewal(&cert(13), T0 + 4 * day).is_err());
}

#[test]
fn a_renewal_is_refused_for_another_key_too_soon_and_for_a_certificate_that_is_not_the_devices_own() {
    let (scratch, mut store) = store();
    let day = RENEWAL_REST_MS;
    let later = T0 + day;

    // Too soon: a day has to pass since the device's certificate was issued.
    assert_eq!(store.renewal_claims(&cert(1), later - 1), Err(StoreError::RenewedTooSoon));
    assert_eq!(store.renew_device(&cert(1), &cert(11), key(1), later - 1), Err(StoreError::RenewedTooSoon));

    // A certificate for another device's key, or for a key nobody enrolled.
    for other in [key(2), [9; 32]] {
        assert_eq!(store.renew_device(&cert(1), &cert(11), other, later), Err(StoreError::NotThisKey));
    }
    // A certificate that is already somebody's: Ben's, or the very one the request came in on.
    for taken in [2, 1] {
        assert_eq!(store.renew_device(&cert(1), &cert(taken), key(1), later), Err(StoreError::Device(DeviceError::FingerprintInUse)));
    }
    // A request that came in on a certificate the store does not know.
    assert!(store.renew_device(&cert(40), &cert(11), key(1), later).is_err());

    // None of that changed anything, in memory or on disk.
    assert_eq!(admitted(&mut store, &[1, 11, 2], later), [Some(1), None, Some(2)]);
    drop(store);
    let mut reopened = scratch.reopen();
    assert_eq!(admitted(&mut reopened, &[1, 11, 2], later), [Some(1), None, Some(2)]);
    reopened.renew_device(&cert(1), &cert(11), key(1), later).unwrap();
    assert_eq!(reopened.renew_device(&cert(11), &cert(12), key(1), later + day - 1), Err(StoreError::RenewedTooSoon), "the rest starts again");
}

#[test]
fn the_renewal_records_come_back_as_they_were_written() {
    let op = AccountOp::DeviceRenewed { email: ANA.into(), device_id: 3, certificate: cert(11), spki_sha256: key(1), kept: [5; 32], now_ms: T0 };
    let bytes = encode_account_op(&op).unwrap();
    assert_eq!(decode_account_op(&bytes).unwrap(), op);
    assert_eq!(decode_account_op(&bytes[..bytes.len() - 1]), Err(CodecError::Truncated));
    let settled = AccountOp::RenewalSettled { email: ANA.into(), device_id: 3 };
    assert_eq!(decode_account_op(&encode_account_op(&settled).unwrap()).unwrap(), settled);
    let empty = AccountOp::DeviceRenewed { email: ANA.into(), device_id: 3, certificate: Vec::new(), spki_sha256: key(1), kept: [5; 32], now_ms: T0 };
    assert_eq!(encode_account_op(&empty), Err(CodecError::FieldLength));
}

#[test]
fn the_connection_hands_a_renewal_to_its_caller_only_when_the_session_agreed_to_it() {
    let scratch = Scratch::new("rooms");
    let mut server = DurableServer::open(&scratch.0).unwrap();
    let frame = |id: u32, request: &Request| encode(&encode_request(id, request).unwrap()).unwrap();
    let answers = |bytes: &[u8]| {
        let mut decoder = Decoder::new();
        decoder.push(bytes);
        std::iter::from_fn(|| decoder.next_frame().unwrap()).map(|frame| decode_response(&frame).unwrap()).collect::<Vec<_>>()
    };
    let renew = Request::RenewCertificate { csr: vec![1, 2, 3] };
    let both = [frame(7, &renew), frame(8, &Request::Ping)].concat();

    // Agreed: nothing is answered here, the request waits for the caller, and what was sent after it is answered only
    // once the caller has answered the renewal and feeds the connection again.
    let mut agreed = Connection::with_features(ANA, FEATURE_RENEWAL);
    assert!(agreed.receive_durable(&mut server, &both, 0).unwrap().is_empty());
    assert_eq!(agreed.take_renewal(), Some(PendingRenewal { id: 7, csr: vec![1, 2, 3] }));
    assert_eq!(agreed.take_renewal(), None);
    assert_eq!(answers(&agreed.receive_durable(&mut server, &[], 0).unwrap()), [(8, Response::Ok { cursor: 0 })]);

    // Not agreed: refused in place, and nothing waits.
    let mut plain = Connection::new(ANA);
    let sent = answers(&plain.receive_durable(&mut server, &both, 0).unwrap());
    assert!(matches!(&sent[0], (7, Response::Error { code, .. }) if *code == E_NOT_ALLOWED));
    assert_eq!(sent[1], (8, Response::Ok { cursor: 0 }));
    assert_eq!(plain.take_renewal(), None);
}
