//! T468: a person starts over in one record. Their password, authenticator, provider identity, devices, sessions and
//! unused invitation are gone, also after a restart, and nobody else's are. Fresh files under the temp directory and
//! synthetic values only.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use crewcraft_server_core::account_op::{AccountOp, decode_account_op, encode_account_op};
use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice, StoreError, fingerprint};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::seal::ServiceKey;

const PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c3ludGhldGljc2FsdA$c3ludGhldGljLWhhc2gtZm9yLXRlc3RzLW9ubHk";
const T0: u64 = 1_800_000_000_000;
const A: &str = "a@example.com";
const B: &str = "b@example.com";
const ISSUER: &str = "https://id.example.org/application/o/chat/";
/// A TOTP secret no one is shown: an external person signs in only through the provider.
const UNUSED_TOTP: &[u8] = b"never-shown-secret-1";

fn path(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("crewcraft-t468-{name}-{}.journal", std::process::id()));
    let _ = fs::remove_file(&p);
    p
}

fn key() -> ServiceKey {
    ServiceKey::from_bytes([7; 32])
}

fn size(p: &Path) -> u64 {
    fs::metadata(p).unwrap().len()
}

fn invite(s: &mut AccountStore, email: &str, n: u8) {
    s.issue_invite(Invite { email: email.to_string(), bootstrap_pub: [n; 32], expires_ms: T0 + 86_400_000 }, T0).unwrap();
}

/// A device activation for invitation `n`; `first` makes the person, with `password` as their stored password.
fn device(n: u8, first: bool, password: Option<&'static str>) -> Activation<'static> {
    Activation {
        bootstrap_pub: [n; 32],
        device_name: "laptop",
        certificate: Box::leak(vec![0x30, 0x82, n, n].into_boxed_slice()),
        spki_sha256: [n.wrapping_add(100); 32],
        counter: 1000 + u64::from(n),
        first_device: first.then_some(FirstDevice { password_phc: password, totp_secret: UNUSED_TOTP }),
        expected_device_id: None,
    }
}

#[test]
fn a_person_starts_over_and_everybody_else_stays() {
    let p = path("own");
    let mut s = AccountStore::create(&p, key()).unwrap();
    for (email, n) in [(A, 1), (B, 2)] {
        invite(&mut s, email, n);
        s.activate(device(n, true, Some(PHC)), T0 + 1).unwrap();
    }
    invite(&mut s, A, 3);
    s.activate(device(3, false, None), T0 + 2).unwrap();
    let tokens = [(A, 1, 1), (A, 3, 3), (B, 2, 2)].map(|(email, id, n)| (n, s.create_session([n; 32], email, id, T0 + 3).unwrap()));
    invite(&mut s, A, 4);
    invite(&mut s, B, 5);

    let before = size(&p);
    assert_eq!(s.reset_person(A), Ok(2));
    assert!(size(&p) > before);
    drop(s);

    let mut s = AccountStore::open(&p, key()).unwrap();
    assert!(s.person(A).is_none() && s.totp_secret(A).is_err());
    assert!(s.devices_of(A).iter().all(|device| device.revoked), "their devices are still listed, as revoked");
    assert_eq!(s.devices_of(A).len(), 2);
    assert_eq!(s.session_hashes().len(), 1);
    assert!(!s.is_invite_pending(&[4; 32], T0 + 4));
    assert!(!s.can_take_part(A, false));
    for (n, token) in &tokens {
        let leaf = fingerprint(&[0x30, 0x82, *n, *n]);
        assert_eq!(s.continue_session(token, &leaf, T0 + 4).is_some(), *n == 2, "device {n}");
    }
    assert!(s.person(B).is_some() && s.is_invite_pending(&[5; 32], T0 + 4) && s.can_take_part(B, false));

    // Nothing is left to start over, and a key that was theirs stays banned.
    let before = size(&p);
    assert_eq!(s.reset_person(A), Err(StoreError::NoSuchPerson));
    assert_eq!(size(&p), before);
    invite(&mut s, A, 6);
    let old_key = Activation { spki_sha256: [101; 32], ..device(6, true, Some(PHC)) };
    assert_eq!(s.activate(old_key, T0 + 5), Err(StoreError::KeyInUse));
    // Like someone new, also with a code of an earlier time than the last one the old account took.
    s.activate(Activation { counter: 5, ..device(6, true, Some(PHC)) }, T0 + 5).unwrap();
    assert!(s.can_take_part(A, false));
}

#[test]
fn a_provider_identity_is_free_again_and_an_unused_invitation_alone_can_be_withdrawn() {
    let p = path("provider");
    let mut s = AccountStore::create(&p, key()).unwrap();
    invite(&mut s, A, 1);
    s.activate_external(device(1, true, None), ISSUER, "sub-a", T0 + 1).unwrap();
    s.reset_person(A).unwrap();
    assert_eq!((s.person_for_external(ISSUER, "sub-a"), s.external_of(A)), (None, None));
    // Their account at the provider was made again: another subject for the same address.
    invite(&mut s, A, 2);
    s.activate_external(device(2, true, None), ISSUER, "sub-a2", T0 + 2).unwrap();
    assert_eq!(s.external_of(A), Some((ISSUER, "sub-a2")));

    invite(&mut s, B, 3);
    assert_eq!(s.reset_person(B), Ok(0));
    assert!(!s.is_invite_pending(&[3; 32], T0 + 3));
    assert_eq!(s.reset_person("A@example.com"), Err(StoreError::NotCanonical));
}

#[test]
fn the_record_reads_back_and_nothing_else_does() {
    let op = AccountOp::PersonReset { email: A.into() };
    let bytes = encode_account_op(&op).unwrap();
    assert_eq!(decode_account_op(&bytes), Ok(op));
    assert!((0..bytes.len()).all(|cut| decode_account_op(&bytes[..cut]).is_err()));
    assert!(decode_account_op(&[bytes.as_slice(), &[0]].concat()).is_err());
}
