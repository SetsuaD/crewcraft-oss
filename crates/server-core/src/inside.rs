//! Reading a file an import names, and only from inside the import's own folder. Links are never followed: a folder on
//! the way that is a link could lead anywhere on the server.
//!
//! Owns: finding such a file ([`find`]) and opening it later ([`open`]). Called by: the bundle reader and the Teams
//! reader (`crewcraft-server`), and `import_media`, which stores the bytes.

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Why a name an import gives is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outside {
    /// Not a plain relative path (it is empty, absolute, or has `..` in it).
    NotPlain,
    /// A folder on the path is a link.
    LinkedFolder,
}

/// The regular file `relative` under `base`, or `None` when there is none (nothing there, or not a regular file: a link
/// as the last part is not one). `base` is a canonical path (`fs::canonicalize`), so [`open`] finds no link in it.
pub fn find(base: &Path, relative: &Path) -> Result<Option<PathBuf>, Outside> {
    let mut parts = relative.components().peekable();
    if parts.peek().is_none() || !relative.components().all(|part| matches!(part, Component::Normal(_))) {
        return Err(Outside::NotPlain);
    }
    let mut path = base.to_owned();
    while let Some(part) = parts.next() {
        path.push(part);
        let Ok(meta) = fs::symlink_metadata(&path) else { return Ok(None) };
        if parts.peek().is_none() {
            return Ok(meta.is_file().then_some(path));
        }
        // On Windows this is true for a junction as well.
        if meta.is_symlink() {
            return Err(Outside::LinkedFolder);
        }
    }
    Ok(None)
}

/// Open the regular file a [`find`] gave. On Linux every part of the path is opened without following links, so a folder
/// swapped for a link since then is refused and not followed.
#[cfg(target_os = "linux")]
pub fn open(path: &Path) -> io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, openat};

    let mut parts = path.components().peekable();
    let folder = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let first = if parts.next_if_eq(&Component::RootDir).is_some() { "/" } else { "." };
    let mut held = openat(CWD, first, folder, Mode::empty())?;
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else { return Err(io::ErrorKind::InvalidInput.into()) };
        if parts.peek().is_some() {
            held = openat(&held, name, folder, Mode::empty())?;
            continue;
        }
        // Not blocking, in case the file was swapped for a pipe.
        let file = File::from(openat(&held, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
        return if file.metadata()?.is_file() { Ok(file) } else { Err(io::ErrorKind::InvalidInput.into()) };
    }
    Err(io::ErrorKind::InvalidInput.into())
}

/// Open the regular file a [`find`] gave.
#[cfg(not(target_os = "linux"))]
pub fn open(path: &Path) -> io::Result<File> {
    File::open(path)
}
