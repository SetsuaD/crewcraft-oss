//! T418b: another device of someone who has an account, on a server with its own passwords, against the REAL durable
//! account store. The password and the authenticator they have are judged together; every refusal is alike, writes
//! nothing, leaves the invitation live and counts as a wrong try.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::*;
use crewcraft_bootstrap::{BootstrapConnection, ERR_NOT_CONFIRMED, ERR_RATE_LIMITED, Output};
use crewcraft_proto::bootstrap::BootstrapResponse;
use crewcraft_server_core::invites::Invite;

const MINUTE: u64 = 60_000;
/// The key of the second invitation: whoever holds it was admitted by the TLS layer.
const SECOND: [u8; 32] = [0x2b; 32];

fn only(out: &Output) -> BootstrapResponse {
    let mut all = replies(&out.bytes);
    assert_eq!(all.len(), 1, "expected exactly one reply, got {all:?}");
    all.remove(0).1
}

/// The first device enrolled, a second invitation issued, and a minute gone by.
fn enrolled() -> (World<MemLog>, MemLog) {
    let (mut w, log) = world();
    let mut conn = connection(&w);
    let (_key, csr) = device_csr();
    conn.receive(&mut w.enroller, &redeem_frame(1, "laptop", &csr, PASSWORD));
    let code = w.code_for(w.secret);
    let out = conn.receive(&mut w.enroller, &confirm_frame(2, &code));
    assert!(matches!(only(&out), BootstrapResponse::Activated { .. }));
    w.advance(MINUTE);
    let now = w.now();
    let invite = Invite { email: EMAIL.into(), bootstrap_pub: SECOND, expires_ms: now + HOUR };
    w.enroller.services_mut().store_mut().issue_invite(invite, now).unwrap();
    (w, log)
}

/// `Redeem` on a new connection with the second invitation; what it is answered, and the connection.
fn redeem(w: &mut World<MemLog>, password: &str) -> (BootstrapConnection, Output) {
    w.enroller.services_mut().env_mut().secrets.push_back([0x77; 20]);
    let mut conn = BootstrapConnection::new(SECOND, SOURCE);
    let (_key, csr) = device_csr();
    let out = conn.receive(&mut w.enroller, &redeem_frame(1, "phone", &csr, password));
    (conn, out)
}

#[test]
fn the_password_and_authenticator_they_have_add_a_device_and_change_nothing_else() {
    let (mut w, log) = enrolled();
    let before = w.enroller.services().store().person(EMAIL).unwrap();
    let records = log.len();

    let (mut conn, out) = redeem(&mut w, PASSWORD);
    assert!(out.open);
    assert_eq!(only(&out), BootstrapResponse::ExistingAccount);
    assert_eq!(log.len(), records, "nothing durable yet");
    let code = w.code_for(w.secret);
    let out = conn.receive(&mut w.enroller, &confirm_frame(2, &code));
    let BootstrapResponse::Activated { certificate, .. } = only(&out) else { panic!("not Activated") };

    assert_eq!(log.len(), records + 1, "one record");
    let store = w.enroller.services().store();
    let after = store.person(EMAIL).unwrap();
    assert_eq!(after.password_phc, before.password_phc);
    assert!(after.last_totp_counter > before.last_totp_counter, "the code is used up");
    assert_eq!(&store.totp_secret(EMAIL).unwrap()[..], &w.secret[..], "the authenticator they have still works");
    assert_eq!(store.device_certificate(2).unwrap(), certificate.as_slice());
    assert!(store.device_certificate(1).is_some());
    assert!(!store.is_invite_pending(&SECOND, w.now()));
}

#[test]
fn a_wrong_password_a_wrong_code_and_a_used_code_are_refused_alike() {
    let (mut w, log) = enrolled();
    let records = log.len();
    // A password too short for a new account is a wrong password here, not a reason to ask for a longer one.
    let right = |w: &World<MemLog>| w.code_for(w.secret);
    let wrong = |w: &World<MemLog>| w.code_for([0x77; 20]);
    for (password, code) in [("short", &right as &dyn Fn(&World<MemLog>) -> String), (PASSWORD, &wrong)] {
        w.advance(MINUTE);
        let (mut conn, out) = redeem(&mut w, password);
        assert_eq!(only(&out), BootstrapResponse::ExistingAccount, "Redeem does not say whether the password was right");
        let typed = code(&w);
        let out = conn.receive(&mut w.enroller, &confirm_frame(2, &typed));
        assert!(!out.open);
        assert_eq!(only(&out), BootstrapResponse::Error { code: ERR_NOT_CONFIRMED });
        assert_eq!(log.len(), records);
        assert!(w.enroller.services().store().is_invite_pending(&SECOND, w.now()));
        // It was a wrong try: the next one has to wait.
        let (_, out) = redeem(&mut w, PASSWORD);
        assert_eq!(only(&out), BootstrapResponse::Error { code: ERR_RATE_LIMITED });
    }
    // A code the account accepted before, still within its time.
    w.advance(MINUTE);
    let (now, code) = (w.now(), w.code_for(w.secret));
    w.enroller.services_mut().store_mut().accept_totp(EMAIL, now / 30_000).unwrap();
    let (mut conn, _) = redeem(&mut w, PASSWORD);
    let out = conn.receive(&mut w.enroller, &confirm_frame(2, &code));
    assert_eq!(only(&out), BootstrapResponse::Error { code: ERR_NOT_CONFIRMED });
    // And the same invitation still works.
    w.advance(MINUTE);
    let (mut conn, _) = redeem(&mut w, PASSWORD);
    let code = w.code_for(w.secret);
    assert!(matches!(only(&conn.receive(&mut w.enroller, &confirm_frame(2, &code))), BootstrapResponse::Activated { .. }));
}

#[test]
fn a_password_changed_meanwhile_is_not_accepted() {
    let (mut w, _log) = enrolled();
    let (mut conn, _) = redeem(&mut w, PASSWORD);
    let changed = crewcraft_accounts::password::hash("another synthetic password").unwrap();
    w.enroller.services_mut().store_mut().set_password(EMAIL, &changed).unwrap();
    let code = w.code_for(w.secret);
    let out = conn.receive(&mut w.enroller, &confirm_frame(2, &code));
    assert_eq!(only(&out), BootstrapResponse::Error { code: ERR_NOT_CONFIRMED });
}
