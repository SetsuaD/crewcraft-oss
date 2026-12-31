//! One person's keys for one call (docs/CALLS.md end-to-end encryption, task T360d3): a state machine with no I/O, driven by
//! what the server last said about the call (its participants' call keys and the boxes sealed to this person), and
//! returning the requests to send.
//!
//! Owns: this device's call key pair for one call, its current sender key and key id, which participants it was
//! sealed to, and the keys others sealed to it. Rules: publish the call key whenever the server's list does not show
//! it; seal the current sender key to every other participant once; when anyone leaves, rotate (a new sender key
//! under the next key id, sealed again to everyone still there), so the person who left never gets it; open every box
//! sealed to this person once. Someone who shows another call key left and came back, or went on with another device:
//! they start anew, their key ids included, so nothing of theirs from before is kept. When that is this person, this
//! device is no longer the one in the call ([`CallCrypto::replaced`]). What is done with a picture's frames is in [`Sealed`] and [`PictureSender`]. Called by the app's worker (`apps/crewcraft/src/worker.rs`); calls
//! `crewcraft_sframe::seal`.

mod pictures;

use std::collections::{BTreeMap, BTreeSet};

use crewcraft_proto::guest::{is_guest, key_name};
use crewcraft_sframe::Error;
use crewcraft_sframe::seal::{CallKeyPair, open, seal};
use rand_core::{OsRng, RngCore};
use zeroize::Zeroizing;

pub use pictures::{Picture, PictureKeys, PictureSender, SUITE, Sealed, Shown, is_keyframe};

/// What a step asks the worker to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Send {
    /// `CallKey`: this device's call public key.
    Publish([u8; 32]),
    /// `CallSeal`: the current sender key, sealed to `to`.
    Seal { to: String, kid: u64, sealed: Vec<u8> },
}

/// The context a sender key is sealed under: the call, who sends, and the key id, so a box opens nowhere else.
pub fn context(call: u64, from: &str, kid: u64) -> String {
    format!("crewcraft call {call} from {from} kid {kid}")
}

fn random_key() -> Result<Zeroizing<[u8; 32]>, Error> {
    let mut key = Zeroizing::new([0u8; 32]);
    OsRng.try_fill_bytes(&mut key[..]).map_err(|_| Error::BadKey)?;
    Ok(key)
}

/// One person's keys for one call.
pub struct CallCrypto {
    call: u64,
    me: String,
    pair: CallKeyPair,
    kid: u64,
    sender_key: Zeroizing<[u8; 32]>,
    sealed_to: BTreeSet<String>,
    /// Who else is in the call.
    others: BTreeSet<String>,
    /// The last call key of everybody who was ever in it.
    known: BTreeMap<String, [u8; 32]>,
    received: BTreeMap<(String, u64), Zeroizing<Vec<u8>>>,
    /// The boxes tried, opened or not: each is tried once.
    tried: BTreeMap<(String, u64), Vec<u8>>,
    /// The server showed this device's call key as this person's; and later another one.
    shown: bool,
    replaced: bool,
}

impl std::fmt::Debug for CallCrypto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallCrypto").field("call", &self.call).field("kid", &self.kid).field("received", &self.received.len()).finish_non_exhaustive()
    }
}

impl CallCrypto {
    /// Fresh keys for `me` in `call`: a new call key pair and a first sender key (key id 1).
    pub fn new(call: u64, me: &str) -> Result<Self, Error> {
        Ok(Self {
            call,
            me: me.to_owned(),
            pair: CallKeyPair::generate()?,
            kid: 1,
            sender_key: random_key()?,
            sealed_to: BTreeSet::new(),
            others: BTreeSet::new(),
            known: BTreeMap::new(),
            received: BTreeMap::new(),
            tried: BTreeMap::new(),
            shown: false,
            replaced: false,
        })
    }

    pub fn call(&self) -> u64 {
        self.call
    }

    /// What a key from `from`, whose call key is `key`, is sealed to `to` under. A guest is told no address of anybody in
    /// the organization, so what is sealed to one names its sender by the call key (task T370k).
    fn context_for(&self, to: &str, from: &str, key: Option<&[u8; 32]>, kid: u64) -> String {
        match key.filter(|_| is_guest(to)) {
            Some(key) => context(self.call, &key_name(key), kid),
            None => context(self.call, from, kid),
        }
    }

    /// One step from the server's view of the call: `keys`, every participant's call key; `boxes`, the sender keys
    /// sealed to me by (sender, kid). Returns what to send, in order.
    pub fn step(&mut self, keys: &BTreeMap<String, [u8; 32]>, boxes: &BTreeMap<(String, u64), Vec<u8>>) -> Result<Vec<Send>, Error> {
        let mut out = Vec::new();
        let mine = keys.get(&self.me);
        if mine == Some(&self.pair.public_key()) {
            self.shown = true;
        } else if self.replaced || (self.shown && mine.is_some()) {
            // Publishing again would only take the call back from the other device, and that one from this, for ever.
            self.replaced = true;
            return Ok(out);
        } else {
            out.push(Send::Publish(self.pair.public_key()));
        }
        let now: BTreeSet<String> = keys.keys().filter(|person| **person != self.me).cloned().collect();
        let mut anew = false;
        for (person, key) in keys.iter().filter(|(person, _)| **person != self.me) {
            if self.known.insert(person.clone(), *key).is_some_and(|before| before != *key) {
                self.received.retain(|(from, _), _| from != person);
                anew = true;
            }
        }
        // Someone left, for good or to come back: a new sender key they will never get, or not get as who they were.
        if anew || self.others.iter().any(|person| !now.contains(person)) {
            self.kid += 1;
            self.sender_key = random_key()?;
            self.sealed_to.clear();
        }
        self.others = now;
        for person in &self.others {
            if self.sealed_to.contains(person) {
                continue;
            }
            let Some(public) = keys.get(person) else { continue };
            // A participant's key that cannot be sealed to (a low-order point) is skipped, not fatal.
            let under = self.context_for(person, &self.me, Some(&self.pair.public_key()), self.kid);
            if let Ok(sealed) = seal(public, under.as_bytes(), &self.sender_key[..]) {
                out.push(Send::Seal { to: person.clone(), kid: self.kid, sealed });
                self.sealed_to.insert(person.clone());
            }
        }
        for ((from, kid), sealed) in boxes {
            let id = (from.clone(), *kid);
            if self.tried.insert(id.clone(), sealed.clone()).as_ref() == Some(sealed) {
                continue;
            }
            // One that does not open was sealed to an old key, or changed on its way.
            if let Ok(key) = open(&self.pair, self.context_for(&self.me, from, keys.get(from), *kid).as_bytes(), sealed) {
                self.received.insert(id, key);
            }
        }
        Ok(out)
    }

    /// Whether this person is in the call with another device now, so this one is out of it.
    pub fn replaced(&self) -> bool {
        self.replaced
    }

    /// The key id this person sends under now.
    pub fn sending_kid(&self) -> u64 {
        self.kid
    }

    /// This person's current sender key, for the media pipeline.
    pub fn sender_key(&self) -> &[u8] {
        &self.sender_key[..]
    }

    /// The sender key `from` sealed to me under `kid`, if it arrived.
    pub fn received_key(&self, from: &str, kid: u64) -> Option<&[u8]> {
        self.received.get(&(from.to_owned(), kid)).map(|key| &key[..])
    }

    /// Every sender key that reached me from someone in the call, by person and key id.
    pub fn received(&self) -> BTreeMap<String, BTreeMap<u64, Zeroizing<Vec<u8>>>> {
        let mut all: BTreeMap<String, BTreeMap<u64, Zeroizing<Vec<u8>>>> = BTreeMap::new();
        for ((from, kid), key) in self.received.iter().filter(|((from, _), _)| self.others.contains(from)) {
            all.entry(from.clone()).or_default().insert(*kid, key.clone());
        }
        all
    }

    /// The people in the call whose sender key reached me (any key id), sorted.
    pub fn received_from(&self) -> Vec<String> {
        self.others.iter().filter(|person| self.received.keys().any(|(from, _)| from == *person)).cloned().collect()
    }
}
