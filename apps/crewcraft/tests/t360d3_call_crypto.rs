//! T360d3: the app's call keys (docs/CALLS.md): three people in a call publish their call keys and seal their sender
//! keys to each other through a stand-in for the server's relay; everyone opens everyone else's key and decrypts their
//! SFrame frames; when one leaves, the others rotate to a new key id the one who left never receives. Someone who comes
//! back, or goes on with another device, is heard again.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft::call_crypto::{CallCrypto, Send};
use crewcraft_sframe::{CipherSuite, Key, decrypt};

const CALL: u64 = 7;

/// The server's relay for one call: published keys, and boxes by (recipient, sender, kid).
#[derive(Default)]
struct Relay {
    keys: BTreeMap<String, [u8; 32]>,
    boxes: BTreeMap<(String, String, u64), Vec<u8>>,
}

impl Relay {
    fn boxes_for(&self, me: &str) -> BTreeMap<(String, u64), Vec<u8>> {
        self.boxes.iter().filter(|((to, _, _), _)| to == me).map(|((_, from, kid), sealed)| ((from.clone(), *kid), sealed.clone())).collect()
    }

    fn take(&mut self, from: &str, sends: Vec<Send>) {
        for send in sends {
            match send {
                Send::Publish(key) => {
                    if self.keys.insert(from.to_owned(), key).is_some_and(|before| before != key) {
                        self.boxes.retain(|(to, by, _), _| to != from && by != from);
                    }
                }
                Send::Seal { to, kid, sealed } => {
                    self.boxes.insert((to, from.to_owned(), kid), sealed);
                }
            }
        }
    }

    fn leave(&mut self, person: &str) {
        self.keys.remove(person);
        self.boxes.retain(|(to, from, _), _| to != person && from != person);
    }
}

/// Run steps until nobody has anything left to send.
fn settle(relay: &mut Relay, people: &mut [(&str, &mut CallCrypto)]) {
    for _ in 0..4 {
        for (name, crypto) in people.iter_mut() {
            let sends = crypto.step(&relay.keys, &relay.boxes_for(name)).unwrap();
            relay.take(name, sends);
        }
    }
}

fn can_read(reader: &CallCrypto, sender: &CallCrypto, from: &str) -> bool {
    let frame = Key::new(CipherSuite::Aes128GcmSha256, sender.sending_kid(), sender.sender_key()).unwrap().encrypt(0, b"", b"audio").unwrap();
    let Some(key) = reader.received_key(from, sender.sending_kid()) else { return false };
    let key = Key::new(CipherSuite::Aes128GcmSha256, sender.sending_kid(), key).unwrap();
    decrypt(|kid| (kid == sender.sending_kid()).then_some(&key), b"", &frame).is_ok()
}

#[test]
fn everyone_gets_everyone_elses_key_and_a_leaver_is_rotated_out() {
    let mut relay = Relay::default();
    let (mut ana, mut bo, mut cy) =
        (CallCrypto::new(CALL, "ana").unwrap(), CallCrypto::new(CALL, "bo").unwrap(), CallCrypto::new(CALL, "cy").unwrap());
    settle(&mut relay, &mut [("ana", &mut ana), ("bo", &mut bo), ("cy", &mut cy)]);
    assert_eq!(ana.received_from(), vec!["bo", "cy"]);
    assert_eq!(bo.received_from(), vec!["ana", "cy"]);
    assert!(can_read(&bo, &ana, "ana") && can_read(&cy, &ana, "ana") && can_read(&ana, &cy, "cy"));
    // Nothing more to send once settled: each key was published and sealed once.
    assert!(ana.step(&relay.keys, &relay.boxes_for("ana")).unwrap().is_empty());

    // Cy leaves: Ana and Bo rotate to key id 2, sealed only to each other.
    relay.leave("cy");
    settle(&mut relay, &mut [("ana", &mut ana), ("bo", &mut bo)]);
    assert_eq!((ana.sending_kid(), bo.sending_kid()), (2, 2));
    assert!(can_read(&bo, &ana, "ana") && can_read(&ana, &bo, "bo"));
    assert!(cy.received_key("ana", 2).is_none());
    assert!(!relay.boxes.keys().any(|(to, _, _)| to == "cy"), "nothing is sealed to Cy any more");
}

/// Bo is in the call again with new keys, whose ids start at 1 again: `gap` when Ana sees him gone in between.
fn back_again(gap: bool) {
    let mut relay = Relay::default();
    let (mut ana, mut bo) = (CallCrypto::new(CALL, "ana").unwrap(), CallCrypto::new(CALL, "bo").unwrap());
    settle(&mut relay, &mut [("ana", &mut ana), ("bo", &mut bo)]);
    let old = ana.received_key("bo", 1).unwrap().to_vec();
    // What Ana's app holds of the server's view is not cleared when Bo leaves: his old box is still there.
    let old_box = relay.boxes_for("ana");
    if gap {
        relay.leave("bo");
        let sends = ana.step(&relay.keys, &old_box).unwrap();
        relay.take("ana", sends);
        assert!(ana.received_from().is_empty(), "nobody else is there");
    }
    let mut again = CallCrypto::new(CALL, "bo").unwrap();
    let sends = again.step(&relay.keys, &relay.boxes_for("bo")).unwrap();
    relay.take("bo", sends);
    let sends = ana.step(&relay.keys, &old_box).unwrap();
    assert!(ana.received_from().is_empty(), "his old key is not his new one");
    relay.take("ana", sends);
    settle(&mut relay, &mut [("ana", &mut ana), ("bo", &mut again)]);
    assert_eq!(again.sending_kid(), 1);
    assert_ne!(ana.received_key("bo", 1).unwrap(), old);
    assert!(can_read(&ana, &again, "bo") && can_read(&again, &ana, "ana"));
    assert!(!can_read(&bo, &ana, "ana"), "Ana's key was not made anew");
}

#[test]
fn someone_who_comes_back_is_heard_again() {
    back_again(true);
}

#[test]
fn another_device_takes_the_call_over_once() {
    back_again(false);

    let mut relay = Relay::default();
    let (mut first, mut second) = (CallCrypto::new(CALL, "ana").unwrap(), CallCrypto::new(CALL, "ana").unwrap());
    settle(&mut relay, &mut [("ana", &mut first)]);
    settle(&mut relay, &mut [("ana", &mut second), ("ana", &mut first)]);
    assert!(first.replaced() && !second.replaced());
    let before = relay.keys.clone();
    settle(&mut relay, &mut [("ana", &mut first), ("ana", &mut second)]);
    assert_eq!(relay.keys, before, "the two devices take the call from each other");
    // Also when the second one has left: this device does not come back into the call by itself.
    relay.leave("ana");
    assert!(first.step(&relay.keys, &BTreeMap::new()).unwrap().is_empty());
}

#[test]
fn a_server_that_forgot_the_keys_does_not_cost_anybody_their_voice() {
    let mut relay = Relay::default();
    let (mut ana, mut bo) = (CallCrypto::new(CALL, "ana").unwrap(), CallCrypto::new(CALL, "bo").unwrap());
    settle(&mut relay, &mut [("ana", &mut ana), ("bo", &mut bo)]);
    // It restarts. Ana sees an empty call; Bo looks only after Ana is in it again, and sees no change.
    relay = Relay::default();
    for _ in 0..2 {
        let sends = ana.step(&relay.keys, &BTreeMap::new()).unwrap();
        relay.take("ana", sends);
    }
    settle(&mut relay, &mut [("bo", &mut bo), ("ana", &mut ana)]);
    assert!(can_read(&ana, &bo, "bo") && can_read(&bo, &ana, "ana"));
    assert_eq!(ana.received_from(), vec!["bo"]);
}

#[test]
fn the_key_is_published_again_when_the_server_forgot_it() {
    let mut relay = Relay::default();
    let mut ana = CallCrypto::new(CALL, "ana").unwrap();
    let first = ana.step(&relay.keys, &BTreeMap::new()).unwrap();
    assert!(matches!(first.as_slice(), [Send::Publish(_)]));
    relay.take("ana", first);
    assert!(ana.step(&relay.keys, &BTreeMap::new()).unwrap().is_empty());
    // A server restart forgets call keys: the next step publishes again.
    relay.keys.clear();
    assert!(matches!(ana.step(&relay.keys, &BTreeMap::new()).unwrap().as_slice(), [Send::Publish(_)]));
}
