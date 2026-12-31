//! How large this computer is set to show text (T583).
//!
//! Owns: reading that one setting of Windows ("Text size" under Accessibility), which its own programs follow and egui does
//! not. Called by `app`, which tells the window. The phones read theirs in their shells (`ios`, `apps/crewcraft-android`).
//! macOS has no such setting for all programs, and on Linux the desktops tell it to programs through the scale of the
//! screen or not at all, so there nothing is read.

/// In percent of the usual size; `None` where the system does not say.
#[cfg(windows)]
pub fn size() -> Option<u16> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Accessibility").ok()?;
    u16::try_from(key.get_value::<u32, _>("TextScaleFactor").ok()?).ok()
}

/// In percent of the usual size; `None` where the system does not say.
#[cfg(not(windows))]
pub fn size() -> Option<u16> {
    None
}
