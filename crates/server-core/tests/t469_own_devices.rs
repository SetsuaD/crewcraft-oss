//! T469: what the account store says of a person's own devices, and ending the sessions on one, also after a restart. Fresh
//! files under the temp directory and synthetic values only.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice, StoreError};
use crewcraft_server_core::devices::{CERTIFICATE_LIFE_MS, DeviceError};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::seal::ServiceKey;

const PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c3ludGhldGljc2FsdA$c3ludGhldGljLWhhc2gtZm9yLXRlc3RzLW9ubHk";
const T0: u64 = 1_800_000_000_000;
const A: &str = "a@example.com";
const B: &str = "b@example.com";
/// A TOTP secret no one is shown: an external person signs in only through the provider.
const UNUSED_TOTP: &[u8] = b"never-shown-secret-1";

fn path(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("crewcraft-t469-{name}-{}.journal", std::process::id()));
    let _ = fs::remove_file(&p);
    p
}

fn key() -> ServiceKey {
    ServiceKey::from_bytes([7; 32])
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
fn a_device_is_signed_in_while_its_session_lasts_and_listed_while_it_can_connect() {
    const HOUR: u64 = 3_600_000;
    let p = path("own");
    let mut s = AccountStore::create(&p, key()).unwrap();
    for (email, n) in [(A, 1), (B, 2)] {
        invite(&mut s, email, n);
        s.activate(device(n, true, Some(PHC)), T0 + 1).unwrap();
    }
    invite(&mut s, A, 3);
    s.activate(device(3, false, None), T0 + 2).unwrap();
    for (email, id, n) in [(A, 1, 1), (A, 3, 3), (A, 3, 4), (B, 2, 2)] {
        s.create_session([n; 32], email, id, T0 + HOUR).unwrap();
    }
    let signed_in = |s: &AccountStore, now| s.own_devices(A, now).into_iter().map(|d| (d.number, d.signed_in)).collect::<Vec<_>>();
    assert_eq!(signed_in(&s, T0 + 2 * HOUR), [(1, true), (3, true)]);
    assert_eq!(s.own_devices(A, T0 + 2 * HOUR)[0].seen_ms, T0 + HOUR, "signing in is a use");
    assert_eq!(signed_in(&s, T0 + 14 * HOUR), [(1, false), (3, false)], "a session does not last that long");

    // Both sessions on it end, and no other.
    assert_eq!(s.sign_out_device(A, 3, T0 + 2 * HOUR), Ok(true));
    assert_eq!(s.sign_out_device(A, 3, T0 + 2 * HOUR), Ok(false));
    for device in [2, 9] {
        assert_eq!(s.sign_out_device(A, device, T0 + 2 * HOUR), Err(StoreError::Device(DeviceError::NoSuchDevice)));
    }
    drop(s);
    let mut s = AccountStore::open(&p, key()).unwrap();
    assert_eq!(signed_in(&s, T0 + 2 * HOUR), [(1, true), (3, false)]);
    assert!(s.own_devices(B, T0 + 2 * HOUR)[0].signed_in);

    s.revoke_device(A, 3).unwrap();
    assert_eq!(signed_in(&s, T0 + 2 * HOUR), [(1, true)]);
    assert_eq!(signed_in(&s, T0 + 2 + CERTIFICATE_LIFE_MS), [], "its certificate ran out");
}
