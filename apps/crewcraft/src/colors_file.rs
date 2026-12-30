//! The colors (task T470) and the size of everything (T575) the person chose in the app, kept between runs: the file `my-colors.toml` in the app's data folder.
//!
//! Owns: reading the file and writing what the person changes; its format is `crewcraft_desktop_ui::appearance::Choice`'s.
//! Called by `app`. It is a file of its own because `appearance.toml` is an installer's or an organization's to write: a new
//! version of that one leaves the person's choice alone. Plain text that a person may write by hand; it holds nothing about
//! anyone.

use std::io::ErrorKind;
use std::path::Path;

use crewcraft_desktop_ui::Window;
use crewcraft_desktop_ui::appearance::{Choice, MAX_SETTINGS_BYTES};

/// The file's name in the data folder.
pub const COLORS_FILE: &str = "my-colors.toml";

/// What the person chose, from `dir`; nothing without a file. Else why the file is not used, in words for the person.
pub fn load(dir: &Path) -> Result<Choice, String> {
    let path = dir.join(COLORS_FILE);
    match std::fs::metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Choice::default()),
        Ok(meta) if !meta.is_file() || meta.len() > MAX_SETTINGS_BYTES as u64 => {
            return Err(format!("{COLORS_FILE} is not a file of at most {MAX_SETTINGS_BYTES} bytes, so the look you chose is not used."));
        }
        _ => {}
    }
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{COLORS_FILE} could not be read ({error}), so the look you chose is not used."))?;
    Choice::from_file(&text).map_err(|error| format!("{COLORS_FILE} was not used: {error}."))
}

/// Keep what the person chose in `window` since the last call.
pub fn keep(window: &mut Window, dir: &Path) -> Result<(), String> {
    let Some(choice) = window.take_colors() else { return Ok(()) };
    crate::unsent_file::replace(dir, COLORS_FILE, choice.to_file().as_bytes())
        .map_err(|error| format!("The look you chose holds until CrewCraft closes: it could not be saved ({error})."))
}
