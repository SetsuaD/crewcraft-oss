//! A meeting as a calendar file on this computer or phone, for a calendar of the person's own (task T532).
//!
//! Owns: writing it, never over a file that is there. Called by: `worker` and `meeting_commands`. Calls:
//! `crewcraft_client_core::invitation::entry` for what is in it.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;

use crewcraft_client_core::invitation::entry;
use crewcraft_proto::meeting::Meeting;

/// Write `meeting` to the new file `to`, with `place` as the room's name; `server` is the server's DNS name, which makes the
/// meeting's id unique among calendars. `to` is `None` when the system names no folder for it.
pub fn write(meeting: &Meeting, place: &str, server: &str, to: Option<PathBuf>) -> io::Result<PathBuf> {
    let to = to.ok_or(ErrorKind::NotFound)?;
    let now_ms = (crate::local_clock::clock().now_ms)();
    let text = entry(meeting, place, server, now_ms).map_err(|_| ErrorKind::InvalidData)?;
    let written = OpenOptions::new().write(true).create_new(true).open(&to)?.write_all(text.as_bytes());
    if let Err(error) = written {
        // Half a file would be a wrong one.
        let _ = std::fs::remove_file(&to);
        return Err(error);
    }
    Ok(to)
}
