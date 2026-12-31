//! Uploaded files that no message carries (task T530), nor a library (T541).
//!
//! Owns: which files those are, and removing one that stays so for `KEPT_MS`. A file is uploaded before its message is
//! posted, so one is left whenever somebody gives up a message, or their connection goes in between. It counts against
//! their storage and nobody can see it or remove it. The server program asks `drop_unposted` again and again (`later` in
//! `crewcraft-server`).

use std::collections::{HashMap, HashSet};

use crate::durable::{DurableError, DurableServer};
use crate::import::ARCHIVE_OWNER;
use crate::op::Op;

/// How long a file may wait for its message: a message somebody began before a long weekend still has its files.
pub const KEPT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// How often the files are looked at.
pub const LOOK_MS: u64 = 60 * 60 * 1000;

/// When each file was first seen without a message. The journal does not say when a file was uploaded, so the time starts
/// again when the server does: a file is kept longer then, never shorter.
#[derive(Debug, Default)]
pub(crate) struct Unposted {
    looked_ms: Option<u64>,
    since: HashMap<[u8; 16], u64>,
}

impl DurableServer {
    /// Whether `file` is recorded, and no message carries it: not one that was posted, deleted or imported, nor one that
    /// waits to be sent (task T487), nor one in a library (task T541).
    pub(crate) fn is_unposted(&self, file: &[u8; 16]) -> bool {
        self.files.get(file).is_some_and(|record| record.uploader != ARCHIVE_OWNER)
            && !self.attached.contains_key(file)
            && !self.detached.contains(file)
            && !self.server().later.has_file(file)
    }

    /// Remove the files that no message carried for `KEPT_MS`, and return how many. Their record goes first and their
    /// bytes after it, unless another file has the same: what a crash in between leaves goes when the server starts.
    /// Files are looked at every `LOOK_MS`, however often this is called.
    pub fn drop_unposted(&mut self, now_ms: u64) -> Result<usize, DurableError> {
        if self.unposted.looked_ms.is_some_and(|looked| now_ms.saturating_sub(looked) < LOOK_MS) {
            return Ok(0);
        }
        self.unposted.looked_ms = Some(now_ms);
        let found: HashSet<[u8; 16]> = self.files.keys().filter(|file| self.is_unposted(file)).copied().collect();
        self.unposted.since.retain(|file, _| found.contains(file));
        let mut dropped = 0;
        for file in found {
            let since = *self.unposted.since.entry(file).or_insert(now_ms);
            if now_ms.saturating_sub(since) < KEPT_MS {
                continue;
            }
            self.drop_file(file)?;
            dropped += 1;
        }
        Ok(dropped)
    }

    /// `file`, which no message has, is gone, with its bytes unless another file has the same.
    pub(crate) fn drop_file(&mut self, file: [u8; 16]) -> Result<(), DurableError> {
        self.record(&Op::DropFile { file })?;
        self.unposted.since.remove(&file);
        self.detached.remove(&file);
        if let Some(gone) = self.files.remove(&file) {
            self.remove_bytes(&[gone.sha256]);
        }
        Ok(())
    }

    /// The SHA-256 of the bytes messages, pictures and stickers need: `referenced_hashes` without those only unposted files have. A
    /// backup made while the server removes such a file is whole without its bytes.
    pub fn needed_hashes(&self) -> HashSet<[u8; 32]> {
        let needed = self.files.iter().filter(|(file, _)| !self.is_unposted(file)).map(|(_, record)| &record.sha256);
        needed.chain(self.server().pictures.hashes()).chain(self.server().stickers.hashes()).copied().collect()
    }
}
