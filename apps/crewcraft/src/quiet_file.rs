//! When this computer shows no notifications (task T444), kept between runs of the app: the file `quiet.toml` in the app's
//! data folder.
//!
//! Owns: reading the file into the window at the start, and writing what the person changes there; its format is `crewcraft_desktop_ui::quiet`'s. Called by `app`. The file is plain
//! text that a person may write by hand before the app starts, and holds nothing about anyone.

use std::io::ErrorKind;
use std::path::Path;

use crewcraft_desktop_ui::Window;
use crewcraft_desktop_ui::quiet::{MAX_QUIET_BYTES, QuietTimes};

/// The file's name in the data folder.
pub const QUIET_FILE: &str = "quiet.toml";

/// Give `window` the times in `dir`. A file that is not used is a problem to tell the person, and there are no quiet hours.
pub fn start(window: &mut Window, dir: &Path) -> Result<(), String> {
    let times = load(dir);
    window.set_quiet_times(*times.as_ref().unwrap_or(&QuietTimes::default()));
    times.map(drop)
}

/// Keep what the person changed in `window` since the last call.
pub fn keep(window: &mut Window, dir: &Path) -> Result<(), String> {
    let Some(times) = window.take_quiet_times() else { return Ok(()) };
    crate::unsent_file::replace(dir, QUIET_FILE, times.to_file().as_bytes())
        .map_err(|error| format!("Your quiet hours hold until CrewCraft closes: they could not be saved ({error})."))
}

/// The times in `dir`, or the defaults without a file; else why the file is not used, in words for the person.
fn load(dir: &Path) -> Result<QuietTimes, String> {
    let path = dir.join(QUIET_FILE);
    match std::fs::metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(QuietTimes::default()),
        Ok(meta) if !meta.is_file() || meta.len() > MAX_QUIET_BYTES as u64 => {
            return Err(format!("{QUIET_FILE} is not a file of at most {MAX_QUIET_BYTES} bytes, so your quiet hours are off."));
        }
        _ => {}
    }
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{QUIET_FILE} could not be read ({error}), so your quiet hours are off."))?;
    QuietTimes::from_file(&text).map_err(|error| format!("{QUIET_FILE} was not used, so your quiet hours are off: {error}"))
}
