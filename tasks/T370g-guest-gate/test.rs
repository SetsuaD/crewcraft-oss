//! T370g: gate tokens (docs/plans/EXTERNAL-MEETINGS.md section 3.1). A gate is the path part of a guest link: it
//! proves this server made the link for this meeting and that the link has not expired, so the public guest listener
//! can close every other connection without answering. These tests check the relations a gate must keep: it opens
//! only with its own key, only for its own meeting, only before its expiry, and any change to it is refused.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_server_core::guest_gate::{GATE_LEN, GateError, GateKey};

const MEETING: u64 = 42;
/// 2027-01-15 15:00:00 UTC, in milliseconds.
const NOW: u64 = 1_800_025_200_000;
const HOUR: u64 = 60 * 60 * 1000;

fn key() -> GateKey {
    GateKey::from_bytes([7; 32])
}

fn base64url(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

#[test]
fn a_gate_opens_for_its_meeting_until_it_expires() {
    let key = key();
    let gate = key.mint(MEETING, NOW + HOUR);
    assert_eq!(gate.len(), GATE_LEN);
    assert!(gate.bytes().all(base64url), "a gate must be unpadded Base64url so it sits in a URL path unescaped");

    assert_eq!(key.check(&gate, NOW), Ok(MEETING));
    assert_eq!(key.check(&gate, NOW + HOUR - 1), Ok(MEETING));
    assert_eq!(key.check(&gate, NOW + HOUR), Err(GateError::Expired), "the expiry instant itself is too late");
    assert_eq!(key.check(&gate, NOW + 2 * HOUR), Err(GateError::Expired));

    // Every meeting gets its own gate, and so does every expiry of one meeting.
    let other = key.mint(MEETING + 1, NOW + HOUR);
    assert_ne!(gate, other);
    assert_eq!(key.check(&other, NOW), Ok(MEETING + 1));
    assert_ne!(gate, key.mint(MEETING, NOW + 2 * HOUR));
    // Large ids and expiries survive the round trip.
    let far = key.mint(u64::MAX, u64::MAX);
    assert_eq!(key.check(&far, NOW), Ok(u64::MAX));
}

#[test]
fn only_its_own_key_opens_a_gate() {
    let gate = key().mint(MEETING, NOW + HOUR);
    assert_eq!(GateKey::from_bytes([8; 32]).check(&gate, NOW), Err(GateError::Forged));
    let fresh = GateKey::generate();
    assert_eq!(fresh.check(&gate, NOW), Err(GateError::Forged));
    // A generated key makes gates that it, and only it, opens.
    let own = fresh.mint(MEETING, NOW + HOUR);
    assert_eq!(fresh.check(&own, NOW), Ok(MEETING));
    assert_eq!(key().check(&own, NOW), Err(GateError::Forged));
    // Two generated keys differ.
    assert_eq!(GateKey::generate().check(&own, NOW), Err(GateError::Forged));
}

#[test]
fn any_change_to_a_gate_is_refused() {
    let key = key();
    let gate = key.mint(MEETING, NOW + HOUR);
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    for position in 0..gate.len() {
        let mut bytes = gate.clone().into_bytes();
        let original = bytes[position];
        bytes[position] = *alphabet.iter().find(|&&c| c != original).unwrap();
        let changed = String::from_utf8(bytes).unwrap();
        // A changed character may only be refused; it may never open, least of all for another meeting.
        assert!(key.check(&changed, NOW).is_err(), "changing character {position} still opened the gate");
    }
}

#[test]
fn an_expired_forgery_is_a_forgery() {
    // The tag is checked before the expiry, so nobody learns from the answer whether a guessed gate was ever valid.
    let gate = GateKey::from_bytes([9; 32]).mint(MEETING, NOW - HOUR);
    assert_eq!(key().check(&gate, NOW), Err(GateError::Forged));
}

#[test]
fn malformed_gates_are_refused() {
    let key = key();
    let gate = key.mint(MEETING, NOW + HOUR);
    let mut padded = gate.clone();
    padded.push('=');
    let cases = [
        String::new(),
        gate[..GATE_LEN - 1].to_owned(),
        format!("{gate}A"),
        padded,
        gate.replace(|c: char| c == gate.chars().next().unwrap_or('A'), "+"),
        format!("/{}", &gate[1..]),
        "!".repeat(GATE_LEN),
        "é".repeat(GATE_LEN / 2),
    ];
    for case in cases {
        assert_eq!(key.check(&case, NOW), Err(GateError::Malformed), "{case:?} was not refused as malformed");
    }
}

#[test]
fn a_key_never_shows_its_bytes() {
    let shown = format!("{:?}", GateKey::from_bytes([0xAB; 32]));
    assert!(
        !shown.contains("171") && !shown.to_lowercase().contains("ab, ") && !shown.to_lowercase().contains("abab"),
        "the key's Debug showed its bytes: {shown}"
    );
}
