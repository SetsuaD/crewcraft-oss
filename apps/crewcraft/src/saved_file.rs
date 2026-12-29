//! What a computer does with a file that was saved from a room (task T514): it is marked as received from somebody else,
//! as browsers and mail programs do, and can be opened with the system's own program or shown in its folder.
//!
//! Opening a file runs whatever the system has for it, and the file came from another person. So only documents, pictures,
//! sound and video that hold no program are opened (`opens`); for everything else there is the folder.

use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

/// The kinds of files that are opened, by the end of the name in lower case. Not on it, on purpose: programs and scripts;
/// shortcuts; web pages and SVG, which a browser would run as a local page; archives; and the office formats that can hold
/// macros, also the old `doc`, `xls` and `ppt`.
const OPENS: [&str; 41] = [
    "pdf", "txt", "log", "md", "csv", "rtf", // text
    "docx", "xlsx", "pptx", "odt", "ods", "odp", // office
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", // pictures
    "mp3", "m4a", "aac", "wav", "ogg", "oga", "opus", "flac", "wma", // sound
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "mpg", "mpeg", // video
];

/// Whether CrewCraft opens a file of this name.
pub fn opens(path: &Path) -> bool {
    let kind = path.extension().and_then(|kind| kind.to_str()).map(str::to_ascii_lowercase);
    kind.is_some_and(|kind| OPENS.contains(&kind.as_str()))
}

/// Mark the file as received from somebody else, so the system and its programs take care with it: Windows and Office open
/// it protected, macOS checks a program before its first start. Linux has no such mark. False when it could not be marked,
/// as on a drive without room for it; the app then does not offer to open it.
pub fn mark(path: &Path) -> bool {
    if cfg!(windows) {
        // Zone 3 is the internet.
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n").is_ok()
    } else if cfg!(target_os = "macos") {
        let mark = Command::new("/usr/bin/xattr").args(["-w", "com.apple.quarantine", "0081;00000000;CrewCraft;"]).arg(path).status();
        mark.is_ok_and(|status| status.success())
    } else {
        true
    }
}

/// What to do with a saved file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    /// Open it with the program the system has for it.
    Open,
    /// Open it though `opens` refuses its kind: CrewCraft wrote it itself (a meeting's calendar file, T532).
    OpenOwn,
    /// Show the folder it is in, with the file chosen where the system can do that.
    Folder,
}

/// Opens a saved file or its folder; on a computer `view`.
pub type Viewer = Arc<dyn Fn(&Path, View) -> io::Result<()> + Send + Sync>;

/// Hand a saved file to the system. The path is one argument and never goes through a shell. `NotFound` when the file is no
/// longer there, `InvalidInput` for one that `opens` refuses.
pub fn view(path: &Path, view: View) -> io::Result<()> {
    if !path.is_absolute() || !path.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    if view == View::Open && !opens(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    command(path, view).spawn().map(|_| ())
}

#[cfg(windows)]
fn command(path: &Path, view: View) -> Command {
    use std::os::windows::process::CommandExt;
    match view {
        View::Open | View::OpenOwn => {
            let mut command = Command::new("rundll32.exe");
            command.arg("url.dll,FileProtocolHandler").arg(path);
            command
        }
        View::Folder => {
            // Explorer wants quotes around the path only, not around the whole argument. A path here holds none itself.
            let mut chosen = std::ffi::OsString::from("/select,\"");
            chosen.push(path);
            chosen.push("\"");
            let mut command = Command::new("explorer.exe");
            command.raw_arg(chosen);
            command
        }
    }
}

#[cfg(not(windows))]
fn command(path: &Path, view: View) -> Command {
    let mut command = Command::new(if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" });
    match view {
        View::Open | View::OpenOwn => command.arg(path),
        View::Folder if cfg!(target_os = "macos") => command.arg("-R").arg(path),
        View::Folder => command.arg(path.parent().unwrap_or(path)),
    };
    command
}
