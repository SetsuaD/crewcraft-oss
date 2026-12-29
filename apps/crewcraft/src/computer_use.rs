//! Whether the person uses this computer, in any program (T482, REQUIREMENTS 2.3), so that somebody who writes a report
//! beside CrewCraft is not shown as away. Computers only: a phone tells no app about the others, and there the window's
//! own input counts alone.
//!
//! Owns: how long the computer has lain unused, and the loop that passes a use on. Called by `Worker::follow_use`. Asks
//! the system through the crate `system-idle-time`: Windows' last input, macOS' `HIDIdleTime`, X11's screen saver
//! extension, and GNOME's idle monitor under Wayland. It learns how long ago the last input was and nothing about it.
//! Where the system does not say (other Wayland desktops), the window's own input counts, as on a phone.

use std::thread;
use std::time::Duration;

/// How often the system is asked.
pub const LOOK: Duration = Duration::from_secs(10);

/// How long ago the computer was last used, if the system says.
pub fn idle() -> Option<Duration> {
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    return system_idle_time::get_idle_time().ok();
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    None
}

/// Ask `idle` every `look` and call `used` when the computer was used since the time before. Returns once `goes_on` is
/// false or `used` returns false: nobody listens any more.
pub fn watch(look: Duration, idle: impl Fn() -> Option<Duration>, goes_on: impl Fn() -> bool, used: impl Fn() -> bool) {
    while goes_on() {
        if idle().is_some_and(|idle| idle < look) && !used() {
            return;
        }
        thread::sleep(look);
    }
}
