//! T409: Android does not restart the app for a changed phone setting. Restarting it closes the window and the
//! connection, so the manifest names the changes the running app takes as they are. What the app does when Android
//! destroys its activity all the same runs on Android only (docs/MOBILE.md says how it was checked).
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::android;
use xtask::version::Version;

#[test]
fn a_changed_phone_setting_does_not_restart_the_app() {
    let manifest = android::manifest(&Version::parse("0.1.0").unwrap()).unwrap();
    let kept: Vec<&str> = manifest.split_once("android:configChanges=\"").unwrap().1.split_once('"').unwrap().0.split('|').collect();
    let settings = [
        ("the text size", "fontScale"),
        ("bold text", "fontWeightAdjustment"),
        ("the display size", "density"),
        ("the language", "locale"),
        ("a language written from right to left", "layoutDirection"),
        ("dark mode", "uiMode"),
        ("another SIM", "mcc"),
        ("another SIM's network", "mnc"),
        ("a rotation", "orientation"),
        ("a fold", "smallestScreenSize"),
        ("a keyboard plugged in", "keyboard"),
    ];
    for (what, name) in settings {
        assert!(kept.contains(&name), "{what} would restart the app: {name} is not in {kept:?}");
    }
}
