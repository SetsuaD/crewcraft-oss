//! The entry as a file in the person's own folder (Linux, the BSDs, macOS).
//!
//! Owns: reading, writing and removing that one file. It is written whole under another name and then renamed, so a
//! desktop never reads half an entry, and a link left at its name is replaced, not written through. Called by:
//! `Autostart`. Calls: the standard library.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Whether `file` says exactly `wanted`.
pub fn is(file: &Path, wanted: &str) -> Result<bool, String> {
    match fs::symlink_metadata(file) {
        Ok(found) if !found.is_file() || found.len() != wanted.len() as u64 => return Ok(false),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(problem(file, &error)),
    }
    match fs::read(file) {
        Ok(found) => Ok(found == wanted.as_bytes()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(problem(file, &error)),
    }
}

pub fn write(file: &Path, wanted: &str) -> Result<(), String> {
    let folder = file.parent().ok_or("the entry has no folder")?;
    fs::create_dir_all(folder).map_err(|error| problem(folder, &error))?;
    let draft = folder.join(format!(".crewcraft-autostart-{}.tmp", std::process::id()));
    let written = fs::write(&draft, wanted).and_then(|()| fs::rename(&draft, file));
    if written.is_err() {
        let _ = fs::remove_file(&draft);
    }
    written.map_err(|error| problem(file, &error))
}

pub fn remove(file: &Path) -> Result<(), String> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(problem(file, &error)),
        _ => Ok(()),
    }
}

fn problem(path: &Path, error: &std::io::Error) -> String {
    format!("{}: {error}", path.display())
}
