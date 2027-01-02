//! The server's stickers (task T641): pictures with a name that everybody with an account can put in a message.
//!
//! Owns: `Stickers`, a field of `Server`; the rules for one; `DurableServer::stickers`, `add_sticker` and `remove_sticker`;
//! and the journal's record of them (`Op::Sticker`). Called by `connection`. The wire is `crewcraft_proto::stickers`.
//!
//! A sticker is made from a picture in a message or library, and is a file of its own from then on: it stays when that message
//! goes. The bytes are in the file store with those of every other file (`DurableServer::referenced_hashes` names them), and
//! count for nobody's storage. Everybody can read one (`durable::DurableServer::download`) and take a copy of it for a message
//! (`library`).

use std::collections::BTreeMap;

use crewcraft_proto::stickers::{Kind, MAX_EACH, MAX_STICKER, MAX_STICKERS, Sticker, name_of};
use rand_core::{OsRng, RngCore};

use crate::durable::{DurableError, DurableServer, StoredFile};
use crate::library::LibraryError;
use crate::new_room::People;
use crate::op::Op;
use crate::server::ServerError;

/// Why the stickers were not changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickerError {
    /// There is no such sticker, or no such file in a message or library the person can read.
    NotFound,
    /// The file is not a PNG, JPEG, GIF or WebP picture, or too large.
    BadPicture,
    BadName,
    NameTaken,
    /// The same picture is one already.
    Same,
    /// There are too many, or too many of this person's.
    Full,
    /// Somebody else added it.
    NotAllowed,
    NoStorage,
    Durable(DurableError),
}

/// One sticker, as the journal has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub(crate) by: String,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) sha256: [u8; 32],
    pub(crate) size: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// Every sticker, by its file.
#[derive(Debug, Clone, Default)]
pub(crate) struct Stickers(BTreeMap<[u8; 16], Kept>);

impl Stickers {
    pub(crate) fn keep(&mut self, file: [u8; 16], kept: Option<Kept>) {
        match kept {
            Some(kept) => self.0.insert(file, kept),
            None => self.0.remove(&file),
        };
    }

    pub(crate) fn sha256(&self, file: &[u8; 16]) -> Option<&[u8; 32]> {
        self.0.get(file).map(|kept| &kept.sha256)
    }

    /// The sticker as a file that can be copied into a message.
    pub(crate) fn as_file(&self, file: &[u8; 16]) -> Option<StoredFile> {
        let kept = self.0.get(file)?;
        Some(StoredFile {
            room: String::new(),
            uploader: kept.by.clone(),
            sha256: kept.sha256,
            size: kept.size.into(),
            name: kept.name.clone(),
            image: Some((kept.width, kept.height)),
        })
    }

    /// The SHA-256 of every sticker.
    pub(crate) fn hashes(&self) -> impl Iterator<Item = &[u8; 32]> {
        self.0.values().map(|kept| &kept.sha256)
    }
}

/// Whether `user` may take a sticker of `by` away.
fn may_remove(user: &str, by: &str, people: &dyn People) -> bool {
    user == by || people.moderates(user)
}

impl DurableServer {
    /// Every sticker, by name, as `user` sees them.
    pub fn stickers(&self, user: &str, people: &dyn People) -> Vec<Sticker> {
        let listed = |(file, kept): (&[u8; 16], &Kept)| Sticker {
            file: *file,
            name: kept.name.clone(),
            kind: kept.kind,
            by: kept.by.clone(),
            size: kept.size,
            width: kept.width,
            height: kept.height,
            may_remove: may_remove(user, &kept.by, people),
        };
        let mut stickers: Vec<Sticker> = self.server().stickers.0.iter().map(listed).collect();
        stickers.sort_by_cached_key(|sticker| sticker.name.to_lowercase());
        stickers
    }

    /// `user` makes a sticker called `name` of the picture `source`, which they can read in a message or library.
    pub fn add_sticker(&mut self, user: &str, source: &[u8; 16], name: &str, now_ms: u64) -> Result<(), StickerError> {
        self.check_alive().map_err(StickerError::Durable)?;
        let name = name_of(name).ok_or(StickerError::BadName)?;
        let stored = self.readable_file(user, source).map_err(|error| match error {
            LibraryError::Durable(error) => StickerError::Durable(error),
            _ => StickerError::NotFound,
        })?;
        let (sha256, image) = (stored.sha256, stored.image);
        let size = u32::try_from(stored.size).ok().filter(|size| u64::from(*size) <= MAX_STICKER);
        let (Some(size), Some((width, height))) = (size, image) else { return Err(StickerError::BadPicture) };
        let stickers = &self.server().stickers.0;
        let lower = name.to_lowercase();
        if stickers.values().any(|kept| kept.sha256 == sha256) {
            return Err(StickerError::Same);
        }
        if stickers.values().any(|kept| kept.name.to_lowercase() == lower) {
            return Err(StickerError::NameTaken);
        }
        if stickers.len() >= MAX_STICKERS || stickers.values().filter(|kept| kept.by == user).count() >= MAX_EACH {
            return Err(StickerError::Full);
        }
        let start = self.file_store().ok_or(StickerError::NoStorage)?.read(&sha256, 0, 16).map_err(|_| StickerError::NoStorage)?;
        let kind = Kind::of(&start).ok_or(StickerError::BadPicture)?;
        let mut file = [0u8; 16];
        OsRng.fill_bytes(&mut file);
        let kept = Kept { by: user.to_owned(), name: name.to_owned(), kind, sha256, size, width, height };
        self.change_sticker(user, file, Some(kept), now_ms)
    }

    /// `user` takes a sticker away. Messages that have a copy of it keep theirs.
    pub fn remove_sticker(&mut self, user: &str, file: &[u8; 16], people: &dyn People, now_ms: u64) -> Result<(), StickerError> {
        self.check_alive().map_err(StickerError::Durable)?;
        let kept = self.server().stickers.0.get(file).ok_or(StickerError::NotFound)?;
        if !may_remove(user, &kept.by, people) {
            return Err(StickerError::NotAllowed);
        }
        let sha256 = kept.sha256;
        self.change_sticker(user, *file, None, now_ms)?;
        self.remove_bytes(&[sha256]);
        Ok(())
    }

    /// Record the change, which takes one token from the person's bucket (`RateLimited`).
    fn change_sticker(&mut self, user: &str, file: [u8; 16], kept: Option<Kept>, now_ms: u64) -> Result<(), StickerError> {
        if !self.server.take_token(user, now_ms) {
            return Err(StickerError::Durable(DurableError::Server(ServerError::RateLimited)));
        }
        self.record(&Op::Sticker { file, actor: user.to_owned(), now_ms, kept: kept.clone() }).map_err(StickerError::Durable)?;
        self.server.stickers.keep(file, kept);
        Ok(())
    }
}
