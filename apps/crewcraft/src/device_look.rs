//! How this computer is set to show programs: the size of text (T583), high contrast and less motion (T584), which egui does
//! not follow by itself.
//!
//! Owns: reading these settings. Called by `app`, on the window's thread, which tells the window. The phones read theirs in
//! their shells (`ios`, `apps/crewcraft-android`). macOS has no size of text for all programs. A Linux desktop is asked
//! through its portal (`portal.rs`), which may take a while.

use crewcraft_desktop_ui::appearance::Device;

#[cfg(target_os = "linux")]
mod portal;

/// `tell` what this computer is set to: at once, or later from another thread, or never where it does not say.
#[cfg(windows)]
pub fn read(tell: impl FnOnce(Device) + Send + 'static) {
    let person = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let number = || person.open_subkey(r"Software\Microsoft\Accessibility").ok()?.get_value::<u32, _>("TextScaleFactor").ok();
    let flags = || person.open_subkey(r"Control Panel\Accessibility\HighContrast").ok()?.get_value::<String, _>("Flags").ok();
    let effects = || person.open_subkey(r"Control Panel\Desktop").ok()?.get_raw_value("UserPreferencesMask").ok();
    tell(Device {
        text_size: number().and_then(|percent| u16::try_from(percent).ok()),
        high_contrast: flags().is_some_and(|flags| contrast_is_on(&flags)),
        less_motion: effects().is_some_and(|effects| animations_are_off(&effects.bytes)),
    });
}

/// `tell` what this computer is set to: at once, or later from another thread, or never where it does not say.
#[cfg(target_os = "macos")]
pub fn read(tell: impl FnOnce(Device) + Send + 'static) {
    let mac = objc2_app_kit::NSWorkspace::sharedWorkspace();
    tell(Device {
        text_size: None,
        high_contrast: mac.accessibilityDisplayShouldIncreaseContrast(),
        less_motion: mac.accessibilityDisplayShouldReduceMotion(),
    });
}

/// `tell` what this computer is set to: at once, or later from another thread, or never where it does not say.
#[cfg(target_os = "linux")]
pub fn read(tell: impl FnOnce(Device) + Send + 'static) {
    // On X11 the size of text is part of the screen's scale, which the window has from winit. winit takes Wayland where
    // one of these names one.
    let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"].iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    let asking = move || {
        let bus = zbus::blocking::connection::Builder::session().and_then(|bus| bus.method_timeout(WAIT).build());
        if let Ok(device) = bus.and_then(|bus| portal::ask(&bus, !wayland)) {
            tell(device);
        }
    };
    // Where no thread can be had, the window stays as it is.
    drop(std::thread::Builder::new().name("crewcraft-device-look".into()).spawn(asking));
}

/// A desktop that has not answered by then is not waited for.
#[cfg(target_os = "linux")]
const WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// `tell` what this computer is set to: at once, or later from another thread, or never where it does not say.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn read(_tell: impl FnOnce(Device) + Send + 'static) {}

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
