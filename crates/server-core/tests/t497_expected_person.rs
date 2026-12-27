//! T497: a person named before their first sign-in: one of the server's people without an account, until their first device,
//! or a reset, ends it; and who is told that they have not signed in yet. Fresh files under the temp directory and
//! synthetic values only.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::presence::{State, decode_presence};
use crewcraft_proto::request::{FEATURE_MORE, Request, encode_request};
use crewcraft_server_core::account_op::{AccountOp, decode_account_op, encode_account_op};
use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice, StoreError};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::new_room::{Accounts, People};
use crewcraft_server_core::room::Role;
use crewcraft_server_core::seal::ServiceKey;

const PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c3ludGhldGljc2FsdA$c3ludGhldGljLWhhc2gtZm9yLXRlc3RzLW9ubHk";
const T0: u64 = 1_800_000_000_000;
const A: &str = "a@example.com";
const B: &str = "b@example.com";
const UNUSED_TOTP: &[u8] = b"never-shown-secret-1";

fn path(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("crewcraft-t497-{name}-{}.journal", std::process::id()));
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
fn a_person_named_beforehand_becomes_one_with_their_first_device() {
    let p = path("expected");
    let mut s = AccountStore::create(&p, key()).unwrap();
    assert_eq!(s.expect_person("Bad Address"), Err(StoreError::NotCanonical));
    assert_eq!(s.expect_person(A), Ok(true));
    let before = size(&p);
    assert_eq!((s.expect_person(A), size(&p)), (Ok(false), before));
    drop(s);
    let mut s = AccountStore::open(&p, key()).unwrap();
    assert!(s.expects(A) && s.knows(A) && !s.knows(B));
    // It is not an account: nothing that asks for one takes them.
    assert!(!s.can_take_part(A, false) && s.person(A).is_none());
    assert_eq!(s.set_moderator(A, true), Err(StoreError::NoSuchPerson));

    invite(&mut s, A, 1);
    s.activate(device(1, true, Some(PHC)), T0 + 1).unwrap();
    assert!(!s.expects(A) && s.knows(A) && s.expected().next().is_none());
    assert_eq!(s.expect_person(A), Err(StoreError::PersonExists));
    let people = Accounts { store: &s, authorizer: false };
    assert!(people.includes(A) && !people.is_expected(A));
    // Someone whose devices were all revoked is not one of the people again because they were named once.
    s.revoke_device(A, 1).unwrap();
    assert!(!Accounts { store: &s, authorizer: false }.includes(A));
}

#[test]
fn those_to_come_are_found_in_order_among_the_others() {
    let mut s = AccountStore::create(&path("found"), key()).unwrap();
    for (n, email) in [(1, "b@example.org"), (2, "d@example.org")] {
        invite(&mut s, email, n);
        s.activate(device(n, true, Some(PHC)), T0 + 1).unwrap();
    }
    for email in ["a@example.org", "c@example.org", "e@example.org"] {
        s.expect_person(email).unwrap();
    }
    let people = Accounts { store: &s, authorizer: true };
    assert_eq!(people.find("@", "d@example.org").people, ["a@example.org", "b@example.org", "c@example.org", "e@example.org"]);
    assert_eq!(people.expected(), ["a@example.org", "c@example.org", "e@example.org"]);
    // A reset takes them back.
    s.reset_person("c@example.org").unwrap();
    assert!(!s.knows("c@example.org"));
}

#[test]
fn the_record_reads_back() {
    let op = AccountOp::PersonExpected { email: A.into() };
    let bytes = encode_account_op(&op).unwrap();
    assert_eq!(decode_account_op(&bytes), Ok(op));
    assert!((0..bytes.len()).all(|cut| decode_account_op(&bytes[..cut]).is_err()));
}

#[test]
fn whoever_shares_a_room_with_them_sees_that_they_have_yet_to_come() {
    let mut store = AccountStore::create(&path("shown"), key()).unwrap();
    store.expect_person(B).unwrap();
    store.expect_person("c@example.com").unwrap();
    let rooms = path("shown-rooms");
    let mut server = DurableServer::open(&rooms).unwrap();
    let room = server.create_room(A, "Workshop").unwrap();
    server.add_member(&room, A, B, Role::Member).unwrap();
    let people = Accounts { store: &store, authorizer: false };
    let mut shown = |features: u64| {
        let mut connection = Connection::with_features(A, FEATURE_MORE);
        let mut last = None;
        for request in [Request::MoreFeatures { features }, Request::Here { idle_s: 0, known: 0 }] {
            let out = connection.receive_durable_with(&mut server, &people, &encode(&encode_request(1, &request).unwrap()).unwrap(), T0).unwrap();
            let mut decoder = Decoder::new();
            decoder.push(&out);
            decoder.next_frame().unwrap().unwrap();
            last = decoder.next_frame().unwrap();
        }
        decode_presence(&last.unwrap()).unwrap().1.people
    };
    let told: Vec<_> = shown(more::ALL).into_iter().map(|(person, shown)| (person, shown.state)).collect();
    assert_eq!(told, [(B.to_owned(), State::NotYet)], "not somebody they share no room with");
    assert_eq!(shown(more::ALL & !more::NOT_YET), [], "an app from before would not know the state");
}
