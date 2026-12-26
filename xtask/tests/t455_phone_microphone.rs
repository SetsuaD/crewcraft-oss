//! Acceptance test for T455 (phones): the packages of the phone apps let a call have sound.

use xtask::version::Version;
use xtask::{android, ios};

#[test]
fn the_packages_ask_for_the_microphone() {
    let version = Version::parse("0.1.0").unwrap();
    let android = android::manifest(&version).unwrap();
    assert!(
        android.contains(r#"<uses-permission android:name="android.permission.RECORD_AUDIO" />"#),
        "Android refuses the microphone without asking"
    );
    assert!(android.contains(r#"<uses-permission android:name="android.permission.WAKE_LOCK" />"#), "the screen goes off in a call");
    assert!(
        android.contains(r#"<uses-feature android:name="android.hardware.microphone" android:required="false" />"#),
        "Google Play hides the app from devices without a microphone"
    );
    for platform in [ios::Platform::Simulator, ios::Platform::Device] {
        let plist = ios::info_plist(&version, platform);
        let plist: String = plist.lines().map(str::trim).collect();
        assert!(plist.contains("<key>NSMicrophoneUsageDescription</key><string>CrewCraft"), "iOS ends an app that asks without a reason");
        assert!(plist.contains("<key>UIBackgroundModes</key><array><string>audio</string></array>"), "a call ends when the screen locks");
    }
}
