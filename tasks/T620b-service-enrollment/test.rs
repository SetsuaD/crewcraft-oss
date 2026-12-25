//! T620b: a service account's device enrolls over the bootstrap connection, against the REAL durable account store.
//! One request, `EnrollService`, is answered with the certificate, after ONE record made the device durable. Whether a
//! connection enrolls a person's device or a service's is decided by the invitation the store holds, never by the
//! request that arrives. Every refusal closes the connection and leaves the invitation unused. Synthetic values only.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::io::ErrorKind;

use common::*;
use crewcraft_bootstrap::{
    BootstrapConnection, CommitFailure, ERR_BAD_REQUEST, ERR_UNAVAILABLE, Enroller, Output, Preview, ServicePreview, ServiceRecord, Services,
    StoreServices,
};
use crewcraft_pki::{csr_key_id, key_id_of_certificate};
use crewcraft_proto::bootstrap::{BootstrapRequest, BootstrapResponse, MAX_CSR, MAX_DEVICE_NAME, decode_bootstrap_request, encode_bootstrap_request};
use crewcraft_proto::message::CodecError;
use crewcraft_proto::request::decode_request;
use crewcraft_proto::signin::decode_opening;
use crewcraft_server_core::account_journal::AppendError;
use crewcraft_server_core::account_store::ServiceEnrollment;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::service;

const SERVICE: &str = "billing";

/// A server whose one invitation is for the service `billing`.
fn service_world() -> (World<MemLog>, MemLog) {
    let log = MemLog::default();
    let mut store = mem_store(&log);
    let (p, now) = (parts(), real_now_ms());
    store.create_service(SERVICE, now).unwrap();
    store.issue_invite(Invite { email: service::address(SERVICE), bootstrap_pub: p.key, expires_ms: now + HOUR }, now).unwrap();
    (world_over(store, p, now, false), log)
}

fn enroll_frame(id: u32, name: &str, csr: &[u8]) -> Vec<u8> {
    frame_of(id, &BootstrapRequest::EnrollService { device_name: name.into(), csr: csr.to_vec() })
}

fn only(out: &Output) -> BootstrapResponse {
    let mut all = replies(&out.bytes);
    assert_eq!(all.len(), 1, "expected exactly one reply, got {all:?}");
    all.remove(0).1
}

/// The connection was closed and the peer was told nothing.
fn closed_without_a_reply(out: &Output) -> bool {
    out.bytes.is_empty() && !out.open
}

fn refused(out: &Output, code: u16) -> bool {
    !out.open && only(out) == BootstrapResponse::Error { code }
}

fn pending(w: &World<MemLog>, key: &[u8; 32]) -> bool {
    w.enroller.services().store().is_invite_pending(key, w.now())
}

#[test]
fn a_service_device_enrolls_with_one_request_and_is_admitted_as_the_service() {
    let (mut w, log) = service_world();
    let (before, now, address) = (log.len(), w.now(), service::address(SERVICE));
    let mut conn = connection(&w);
    let (_key, csr) = device_csr();

    let out = conn.receive(&mut w.enroller, &enroll_frame(1, " host-1 ", &csr));
    assert!(!out.open, "the connection has done the one thing it is for");
    let BootstrapResponse::Activated { certificate, issuer_certificate } = only(&out) else { panic!("not Activated") };
    assert_eq!(log.len(), before + 1, "the invitation, the device, its certificate and its key are one record");
    assert_eq!(issuer_certificate, w.enroller.authority().certificate());
    assert_eq!(key_id_of_certificate(&certificate).unwrap(), csr_key_id(&csr).unwrap(), "the certificate is for the key that asked");
    assert!(contains(&certificate, address.as_bytes()) && contains(&certificate, b"device-1"), "it names the service and the device");
    {
        let mut store = w.enroller.services_mut().store_mut();
        assert_eq!(store.device_certificate(1).unwrap(), certificate.as_slice(), "the store holds the exact leaf that was sent");
        let device = store.admit(&certificate, now).unwrap();
        assert_eq!((device.user.as_str(), device.name.as_str()), (address.as_str(), "host-1"));
        assert!(store.person(&address).is_none(), "no person was made");
    }

    // The connection is over, and the invitation is used up.
    assert!(conn.receive(&mut w.enroller, &enroll_frame(2, "host-2", &device_csr().1)).bytes.is_empty());
    assert!(!pending(&w, &w.key));
    assert!(closed_without_a_reply(&connection(&w).receive(&mut w.enroller, &enroll_frame(1, "host-2", &device_csr().1))));
    assert_eq!(log.len(), before + 1);

    let (mut w, _log) = restart(w, &log);
    assert_eq!(w.enroller.services_mut().store_mut().admit(&certificate, now).map(|device| device.user), Ok(address), "and after a restart");
}

#[test]
fn the_stored_invitation_decides_what_a_connection_enrolls() {
    // A service's invitation, used the way a person's is: nothing is answered and nothing changes.
    let (mut w, log) = service_world();
    let before = log.len();
    let (_key, csr) = device_csr();
    assert!(closed_without_a_reply(&connection(&w).receive(&mut w.enroller, &redeem_frame(1, "laptop", &csr, PASSWORD))));
    assert_eq!(log.len(), before);
    assert!(pending(&w, &w.key), "the refusal used up nothing");
    assert!(matches!(only(&connection(&w).receive(&mut w.enroller, &enroll_frame(1, "host", &csr))), BootstrapResponse::Activated { .. }));

    // A person's invitation, used the way a service's is: the same.
    let (mut w, log) = world();
    let before = log.len();
    assert!(closed_without_a_reply(&connection(&w).receive(&mut w.enroller, &enroll_frame(1, "host", &csr))));
    assert_eq!(log.len(), before);
    assert!(pending(&w, &w.key));
    assert!(w.enroller.services().store().devices_of(EMAIL).is_empty());
    assert!(matches!(only(&connection(&w).receive(&mut w.enroller, &redeem_frame(1, "laptop", &csr, PASSWORD))), BootstrapResponse::Setup { .. }));

    // A service that was removed: its invitation went with it.
    let (mut w, log) = service_world();
    w.enroller.services_mut().store_mut().remove_service(SERVICE).unwrap();
    let before = log.len();
    assert!(closed_without_a_reply(&connection(&w).receive(&mut w.enroller, &enroll_frame(1, "host", &csr))));
    assert_eq!(log.len(), before);
}

#[test]
fn a_refused_service_enrollment_closes_the_connection_and_writes_nothing() {
    let (mut w, log) = service_world();
    let (before, now) = (log.len(), w.now());
    let (_key, csr) = device_csr();
    for (what, request) in [
        ("a blank device name", enroll_frame(1, "  ", &csr)),
        ("a control character in the device name", enroll_frame(1, "ho\u{7}st", &csr)),
        ("a signing request nobody signed", enroll_frame(1, "host", b"not a signing request")),
    ] {
        assert!(refused(&connection(&w).receive(&mut w.enroller, &request), ERR_BAD_REQUEST), "{what}");
    }

    // The journal says it wrote nothing: an error, and the invitation is as good as before.
    log.fail_next(AppendError::NotWritten(ErrorKind::Other));
    let out = connection(&w).receive(&mut w.enroller, &enroll_frame(1, "host", &csr));
    assert!(refused(&out, ERR_UNAVAILABLE));
    assert!(!contains(&out.bytes, w.enroller.authority().certificate()), "no part of a chain was sent");
    assert!(!w.enroller.is_poisoned());
    assert_eq!(log.len(), before);
    assert!(pending(&w, &w.key));
    assert!(matches!(only(&connection(&w).receive(&mut w.enroller, &enroll_frame(1, "host", &csr))), BootstrapResponse::Activated { .. }));

    // A key that was ever registered never enrolls again, with a new invitation either.
    let second = [0x55u8; 32];
    w.enroller
        .services_mut()
        .store_mut()
        .issue_invite(Invite { email: service::address(SERVICE), bootstrap_pub: second, expires_ms: now + HOUR }, now)
        .unwrap();
    let before = log.len();
    assert!(refused(&BootstrapConnection::new(second, SOURCE).receive(&mut w.enroller, &enroll_frame(1, "host-2", &csr)), ERR_UNAVAILABLE));
    assert_eq!(log.len(), before);
    assert!(pending(&w, &second));

    // A write whose outcome is unknown: the device may be durable with a certificate nobody received, so nothing is
    // released and the enroller stops.
    log.fail_next(AppendError::Ambiguous(ErrorKind::Other));
    let out = BootstrapConnection::new(second, SOURCE).receive(&mut w.enroller, &enroll_frame(1, "host-2", &device_csr().1));
    assert!(refused(&out, ERR_UNAVAILABLE));
    assert!(!contains(&out.bytes, w.enroller.authority().certificate()));
    assert!(w.enroller.is_poisoned());
}

/// The real services, except that once, between the handler's look at the next device id and its commit, another
/// device is enrolled and takes that id.
struct Racing {
    inner: StoreServices<MemLog, TestEnv>,
    raced: bool,
}

impl Services for Racing {
    fn now_ms(&self) -> u64 {
        self.inner.now_ms()
    }

    fn new_totp_secret(&mut self) -> Option<[u8; 20]> {
        self.inner.new_totp_secret()
    }

    fn preview(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Option<Preview> {
        self.inner.preview(bootstrap_pub, now_ms)
    }

    fn has_person(&self, email: &str) -> bool {
        self.inner.has_person(email)
    }

    fn key_registered(&self, key_id: &[u8; 32]) -> bool {
        self.inner.key_registered(key_id)
    }

    fn activate(&mut self, record: &crewcraft_bootstrap::ActivationRecord, now_ms: u64) -> Result<u64, CommitFailure> {
        self.inner.activate(record, now_ms)
    }

    fn preview_service(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Option<ServicePreview> {
        self.inner.preview_service(bootstrap_pub, now_ms)
    }

    fn enroll_service(&mut self, record: &ServiceRecord, now_ms: u64) -> Result<u64, CommitFailure> {
        if !std::mem::replace(&mut self.raced, true) {
            let other = ServiceEnrollment {
                bootstrap_pub: [0x77; 32],
                device_name: "other",
                certificate: b"another device's certificate",
                spki_sha256: [0x78; 32],
                expected_device_id: None,
            };
            assert_eq!(self.inner.store_mut().enroll_service(other, now_ms), Ok(record.device_id), "the other device takes the id");
        }
        self.inner.enroll_service(record, now_ms)
    }
}

#[test]
fn a_device_id_taken_in_between_is_not_the_one_the_certificate_names() {
    let log = MemLog::default();
    let mut store = mem_store(&log);
    let (p, now) = (parts(), real_now_ms());
    store.create_service(SERVICE, now).unwrap();
    store.create_service("ops", now).unwrap();
    store.issue_invite(Invite { email: service::address(SERVICE), bootstrap_pub: p.key, expires_ms: now + HOUR }, now).unwrap();
    store.issue_invite(Invite { email: service::address("ops"), bootstrap_pub: [0x77; 32], expires_ms: now + HOUR }, now).unwrap();
    let mut enroller = Enroller::new(p.authority, Racing { inner: StoreServices::new(store, env_at(now, &[])), raced: false });

    let out = BootstrapConnection::new(p.key, SOURCE).receive(&mut enroller, &enroll_frame(1, "host", &device_csr().1));
    let BootstrapResponse::Activated { certificate, .. } = only(&out) else { panic!("not Activated") };
    assert!(contains(&certificate, b"device-2") && !contains(&certificate, b"device-1"), "the certificate names the id the store gave");
    let mut store = enroller.services_mut().inner.store_mut();
    assert_eq!(store.device_certificate(2).unwrap(), certificate.as_slice());
    assert_eq!(store.admit(&certificate, now).map(|device| (device.id, device.user)), Ok((2, service::address(SERVICE))));
}

#[test]
fn the_request_has_a_tag_no_other_vocabulary_decodes() {
    let request = BootstrapRequest::EnrollService { device_name: "host".into(), csr: vec![1, 2, 3] };
    let bytes = encode_bootstrap_request(7, &request).unwrap();
    assert_eq!(bytes, [&[63u8, 0, 0, 0, 7, 0, 4][..], b"host", &[0, 3, 1, 2, 3]].concat());
    assert_eq!(decode_bootstrap_request(&bytes), Ok((7, request)));
    assert_eq!(decode_bootstrap_request(&[&bytes[..], &[0]].concat()), Err(CodecError::TrailingBytes));
    assert_eq!(decode_bootstrap_request(&bytes[..bytes.len() - 1]), Err(CodecError::Truncated));
    // An ordinary connection and a sign-in cannot make it.
    assert_eq!(decode_request(&bytes).map(|_| ()), Err(CodecError::BadKind(63)));
    assert_eq!(decode_opening(&bytes).map(|_| ()), Err(CodecError::BadKind(63)));

    let sized = |name: usize, csr: usize| BootstrapRequest::EnrollService { device_name: "n".repeat(name), csr: vec![9; csr] };
    for (name, csr, fits) in
        [(MAX_DEVICE_NAME, MAX_CSR, true), (0, 8, false), (MAX_DEVICE_NAME + 1, 8, false), (4, 0, false), (4, MAX_CSR + 1, false)]
    {
        assert_eq!(encode_bootstrap_request(1, &sized(name, csr)).is_ok(), fits, "name {name}, request {csr}");
    }
    // A length the encoder refuses is refused when it arrives, too.
    let empty_name = [&[63u8, 0, 0, 0, 7, 0, 0][..], &[0, 3, 1, 2, 3]].concat();
    assert_eq!(decode_bootstrap_request(&empty_name), Err(CodecError::FieldLength));
    let empty_csr = [&[63u8, 0, 0, 0, 7, 0, 4][..], b"host", &[0, 0]].concat();
    assert_eq!(decode_bootstrap_request(&empty_csr), Err(CodecError::FieldLength));
}
