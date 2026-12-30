//! `erase-removed`: what deleted and removed messages said goes from the server's disk. Task T578.
//!
//! Owns: the folder this works in, the steps an operator's command asks for, their lines in the audit log, and the sentence an
//! operator reads when one is refused. Called by `main.rs`, and by `control` for a running server. Calls
//! `crewcraft_server_core::erase`, which says what goes and proves that the rest stays.
//!
//! The new journal is made from a copy, by the command and not by the server, which goes on meanwhile and then only adds what
//! was written since. Lines in the audit log, each before what it says is done, or it is not done:
//! - `erase.begin`
//! - `erase.journal <SHA-256> to <SHA-256> <n> messages`: of `rooms.journal` as it was read, and as it is written again. The one can
//!   have had more after it, and that follows in the other too.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::erase::{EraseError, GoOnError, Rewritten, rewrite};
use crewcraft_server_core::file_store::hex;
use crewcraft_server_core::journal;

use crate::audit_file::operator_name;
use crate::backup::{create_dir, invalid, named, new_file};
use crate::lab_installation::ROOMS;
use crate::service_admin::Record;

/// The folder in the data directory. A backup leaves it out.
pub(crate) const FOLDER: &str = "erasing";
const LOCK: &str = "lock";
const COPY: &str = "copy.journal";
const NEW: &str = "new.journal";

/// One run of the command. No other works on the same data meanwhile, and neither journal of it stays behind.
pub struct Work {
    folder: PathBuf,
    _lock: File,
}

impl Work {
    pub fn begin(data: &Path) -> io::Result<Self> {
        if !fs::symlink_metadata(data.join(ROOMS)).is_ok_and(|file| file.is_file()) {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("no server's data in {}", data.display())));
        }
        let folder = data.join(FOLDER);
        match fs::symlink_metadata(&folder) {
            Ok(there) if there.is_dir() => {}
            Ok(_) => return Err(invalid(format!("{} is not a folder", folder.display()))),
            Err(_) => create_dir(&folder)?,
        }
        let path = folder.join(LOCK);
        let lock = OpenOptions::new().write(true).create(true).truncate(false).open(&path).map_err(|error| named("cannot open", &path, &error))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(io::ErrorKind::WouldBlock, "erase-removed is running already"),
            TryLockError::Error(error) => error,
        })?;
        let work = Self { folder, _lock: lock };
        // Of a run that was cut off.
        work.clean();
        Ok(work)
    }

    fn clean(&self) {
        for name in [COPY, NEW] {
            let _ = fs::remove_file(self.folder.join(name));
        }
    }

    /// Make the new journal. `None` when there is nothing to erase.
    pub fn rewrite(&self, data: &Path) -> io::Result<Option<Rewritten>> {
        let path = data.join(ROOMS);
        let bytes = fs::read(&path).map_err(|error| named("cannot read", &path, &error))?;
        // A running server may be writing the last record.
        let whole = journal::whole_records(&bytes).map_err(|at| invalid(format!("{ROOMS} is damaged at byte {at}; nothing was changed")))?;
        let copy = self.folder.join(COPY);
        new_file(&copy)?.write_all(&bytes[..whole]).map_err(|error| named("cannot write", &copy, &error))?;
        drop(bytes);
        rewrite(&copy, &self.folder.join(NEW)).map_err(|error| match error {
            EraseError::Read(error) => invalid(format!("{ROOMS} does not open: {error:?}; nothing was changed")),
            EraseError::Write(kind) => io::Error::new(kind, format!("the new journal cannot be written: {kind}; nothing was changed")),
            EraseError::Differs => {
                invalid("the new journal did not say the same as the old one, so nothing was changed; please report this".to_owned())
            }
        })
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.clean();
    }
}

/// Write in the audit log that this begins, and remove the files of deleted messages. Returns how many.
pub fn files(rooms: &mut DurableServer, record: Record<'_>) -> Result<usize, String> {
    let written = record.audit.record(&operator_name(), &["erase.begin"], record.now_ms);
    written.map_err(|error| format!("nothing was erased, because the audit entry could not be written: {error}"))?;
    rooms.drop_deleted_files().map_err(|error| format!("the room store refused: {error:?}"))
}

/// Let the server go on in the new journal, once the audit log has it.
pub fn go_on(rooms: &mut DurableServer, record: Record<'_>, data: &Path, new: &Rewritten) -> Result<(), String> {
    let [was, is] = [new.was.sha256, new.is.sha256].map(|sum| hex(&sum));
    let written = record.audit.record(&operator_name(), &["erase.journal", &was, "to", &is, &new.messages.to_string(), "messages"], record.now_ms);
    written.map_err(|error| format!("the words were not erased, because the audit entry could not be written: {error}"))?;
    let gone_on = rooms.go_on_in(&data.join(FOLDER).join(NEW), &data.join(ROOMS), new.was.length, new.records);
    gone_on.map_err(|error| match error {
        GoOnError::Other => "the words were not erased: the server's journal is not the one that was read. Run it again.".to_owned(),
        GoOnError::Held => "the words were not erased: something was put on hold meanwhile. Run it again.".to_owned(),
        GoOnError::Durable(error) => format!("the room store refused: {error:?}"),
    })
}
