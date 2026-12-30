//! An append-only file of records that survives a crash: after a power cut a reader sees each record whole or not at
//! all. The building block under the server's durable state. Task T140.
//!
//! On disk the file is a sequence of records, each `u32 len (big-endian) | len bytes | the 32-byte SHA-256 of those
//! bytes`. A record is valid when its whole frame is present, `len` is at most `MAX_RECORD`, and the hash matches.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

/// Largest record, in bytes.
pub const MAX_RECORD: usize = 1 << 20;

/// What a record takes in the file besides its own bytes.
const FRAME: usize = 4 + 32;
/// How many bytes `records_follow` hashes before it gives up.
const HASHED_AT_MOST: usize = 256 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalError {
    /// The file could not be opened, read, written or synced.
    Io(std::io::ErrorKind),
    /// A record longer than `MAX_RECORD` was refused; nothing was written.
    TooLarge,
    /// The record that starts at byte `at` of `size` is damaged, and it is not the last one: what follows it can still
    /// be read. Nothing was changed in the file. Task T508.
    Damaged { at: u64, size: u64 },
}

/// What starts at one place of a journal's bytes.
enum Found {
    /// A whole record: its bytes, and where the next one starts.
    Record(std::ops::Range<usize>, usize),
    /// The bytes end before the record does.
    Unfinished,
    /// Longer than `MAX_RECORD`, or not what its hash says.
    Damaged,
}

fn record_at(buf: &[u8], offset: usize) -> Found {
    // Need at least 4 bytes for the length field.
    let Some(&[a, b, c, d]) = buf.get(offset..offset + 4) else { return Found::Unfinished };
    let len = u32::from_be_bytes([a, b, c, d]) as usize;
    if len > MAX_RECORD {
        return Found::Damaged;
    }
    let data = offset + 4..offset + 4 + len;
    let end = data.end + 32;
    // The entire frame must be present in the buffer.
    let (Some(bytes), Some(hash)) = (buf.get(data.clone()), buf.get(data.end..end)) else { return Found::Unfinished };
    if Sha256::digest(bytes).as_slice() == hash { Found::Record(data, end) } else { Found::Damaged }
}

/// Whether what could not be read at the start of `rest` hides later records, so that it is damage and not a last write
/// that a crash cut short. Every record is on the disk before the next one is written, so such a write leaves less than
/// one record, with nothing after it. A damaged length can say that a record goes on past the end of the file; what
/// follows is therefore looked for byte by byte. Task T508.
pub(crate) fn records_follow(rest: &[u8]) -> bool {
    if rest.len() > MAX_RECORD + FRAME {
        return true;
    }
    let mut hashed = 0;
    for offset in 1..rest.len().saturating_sub(FRAME - 1) {
        match record_at(rest, offset) {
            Found::Record(..) => return true,
            Found::Unfinished => {}
            Found::Damaged => {
                let length = rest.get(offset..offset + 4).map_or(0, |b| b.iter().fold(0, |n, byte| n << 8 | usize::from(*byte)));
                hashed += if length > MAX_RECORD { 0 } else { length };
                // Never seen with a real journal. Refusing to go on loses nothing.
                if hashed > HASHED_AT_MOST {
                    return true;
                }
            }
        }
    }
    false
}

/// How many of a journal's bytes are whole records, when only the last record is unfinished: one that was being
/// written when the bytes were read. `Err` is the place of a record that is damaged. This is stricter than
/// `Journal::open`, which takes a damaged last record for a write that a crash cut short. Task T489.
pub fn whole_records(buf: &[u8]) -> Result<usize, usize> {
    let mut offset = 0;
    while offset < buf.len() {
        match record_at(buf, offset) {
            Found::Record(_, end) => offset = end,
            Found::Unfinished if !records_follow(&buf[offset..]) => break,
            Found::Unfinished | Found::Damaged => return Err(offset),
        }
    }
    Ok(offset)
}

/// A record as it stands in the file.
pub(crate) fn frame(record: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(FRAME + record.len());
    frame.extend_from_slice(&(record.len() as u32).to_be_bytes());
    frame.extend_from_slice(record);
    frame.extend_from_slice(&Sha256::digest(record));
    frame
}

pub struct Journal {
    file: File,
    len: usize,
    size: u64,
    cut: u64,
}

impl Journal {
    /// Open the journal at `path`, creating an empty file if there is none. Every valid record is read from the start,
    /// in order. A last record that is incomplete, longer than `MAX_RECORD`, or whose hash does not match (a write torn by
    /// a crash) is cut off the file, so later appends follow the last valid record. When whole records follow such a
    /// place it is `Damaged`, and the file stays as it is. Returns the journal and the records read.
    pub fn open(path: &Path) -> Result<(Journal, Vec<Vec<u8>>), JournalError> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        // A new journal is readable by its owner only (Unix), like the other files of the data directory.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path).map_err(|e| JournalError::Io(e.kind()))?;

        let mut buf = Vec::new();
        file.read_to_end(&mut buf).map_err(|e| JournalError::Io(e.kind()))?;

        let mut records: Vec<Vec<u8>> = Vec::new();
        let mut offset: usize = 0;

        while let Found::Record(data, end) = record_at(&buf, offset) {
            records.push(buf[data].to_vec());
            offset = end;
        }

        let cut = (buf.len() - offset) as u64;
        if cut > 0 {
            if records_follow(&buf[offset..]) {
                return Err(JournalError::Damaged { at: offset as u64, size: buf.len() as u64 });
            }
            // Truncate the file to the end of the last valid record.
            file.set_len(offset as u64).map_err(|e| JournalError::Io(e.kind()))?;
            file.sync_data().map_err(|e| JournalError::Io(e.kind()))?;
        }

        // Position the file handle at the end so that subsequent appends are sequential.
        file.seek(SeekFrom::End(0)).map_err(|e| JournalError::Io(e.kind()))?;

        let size: u64 = records.iter().map(|r| (4 + r.len() + 32) as u64).sum();
        let len = records.len();

        Ok((Journal { file, len, size, cut }, records))
    }

    /// How many bytes of an unfinished last record `open` cut off.
    pub fn cut_at_open(&self) -> u64 {
        self.cut
    }

    /// Append one record and sync it to disk (`File::sync_data`) before returning. An empty record is allowed.
    /// `TooLarge` above `MAX_RECORD`, and nothing is written. A failed write or sync is `Io`, and the file is cut back to
    /// its size before the call, so the journal stays appendable.
    pub fn append(&mut self, record: &[u8]) -> Result<(), JournalError> {
        if record.len() > MAX_RECORD {
            return Err(JournalError::TooLarge);
        }

        if let Err(e) = self.file.write_all(&frame(record)).and_then(|()| self.file.sync_data()) {
            // Cut off whatever part of the frame reached the file, so the next append does not follow a torn record
            // (which the next open would truncate, taking every later record with it).
            let _ = self.file.set_len(self.size);
            let _ = self.file.seek(SeekFrom::End(0));
            return Err(JournalError::Io(e.kind()));
        }

        self.len += 1;
        self.size += (4 + record.len() + 32) as u64;

        Ok(())
    }

    /// The records written after the first `records`, which take `from` bytes. `None` when this file does not have so many
    /// there: it is another one (task T578).
    pub(crate) fn since(&mut self, from: u64, records: usize) -> Result<Option<Vec<Vec<u8>>>, JournalError> {
        let mut buf = Vec::new();
        let read = self.file.seek(SeekFrom::Start(from)).and_then(|_| self.file.read_to_end(&mut buf));
        self.file.seek(SeekFrom::End(0)).map_err(|e| JournalError::Io(e.kind()))?;
        read.map_err(|e| JournalError::Io(e.kind()))?;
        let (mut found, mut offset) = (Vec::new(), 0);
        while let Found::Record(data, end) = record_at(&buf, offset) {
            found.push(buf[data].to_vec());
            offset = end;
        }
        Ok((from <= self.size && offset == buf.len() && records + found.len() == self.len).then_some(found))
    }

    /// Go on in the journal at `new` instead: add the records `since` to it, and give it the name `at` of this one, in one step.
    /// `new` has as many records as this one had before those (task T578).
    pub(crate) fn move_to(&mut self, new: &Path, at: &Path, since: &[Vec<u8>]) -> Result<(), JournalError> {
        let moved = || -> std::io::Result<(File, u64)> {
            let mut file = OpenOptions::new().read(true).write(true).open(new)?;
            file.seek(SeekFrom::End(0))?;
            for record in since {
                file.write_all(&frame(record))?;
            }
            file.sync_all()?;
            let size = file.metadata()?.len();
            std::fs::rename(new, at)?;
            // What is written from here on must not be lost with the new name.
            #[cfg(unix)]
            File::open(at.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new(".")))?.sync_all()?;
            Ok((file, size))
        };
        (self.file, self.size) = moved().map_err(|e| JournalError::Io(e.kind()))?;
        Ok(())
    }

    /// How many records the journal holds (read at open plus appended since).
    pub fn len(&self) -> usize {
        self.len
    }

    /// The file this journal has open, which is not the one at its path once something replaced that (T241).
    pub fn metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.file.metadata()
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The file's size in bytes: the sum over its records of `4 + len + 32`.
    pub fn size(&self) -> u64 {
        self.size
    }
}
