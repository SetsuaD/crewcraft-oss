//! `backup` and `restore`: a checked copy of the data directory. Task T489.
//!
//! Owns: what is copied and in which order, and the check of the copy. A backup is itself a data directory, so
//! restoring is the same copy the other way, and copying a backup is also how an old one is checked.
//! Called by: `main.rs`, and `export` for the new folder. Calls: `LabInstallation::open` on the copy, never on the source.
//!
//! The server may go on running. What messages need only ever grows: journals and the audit log are appended to, and a
//! finished file is stored before the record that names it and never changes. Only a file no message carries is ever
//! removed (T530), and the copy is not checked for those. So the copy takes the rooms first, then
//! the accounts, then the rest, and the files last: nothing in the copy can refer to something that is not in it. What
//! was being written at the end of a journal at that moment was not yet confirmed to anyone, and is left out.
//!
//! The source is only read. The copy is made beside its final name (`<name>.part`) and gets that name only once it
//! opens as a server's data, so a folder with the name asked for is always one that was checked.

use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crewcraft_server_core::file_store::{PARTIAL, hex};
use crewcraft_server_core::journal;
use sha2::{Digest, Sha256};

use crate::audit_file::{self, AUDIT_FILE};
use crate::erase;
use crate::health::PROBE_FILE;
use crate::lab_installation::{ACCOUNTS, FILES, LabInstallation, ROOMS};
use crate::lab_state::LOCK_FILE;
use crate::server_install;

/// The control socket's name (`control`, which only exists on Unix).
const CONTROL_SOCKET: &str = "control.sock";
/// Folders inside folders, at most: a link that leads back to a folder above it ends here.
const MAX_DEPTH: usize = 8;
pub(crate) const CHUNK: usize = 1 << 20;

/// What a finished copy holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Copied {
    pub rooms: usize,
    /// The uploaded files that messages refer to.
    pub files: usize,
    pub bytes: u64,
    /// Journals whose last record was unfinished, and how many bytes of it were left out.
    pub unfinished: Vec<(String, usize)>,
    /// Where the rooms' journal is damaged, and how many bytes from there on were left out (`Damage::LeaveOut`, T508).
    pub from_damage: Option<(usize, usize)>,
    /// The uploaded files that are missing or damaged, by their path in the folder. Everything else is in the copy.
    pub damaged: Vec<String>,
}

/// What to do about a rooms' journal that is damaged. The accounts' journal is never taken in part: what is missing could
/// be that somebody was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Damage {
    /// No copy.
    Refuse,
    /// Copy what comes before it.
    LeaveOut,
}

pub(crate) fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn named(what: &str, path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{what} {}: {error}", path.display()))
}

/// Copy the data directory `from` to the new directory `to`, and check the copy. `to` appears only when the copy opened;
/// after an error there is nothing of it left.
pub fn copy(from: &Path, to: &Path, damage: Damage, now_ms: u64) -> io::Result<Copied> {
    // Says first whether `from` is a server's data at all.
    server_install::read_config(from).map_err(|error| named("no server's data in", from, &error))?;
    new_folder(from, to, |part| fill(from, part, damage, now_ms))
}

/// Make the new folder `to`, which cannot be inside `from`, with what `fill` puts in it. It has another name until `fill`
/// is done; after an error there is nothing of it left.
pub(crate) fn new_folder<T>(from: &Path, to: &Path, fill: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    let name = to.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the new folder needs a name"))?;
    let parent = to.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let parent = parent.canonicalize().map_err(|error| named("cannot use", parent, &error))?;
    if parent.starts_with(from.canonicalize()?) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the new folder cannot be inside the folder it copies"));
    }
    let to = parent.join(name);
    let mut part = name.to_owned();
    part.push(".part");
    let part = parent.join(part);
    for (path, why) in [(&to, "exists already, and nothing in it was changed"), (&part, "is left from a copy that was interrupted; remove it first")]
    {
        if fs::symlink_metadata(path).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} {why}", path.display())));
        }
    }
    create_dir(&part)?;
    let filled = fill(&part).and_then(|filled| {
        fs::rename(&part, &to)?;
        sync_dir(&parent)?;
        Ok(filled)
    });
    if filled.is_err() {
        let _ = fs::remove_dir_all(&part);
    }
    filled
}

fn fill(from: &Path, to: &Path, damage: Damage, now_ms: u64) -> io::Result<Copied> {
    let mut copied = Copied::default();
    for (name, damage) in [(ROOMS, damage), (ACCOUNTS, Damage::Refuse)] {
        copy_journal(name, &from.join(name), &to.join(name), damage, &mut copied)?;
    }
    let mut rest: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(from)? {
        rest.push(entry?.path());
    }
    // The files go last, in whichever order the disk lists them.
    rest.sort_by_key(|path| path.file_name() == Some(OsStr::new(FILES)));
    for path in rest {
        let Some(name) = path.file_name() else { continue };
        if [ROOMS, ACCOUNTS, LOCK_FILE, CONTROL_SOCKET, PROBE_FILE, erase::FOLDER].iter().any(|skip| name == OsStr::new(skip)) {
            continue;
        }
        if name == OsStr::new(AUDIT_FILE) {
            copied.bytes += copy_audit_log(&path, &to.join(name))?;
        } else {
            copy_entry(&path, &to.join(name), 0, &mut copied)?;
        }
    }
    sync_dir(to)?;

    audit_file::read(to)?;
    let root = server_install::root_sha256(to)?;
    let opened = LabInstallation::open(to, root, now_ms).map_err(|error| invalid(format!("the copy does not open: {error:?}")))?;
    copied.rooms = opened.rooms.room_count();
    let mut files: Vec<[u8; 32]> = opened.rooms.needed_hashes().into_iter().collect();
    files.sort_unstable();
    copied.files = files.len();
    drop(opened);
    let store = to.join(FILES);
    for hash in files {
        let name = hex(&hash);
        if !sha256_of(&store.join(&name[..2]).join(&name)).is_ok_and(|found| found == hash) {
            copied.damaged.push(format!("{FILES}/{}/{name}", &name[..2]));
        }
    }
    Ok(copied)
}

/// Copy a journal up to its last whole record.
fn copy_journal(name: &str, from: &Path, to: &Path, damage: Damage, copied: &mut Copied) -> io::Result<()> {
    let bytes = fs::read(from).map_err(|error| named("cannot read", from, &error))?;
    let (whole, damaged) = match journal::whole_records(&bytes) {
        Ok(whole) => (whole, false),
        Err(at) if damage == Damage::LeaveOut => (at, true),
        Err(at) => {
            return Err(invalid(format!("{name} is damaged at byte {at} of {}: what was written after that cannot be read", bytes.len())));
        }
    };
    copied.bytes += whole as u64;
    if damaged {
        copied.from_damage = Some((whole, bytes.len() - whole));
    } else if whole < bytes.len() {
        copied.unfinished.push((name.to_owned(), bytes.len() - whole));
    }
    write_new(to, &bytes[..whole])
}

/// Copy the audit log up to its last whole line.
fn copy_audit_log(from: &Path, to: &Path) -> io::Result<u64> {
    let bytes = fs::read(from).map_err(|error| named("cannot read", from, &error))?;
    let whole = bytes.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
    write_new(to, &bytes[..whole])?;
    Ok(whole as u64)
}

/// Copy a file, or a folder with everything in it. What a link leads to is copied, so that the copy stands alone.
fn copy_entry(from: &Path, to: &Path, depth: usize, copied: &mut Copied) -> io::Result<()> {
    let metadata = match fs::metadata(from) {
        Ok(metadata) => metadata,
        // A file the running server just replaced or removed. What the copy needs is missed when it is opened.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(named("cannot read", from, &error)),
    };
    if metadata.is_file() {
        let mut source = File::open(from).map_err(|error| named("cannot read", from, &error))?;
        let mut target = new_file(to)?;
        copied.bytes += io::copy(&mut source, &mut target).map_err(|error| named("cannot copy", from, &error))?;
        return target.sync_all();
    }
    if !metadata.is_dir() {
        return Err(invalid(format!("{} is neither a file nor a folder", from.display())));
    }
    if depth == MAX_DEPTH {
        return Err(invalid(format!("{} is too deep inside the folder", from.display())));
    }
    create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        // Uploads in progress come and go while the server runs, and it drops them when it starts.
        if depth == 0 && entry.file_name() == OsStr::new(PARTIAL) && from.file_name() == Some(OsStr::new(FILES)) {
            continue;
        }
        copy_entry(&entry.path(), &to.join(entry.file_name()), depth + 1, copied)?;
    }
    sync_dir(to)
}

fn sha256_of(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0; CHUNK];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&chunk[..read]);
    }
}

/// A new folder only its owner can use (Unix), as the data directory is.
pub(crate) fn create_dir(path: &Path) -> io::Result<()> {
    let builder = &mut DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
    builder.create(path).map_err(|error| named("cannot make", path, &error))
}

/// A new file only its owner can read (Unix). The data directory lets nobody else in either, whatever its files say.
pub(crate) fn new_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map_err(|error| named("cannot make", path, &error))
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = new_file(path)?;
    file.write_all(bytes).map_err(|error| named("cannot write", path, &error))?;
    file.sync_all()
}

#[cfg(unix)]
pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}
