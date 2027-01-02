//! T572: who is an administrator: whoever the operator made one, until they start over; and for a person whose access an external
//! authorizer decides, whoever it says. Fresh files under the temp directory and synthetic values only.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use crewcraft_authz::{Capabilities, Grant, Ledger, Record};
use crewcraft_server_core::account_op::{AccountOp, decode_account_op, encode_account_op};
use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice, StoreError};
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
    let p = std::env::temp_dir().join(format!("crewcraft-t572-{name}-{}.journal", std::process::id()));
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
fn the_operator_makes_an_administrator() {
    let p = path("operator");
    let mut s = AccountStore::create(&p, key()).unwrap();
    invite(&mut s, A, 1);
    assert_eq!(s.set_administrator(A, true), Err(StoreError::NoSuchPerson), "they have no account yet");
    s.activate(device(1, true, Some(PHC)), T0 + 1).unwrap();
    assert!(!s.administers(A, false));
    assert_eq!(s.set_administrator(A, true), Ok(true));
    let before = size(&p);
    assert_eq!((s.set_administrator(A, true), size(&p)), (Ok(false), before));
    drop(s);
    let mut s = AccountStore::open(&p, key()).unwrap();
    assert!(s.administers(A, false) && s.administers(A, true) && !s.administers(B, false));
    assert!(!s.moderates(A, false), "one role does not bring the other");
    assert_eq!(s.set_administrator(A, false), Ok(true));
    assert!(!s.administers(A, false));

    // Whoever gets the next invitation for the address is not one.
    s.set_administrator(A, true).unwrap();
    s.reset_person(A).unwrap();
    invite(&mut s, A, 2);
    s.activate(device(2, true, Some(PHC)), T0 + 2).unwrap();
    assert!(!s.administers(A, false));
}

#[test]
fn an_authorizer_decides_it_for_whom_it_lets_in() {
    let mut s = AccountStore::create(&path("authorizer"), key()).unwrap();
    invite(&mut s, B, 1);
    s.activate_external(device(1, true, None), ISSUER, "sub-b", T0 + 1).unwrap();
    s.set_administrator(B, true).unwrap();
    assert!(!s.administers(B, true), "it has not said so");
    let cases = [
        (vec!["use", "administer"], None, true),
        (vec!["use"], None, false),
        (vec!["administer"], None, false),
        (vec!["use", "administer"], Some(2), false),
    ];
    for (names, denied_revision, administers) in cases {
        let grant = Grant { capabilities: Capabilities::from_names(names.iter().copied()), revision: 1, confirmed_at: 0, fresh_until: 0 };
        let record = Record { grant: Some(grant), denied_revision, highest_revision: 2, next_check_at: 0 };
        Ledger::commit(&mut s, B, &record).unwrap();
        assert_eq!(s.administers(B, true), administers, "{names:?}, refused at {denied_revision:?}");
    }
}

#[test]
fn the_record_reads_back_and_nothing_else_does() {
    for on in [true, false] {
        let op = AccountOp::Administrator { email: A.into(), on };
        let bytes = encode_account_op(&op).unwrap();
        assert_eq!(decode_account_op(&bytes), Ok(op));
        assert!((0..bytes.len()).all(|cut| decode_account_op(&bytes[..cut]).is_err()));
        assert!(decode_account_op(&[bytes.as_slice(), &[0]].concat()).is_err());
    }
}
