//! What a person wrote and did not send, kept between runs of the app (task T435): the file `unsent-text` in the app's
//! data folder, next to the device record.
//!
//! Owns: the file's format, sealing it under the key that seals the device record, and when to write it (`Pace`).
//! Called by `app`. The file is only ever as readable as the record next to it: sealed where the record is sealed; in
//! the app's private storage on a phone, and for a person who opted out of the key store, protected by its
//! permissions. A file of the other kind, of another person or of another server is not used.
//!
//! Format: the line `crewcraft unsent v1`, then a 24-byte nonce and the sealed text (`device_store::seal_as`), or the
//! line `crewcraft unsent plain v1`, then the text. The text is JSON: `server` (the fingerprint of its root), `person`
//! (their address) and `rooms` (the unsent text by room name).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crewcraft_enroll::server_trust::RootFingerprint;
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use crate::device_store::{DeviceStore, StoreError, open_as, seal_as};
use crate::key_vault::VaultKey;

/// The file's name in the data folder.
pub const UNSENT_FILE: &str = "unsent-text";
const SEALED: &[u8] = b"crewcraft unsent v1\n";
const PLAIN: &[u8] = b"crewcraft unsent plain v1\n";
/// No file is longer than this, about 60 rooms of the longest message; the longest texts are left out first.
const MAX_FILE: usize = 1024 * 1024;
/// While someone types, the file is written once in this time.
const EVERY: Duration = Duration::from_secs(1);

/// The unsent text of one enrolled device.
pub struct UnsentFile {
    dir: PathBuf,
    profile: String,
    key: Option<VaultKey>,
    server: RootFingerprint,
}

impl UnsentFile {
    /// The file in `dir` for the device `store` holds as `profile`, enrolled at the server with this root. An error
    /// when `store` seals its records and its key cannot be had: then nothing is kept.
    pub fn new(dir: &Path, store: &DeviceStore, profile: &str, server: RootFingerprint) -> Result<Self, StoreError> {
        Ok(Self { dir: dir.to_owned(), profile: profile.to_owned(), key: store.sealing_key(profile)?, server })
    }

    /// What `person` had not sent, by room. A file that is somebody else's or cannot be read is gone afterwards.
    pub fn load(&self, person: &str) -> Vec<(String, String)> {
        let found = self.read().and_then(|text| self.decode(&text, person));
        if found.is_none() {
            self.clear();
        }
        found.unwrap_or_default()
    }

    /// Keep `rooms` as all that `person` has not sent. Best effort: a failure costs only the text after a restart.
    pub fn save(&self, person: &str, mut rooms: Vec<(&str, &str)>) {
        rooms.sort_by_key(|(_, text)| text.len());
        while !rooms.is_empty() {
            let map: Map<String, Value> = rooms.iter().map(|(room, text)| ((*room).to_owned(), Value::from(*text))).collect();
            let server = self.server.to_string();
            let text = Zeroizing::new(json!({ "server": server, "person": person, "rooms": map }).to_string());
            let bytes = match &self.key {
                Some(key) => seal_as(SEALED, key, &self.profile, text.as_bytes()).ok(),
                None => Some([PLAIN, text.as_bytes()].concat()),
            };
            match bytes {
                Some(bytes) if bytes.len() <= MAX_FILE => {
                    if self.replace(&bytes).is_err() {
                        self.clear();
                    }
                    return;
                }
                _ => drop(rooms.pop()),
            }
        }
        self.clear();
    }

    /// Nothing is kept any more.
    pub fn clear(&self) {
        let _ = fs::remove_file(self.dir.join(UNSENT_FILE));
    }

    fn read(&self) -> Option<Zeroizing<Vec<u8>>> {
        let path = self.dir.join(UNSENT_FILE);
        if !fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut bytes = Zeroizing::new(Vec::new());
        File::open(&path).ok()?.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() > MAX_FILE {
            return None;
        }
        match &self.key {
            Some(key) => open_as(SEALED, key, &self.profile, &bytes),
            None => bytes.strip_prefix(PLAIN).map(|text| Zeroizing::new(text.to_vec())),
        }
    }

    fn decode(&self, text: &[u8], person: &str) -> Option<Vec<(String, String)>> {
        let value: Value = serde_json::from_slice(text).ok()?;
        if value.get("server")?.as_str()? != self.server.to_string() || value.get("person")?.as_str()? != person {
            return None;
        }
        let rooms = value.get("rooms")?.as_object()?;
        rooms.iter().map(|(room, text)| Some((room.clone(), text.as_str()?.to_owned()))).collect()
    }

    /// A new owner-only file, renamed over the old one.
    fn replace(&self, bytes: &[u8]) -> std::io::Result<()> {
        let temporary = self.dir.join(format!(".{UNSENT_FILE}.{}.tmp", std::process::id()));
        let _ = fs::remove_file(&temporary);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let written = options.open(&temporary).and_then(|mut file| file.write_all(bytes));
        let renamed = written.and_then(|()| fs::rename(&temporary, self.dir.join(UNSENT_FILE)));
        if renamed.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        renamed
    }
}

/// When the file is written while someone types.
#[derive(Debug, Default)]
pub struct Pace {
    /// `Window::unsent_changes` as last written.
    written: u64,
    /// When what changed since is written.
    due: Option<Instant>,
}

impl Pace {
    /// Whether to write now that `changes` changes were made; else, if some wait, how long. `hurry` when the app may
    /// not get another chance. No changes at all is a window nobody has typed in: there is nothing to write from it.
    pub fn look(&mut self, changes: u64, now: Instant, hurry: bool) -> Result<bool, Duration> {
        if changes == 0 || changes == self.written {
            *self = Self { written: changes, due: None };
            return Ok(false);
        }
        let due = *self.due.get_or_insert(now + EVERY);
        if now < due && !hurry {
            return Err(due - now);
        }
        *self = Self { written: changes, due: None };
        Ok(true)
    }
}
