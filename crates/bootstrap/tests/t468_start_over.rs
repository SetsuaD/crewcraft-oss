//! T468: someone who was let to start over enrolls like someone new, on the REAL durable account store, and the wrong
//! tries at the authenticator they lost do not count against the new one.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::*;
use crewcraft_bootstrap::{BootstrapConnection, ERR_NOT_CONFIRMED, Output, Services};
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

/// The person starts over and is invited again.
fn start_over(w: &mut World<MemLog>) {
    let now = w.now();
    let mut store = w.enroller.services_mut().store_mut();
    assert_eq!(store.reset_person(EMAIL).unwrap(), 1);
    store.issue_invite(Invite { email: EMAIL.into(), bootstrap_pub: SECOND, expires_ms: now + HOUR }, now).unwrap();
}

/// Enroll with the second invitation as someone new, with the authenticator `redeem` hands out.
fn enroll_as_new(w: &mut World<MemLog>) {
    let (mut conn, out) = redeem(w, "a new synthetic password");
    assert_ne!(only(&out), BootstrapResponse::ExistingAccount, "they get a new authenticator entry");
    let code = w.code_for([0x77; 20]);
    let out = conn.receive(&mut w.enroller, &confirm_frame(2, &code));
    assert!(matches!(only(&out), BootstrapResponse::Activated { .. }));
}

#[test]
fn a_device_half_enrolled_at_the_old_account_stays_out() {
    let (mut w, log) = enrolled();
    let (mut half, out) = redeem(&mut w, PASSWORD);
    assert_eq!(only(&out), BootstrapResponse::ExistingAccount);
    start_over(&mut w);
    let (code, records) = (w.code_for(w.secret), log.len());
    let out = half.receive(&mut w.enroller, &confirm_frame(2, &code));
    assert!(!out.open && log.len() == records, "a device of the old account came in");
    enroll_as_new(&mut w);
    assert_eq!(&w.enroller.services().store().totp_secret(EMAIL).unwrap()[..], &[0x77; 20]);
}

#[test]
fn tries_at_the_old_authenticator_do_not_count_against_the_new_one() {
    let (mut w, _log) = enrolled();
    let (mut conn, _) = redeem(&mut w, PASSWORD);
    let guess = w.code_for([0x99; 20]);
    let out = conn.receive(&mut w.enroller, &confirm_frame(2, &guess));
    assert_eq!(only(&out), BootstrapResponse::Error { code: ERR_NOT_CONFIRMED });
    assert!(!w.enroller.services().may_try(EMAIL, w.now()), "the wrong try makes them wait");
    start_over(&mut w);
    enroll_as_new(&mut w);
    assert!(w.enroller.services().may_try(EMAIL, w.now()));
}
