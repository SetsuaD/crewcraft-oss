//! T435: the file that keeps what a person wrote and did not send, over real files and an in-process key store: who gets
//! it back, that a copy of it tells nothing, and that it does not grow without end.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crewcraft::device_store::DeviceStore;
use crewcraft::key_vault::{KEY_BYTES, KeyVault, MemoryVault};
use crewcraft::unsent_file::{Pace, UNSENT_FILE, UnsentFile};
use crewcraft_enroll::server_trust::RootFingerprint;

const ANA: &str = "ana@example.org";
const PROFILE: &str = "default";

type Rooms = Vec<(String, String)>;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nth = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("crewcraft-t435-{}-{nth}", std::process::id())))
    }

    fn file(&self) -> PathBuf {
        self.0.join(UNSENT_FILE)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn server(root: &str) -> RootFingerprint {
    RootFingerprint::from_der(root.as_bytes())
}

/// The file of a store that seals with `key`, for a device at the server "one".
fn sealed(scratch: &Scratch, key: u8) -> UnsentFile {
    let vault = MemoryVault::new();
    vault.store(PROFILE, &[key; KEY_BYTES]).unwrap();
    let store = DeviceStore::open_sealed(&scratch.0, vault.shared()).unwrap();
    UnsentFile::new(&scratch.0, &store, PROFILE, server("one")).unwrap()
}

fn plain(scratch: &Scratch, root: &str) -> UnsentFile {
    UnsentFile::new(&scratch.0, &DeviceStore::open(&scratch.0).unwrap(), PROFILE, server(root)).unwrap()
}

fn owned(rooms: &[(&str, &str)]) -> Rooms {
    rooms.iter().map(|(room, text)| ((*room).to_owned(), (*text).to_owned())).collect()
}

#[test]
fn a_person_gets_their_text_back_and_a_copy_of_the_file_tells_nothing() {
    let scratch = Scratch::new();
    let file = sealed(&scratch, 1);
    let rooms = [("general", "half a thought\nand \"more\""), ("plans", "très secret")];
    file.save(ANA, rooms.to_vec());
    assert_eq!(sealed(&scratch, 1).load(ANA), owned(&rooms), "as after a restart");
    let bytes = fs::read(scratch.file()).unwrap();
    for word in ["half a thought", "general", ANA] {
        assert!(!bytes.windows(word.len()).any(|window| window == word.as_bytes()), "{word} is in the clear");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(scratch.file()).unwrap().permissions().mode() & 0o077, 0);
    }
    file.save(ANA, Vec::new());
    assert!(!scratch.file().exists(), "everything was sent");
}

#[test]
fn nobody_else_gets_it_and_then_it_is_gone() {
    let scratch = Scratch::new();
    let rooms = [("general", "for Ana's eyes")];
    // Somebody else on this device; the same person at another server; another key; a changed byte; a file that is not
    // sealed where the store seals.
    let other_person = || sealed(&scratch, 1).load("bo@example.org");
    let other_server = || {
        plain(&scratch, "one").save(ANA, rooms.to_vec());
        plain(&scratch, "two").load(ANA)
    };
    let other_key = || sealed(&scratch, 2).load(ANA);
    let changed = || {
        let mut bytes = fs::read(scratch.file()).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(scratch.file(), bytes).unwrap();
        sealed(&scratch, 1).load(ANA)
    };
    let not_sealed = || {
        plain(&scratch, "one").save(ANA, rooms.to_vec());
        sealed(&scratch, 1).load(ANA)
    };
    let cases: [(&str, &dyn Fn() -> Rooms); 5] =
        [("person", &other_person), ("server", &other_server), ("key", &other_key), ("byte", &changed), ("kind", &not_sealed)];
    for (what, load) in cases {
        sealed(&scratch, 1).save(ANA, rooms.to_vec());
        assert_eq!(load(), [], "{what}");
        assert!(!scratch.file().exists(), "{what}");
    }
}

#[test]
fn without_the_key_nothing_is_kept_in_the_clear() {
    let scratch = Scratch::new();
    let vault = MemoryVault::new();
    vault.set_unavailable(true);
    let store = DeviceStore::open_sealed(&scratch.0, vault.shared()).unwrap();
    assert!(UnsentFile::new(&scratch.0, &store, PROFILE, server("one")).is_err());
}

#[test]
fn a_text_too_long_to_keep_does_not_cost_the_others() {
    let scratch = Scratch::new();
    let file = sealed(&scratch, 1);
    let pasted = "x".repeat(2 * 1024 * 1024);
    file.save(ANA, vec![("general", &pasted), ("plans", "short")]);
    assert_eq!(file.load(ANA), owned(&[("plans", "short")]));
}

#[test]
fn typing_writes_once_in_a_while_and_leaving_at_once() {
    let mut pace = Pace::default();
    let start = Instant::now();
    assert_eq!(pace.look(0, start, true), Ok(false), "nothing was written yet, so an older file is left alone");
    let wait = pace.look(1, start, false).unwrap_err();
    let left = pace.look(2, start + wait / 2, false).unwrap_err();
    assert!(left < wait, "more typing does not put it off");
    assert_eq!(pace.look(3, start + wait, false), Ok(true));
    assert_eq!(pace.look(3, start + wait * 9, false), Ok(false), "written already");
    assert_eq!(pace.look(4, start + wait * 9, true), Ok(true));
    assert!(pace.look(5, start + wait * 9, false).is_err_and(|left| left > Duration::ZERO));
    // The session ended and the window forgot everything: that is not a change to keep, and counting starts anew.
    assert_eq!(pace.look(0, start + wait * 9, true), Ok(false));
    assert_eq!(pace.look(4, start + wait * 9, true), Ok(true));
}
