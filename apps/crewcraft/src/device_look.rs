//! How this computer is set to show programs: the size of text (T583), high contrast and less motion (T584), which egui does
//! not follow by itself.
//!
//! Owns: reading these settings. Called by `app`, which tells the window. The phones read theirs in their shells (`ios`,
//! `apps/crewcraft-android`). macOS has no size of text for all programs. Linux is not asked.

use crewcraft_desktop_ui::appearance::Device;

/// `None` where nothing is read.
#[cfg(windows)]
pub fn read() -> Option<Device> {
    let person = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let number = || person.open_subkey(r"Software\Microsoft\Accessibility").ok()?.get_value::<u32, _>("TextScaleFactor").ok();
    let flags = || person.open_subkey(r"Control Panel\Accessibility\HighContrast").ok()?.get_value::<String, _>("Flags").ok();
    let effects = || person.open_subkey(r"Control Panel\Desktop").ok()?.get_raw_value("UserPreferencesMask").ok();
    Some(Device {
        text_size: number().and_then(|percent| u16::try_from(percent).ok()),
        high_contrast: flags().is_some_and(|flags| contrast_is_on(&flags)),
        less_motion: effects().is_some_and(|effects| animations_are_off(&effects.bytes)),
    })
}

/// `None` where nothing is read.
#[cfg(target_os = "macos")]
pub fn read() -> Option<Device> {
    let mac = objc2_app_kit::NSWorkspace::sharedWorkspace();
    Some(Device {
        text_size: None,
        high_contrast: mac.accessibilityDisplayShouldIncreaseContrast(),
        less_motion: mac.accessibilityDisplayShouldReduceMotion(),
    })
}

/// `None` where nothing is read.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn read() -> Option<Device> {
    None
}

/// Windows keeps the flags of `HIGHCONTRAST` as a number in words; the first is `HCF_HIGHCONTRASTON`.
#[cfg(any(windows, test))]
fn contrast_is_on(flags: &str) -> bool {
    flags.trim().parse::<u32>().is_ok_and(|flags| flags & 1 == 1)
}

/// Windows keeps a bit for each of its effects, in the order of their numbers for `SystemParametersInfo` (0x1000 is the first,
/// and each has two). "Animation effects" in its settings is `SPI_GETCLIENTAREAANIMATION`, 0x1042: the 34th bit.
#[cfg(any(windows, test))]
fn animations_are_off(effects: &[u8]) -> bool {
    effects.get(4).is_some_and(|byte| byte & 0b10 == 0)
}

#[cfg(test)]
mod tests {
    use super::{animations_are_off, contrast_is_on};

    /// What Windows 11 keeps on a new account, and the same with only the setting in question changed.
    #[test]
    fn what_windows_keeps_is_read() {
        assert!(!contrast_is_on("126"));
        assert!(contrast_is_on("127"));
        let usual = [0x9E, 0x1E, 0x07, 0x80, 0x12, 0, 0, 0];
        assert!(!animations_are_off(&usual));
        assert!(animations_are_off(&[0x9E, 0x1E, 0x07, 0x80, 0x10, 0, 0, 0]));
        // What cannot be read changes nothing.
        assert!(!contrast_is_on("") && !animations_are_off(&usual[..4]));
    }
}
