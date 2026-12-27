//! Start with the system (REQUIREMENTS 2.10): the entry that makes the desktop app start when its person signs in to
//! the computer. Task T355.
//!
//! Owns: where that entry is on each system and what it says (`entry`). Windows: the value `CrewCraft` under the
//! person's own `Run` key. Linux and the BSDs: `crewcraft.desktop` in the XDG autostart folder. macOS: a launch agent
//! in the person's `Library/LaunchAgents`. Each is the person's own setting: nothing is written for other accounts,
//! and nothing needs elevation. The phones have no such entry, so `Autostart::for_this_app` refuses there.
//! Called by: the desktop app's tray menu and its `start-with-system` command. Calls: `winreg` on Windows, the
//! standard library elsewhere.
//!
//! "On" means an entry that starts this program. An entry left by a copy of the app in another place reads as off,
//! and turning it on points it here. Turning it off removes the entry whatever it says.

pub mod entry;
#[cfg(not(windows))]
mod file;
#[cfg(windows)]
mod windows;

use std::path::PathBuf;

/// The entry for one program.
#[derive(Debug)]
pub struct Autostart {
    /// What the entry must say to count as on.
    wanted: String,
    /// The entry's file.
    #[cfg(not(windows))]
    file: PathBuf,
}

impl Autostart {
    /// The entry for the running program, in the place this system reads at sign-in.
    pub fn for_this_app() -> Result<Self, String> {
        let program = program()?;
        #[cfg(windows)]
        {
            Ok(Self { wanted: entry::run_command(&program)? })
        }
        #[cfg(not(windows))]
        {
            let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
            let folder = folder(var("XDG_CONFIG_HOME"), var("HOME")).ok_or("this account has no home folder")?;
            Self::in_folder(program, folder)
        }
    }

    /// The entry for `program` in `folder` (the autostart folder, or on macOS the launch agents folder).
    #[cfg(not(windows))]
    pub fn in_folder(program: PathBuf, folder: PathBuf) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        let (wanted, name) = (entry::launch_agent(&program)?, format!("{}.plist", entry::LABEL));
        #[cfg(not(target_os = "macos"))]
        let (wanted, name) = (entry::desktop_entry(&program)?, "crewcraft.desktop".to_owned());
        Ok(Self { wanted, file: folder.join(name) })
    }

    /// Whether the system starts this program at sign-in.
    pub fn is_on(&self) -> Result<bool, String> {
        #[cfg(windows)]
        {
            windows::is(&self.wanted)
        }
        #[cfg(not(windows))]
        {
            file::is(&self.file, &self.wanted)
        }
    }

    /// Turn it on or off. Doing either twice is not an error.
    pub fn set(&self, on: bool) -> Result<(), String> {
        #[cfg(windows)]
        {
            if on { windows::write(&self.wanted) } else { windows::remove() }
        }
        #[cfg(not(windows))]
        {
            if on { file::write(&self.file, &self.wanted) } else { file::remove(&self.file) }
        }
    }

    /// Turn it the other way, and say what it is now.
    pub fn toggle(&self) -> Result<bool, String> {
        let on = !self.is_on()?;
        self.set(on)?;
        Ok(on)
    }
}

/// The program an entry starts: the AppImage file when the app runs from one (the running program is then inside a
/// mount that is gone after it exits), otherwise the running program.
fn program() -> Result<PathBuf, String> {
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
    if let Some(image) = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|path| path.is_absolute() && path.is_file()) {
        return Ok(image);
    }
    if cfg!(any(target_os = "android", target_os = "ios")) {
        return Err("a phone starts its apps itself".to_owned());
    }
    std::env::current_exe().map_err(|error| format!("this program's own path is not known: {error}"))
}

/// The folder the entry goes in, from the account's configuration folder (when it names one) and home folder.
#[cfg(not(windows))]
fn folder(config: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return Some(home?.join("Library").join("LaunchAgents"));
    }
    Some(config.or_else(|| Some(home?.join(".config")))?.join("autostart"))
}
