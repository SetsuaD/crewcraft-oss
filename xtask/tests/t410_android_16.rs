//! T410: the Android app is made for Android 16, which Google Play asks of a new app, and keeps what that changes by
//! default: the back button still reaches the app, and new theme colours do not restart it.
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::android;
use xtask::version::Version;

#[test]
fn the_app_targets_android_16_and_keeps_its_back_button_and_its_activity() {
    let manifest = android::manifest(&Version::parse("0.1.0").unwrap()).unwrap();
    let target: u32 = manifest.split_once("android:targetSdkVersion=\"").unwrap().1.split_once('"').unwrap().0.parse().unwrap();
    assert!(target >= 36, "Google Play refuses a new app that targets API {target}");
    assert!(manifest.contains("android:enableOnBackInvokedCallback=\"false\""), "Android 16 would keep the back button from the app");
    let kept: Vec<&str> = manifest.split_once("android:configChanges=\"").unwrap().1.split_once('"').unwrap().0.split('|').collect();
    assert!(kept.contains(&"assetsPaths"), "new theme colours would restart the app: {kept:?}");
}
