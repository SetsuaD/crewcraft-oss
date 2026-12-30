//! Profile pictures (task T561, REQUIREMENTS 2.3 and 2.12): the small picture each person gives of themself.
//!
//! Owns: `Pictures`, a field of `Server`, which says whose picture has which SHA-256; the rules for one; `DurableServer::pictures`,
//! `picture`, `give_picture` and `drop_picture`; and the journal's record of them (`Op::Picture`). Called by `connection`, and by
//! the server program for its operator. The wire is `crewcraft_proto::pictures`.
//!
//! The bytes are in the file store with those of every other file (`DurableServer::referenced_hashes` names them), and go when no
//! file and no other picture has the same. They do not count for anybody's storage: one is small, and a new one replaces it.
//! Everybody with an account sees every picture, as they see every card (`directory`).

use std::collections::BTreeMap;

use crewcraft_proto::pictures::{MAX_PICTURE, MAX_PICTURED, MAX_SIDE};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

use crate::durable::{DurableError, DurableServer};
use crate::file_store::image_size;
use crate::new_room::People;
use crate::op::Op;
use crate::server::ServerError;

/// Why a person's picture was not changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureError {
    /// Not a JPEG or PNG file, or too large in bytes or pixels.
    BadPicture,
    /// This server keeps no files.
    NoStorage,
    /// The disk refused.
    Storage,
    Durable(DurableError),
}

/// The SHA-256 of each person's picture.
#[derive(Debug, Clone, Default)]
pub(crate) struct Pictures(BTreeMap<String, [u8; 32]>);

impl Pictures {
    pub(crate) fn keep(&mut self, person: &str, sha256: Option<[u8; 32]>) {
        match sha256 {
            Some(sha256) => self.0.insert(person.to_owned(), sha256),
            None => self.0.remove(person),
        };
    }

    /// The SHA-256 of every picture.
    pub(crate) fn hashes(&self) -> impl Iterator<Item = &[u8; 32]> {
        self.0.values()
    }
}

/// Whether a picture can be `bytes`.
fn fits(bytes: &[u8]) -> bool {
    let kind = [&[0xff, 0xd8, 0xff][..], b"\x89PNG\r\n\x1a\n"].iter().any(|start| bytes.starts_with(start));
    kind && bytes.len() <= MAX_PICTURE && image_size(bytes).is_some_and(|(width, height)| width.max(height) <= MAX_SIDE)
}

impl DurableServer {
    /// Those of `known` who have a picture, in order, each with a mark that changes with it: at most `MAX_PICTURED`.
    pub fn pictures(&self, known: &dyn People) -> Vec<(String, u64)> {
        let pictures = &self.server().pictures.0;
        let mark = |[a, b, c, d, e, f, g, h, ..]: &[u8; 32]| u64::from_be_bytes([*a, *b, *c, *d, *e, *f, *g, *h]);
        pictures
            .iter()
            .filter(|(person, _)| known.includes(person))
            .map(|(person, sha256)| (person.clone(), mark(sha256)))
            .take(MAX_PICTURED)
            .collect()
    }

    /// The picture of `person`; `None` when they are not one of `known`, have none, or it cannot be read.
    pub fn picture(&self, person: &str, known: &dyn People) -> Option<Vec<u8>> {
        let sha256 = self.server().pictures.0.get(person).filter(|_| known.includes(person))?;
        let bytes = self.file_store()?.read(sha256, 0, MAX_PICTURE).ok()?;
        // Cut short by the disk, it is no picture.
        (Sha256::digest(&bytes).as_slice() == sha256).then_some(bytes)
    }

    /// `person` has the picture `bytes` from now on; empty: none. Recorded only when it is another one than before, which takes
    /// one token from their bucket (`RateLimited`).
    pub fn give_picture(&mut self, person: &str, bytes: &[u8], now_ms: u64) -> Result<(), PictureError> {
        self.check_alive().map_err(PictureError::Durable)?;
        if !bytes.is_empty() && !fits(bytes) {
            return Err(PictureError::BadPicture);
        }
        let sha256: Option<[u8; 32]> = (!bytes.is_empty()).then(|| Sha256::digest(bytes).into());
        if self.server().pictures.0.get(person) == sha256.as_ref() {
            return Ok(());
        }
        if self.file_store().is_none() {
            return Err(PictureError::NoStorage);
        }
        if !self.server.take_token(person, now_ms) {
            return Err(PictureError::Durable(DurableError::Server(ServerError::RateLimited)));
        }
        if let (Some(sha256), Some(store)) = (&sha256, self.file_store()) {
            let mut upload = [0u8; 16];
            OsRng.fill_bytes(&mut upload);
            store.start(&upload).map_err(|_| PictureError::Storage)?;
            if store.write(&upload, 0, bytes).is_err() {
                store.discard(&upload);
                return Err(PictureError::Storage);
            }
            store.finish(&upload, bytes.len() as u64, sha256).map_err(|_| PictureError::Storage)?;
        }
        self.keep_picture(person, sha256).map_err(PictureError::Durable)
    }

    /// The operator takes the picture of `person` away. `Ok(false)` when they have none.
    pub fn drop_picture(&mut self, person: &str) -> Result<bool, DurableError> {
        self.check_alive()?;
        if !self.server().pictures.0.contains_key(person) {
            return Ok(false);
        }
        self.keep_picture(person, None).map(|()| true)
    }

    /// The record goes first and the bytes of the one before after it: what a crash in between leaves goes when the server starts.
    fn keep_picture(&mut self, person: &str, sha256: Option<[u8; 32]>) -> Result<(), DurableError> {
        self.record(&Op::Picture { person: person.to_owned(), sha256 })?;
        let before = self.server().pictures.0.get(person).copied();
        self.server.pictures.keep(person, sha256);
        if let Some(before) = before {
            self.remove_bytes(&[before]);
        }
        Ok(())
    }
}
