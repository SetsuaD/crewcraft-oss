//! T461: the packages of the phone apps let a call use the camera.

use xtask::version::Version;
use xtask::{android, ios};

#[test]
fn the_packages_ask_for_the_camera() {
    let version = Version::parse("0.1.0").unwrap();
    let android = android::manifest(&version).unwrap();
    assert!(android.contains(r#"<uses-permission android:name="android.permission.CAMERA" />"#), "Android refuses the camera without asking");
    for part in ["camera", "camera.autofocus"] {
        let optional = format!(r#"<uses-feature android:name="android.hardware.{part}" android:required="false" />"#);
        assert!(android.contains(&optional), "Google Play hides the app from devices without {part}");
    }
    for platform in [ios::Platform::Simulator, ios::Platform::Device] {
        let plist: String = ios::info_plist(&version, platform).lines().map(str::trim).collect();
        assert!(plist.contains("<key>NSCameraUsageDescription</key><string>CrewCraft"), "iOS ends an app that asks without a reason");
    }
}
