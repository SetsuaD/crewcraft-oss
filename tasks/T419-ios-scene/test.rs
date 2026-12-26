//! T419: iOS starts an app built with the iOS 27 SDK only when its Info.plist declares a scene, and finds the class
//! that receives the scene by the name written there. The name is a promise between two crates that no compiler checks:
//! with a wrong one the window stays invisible. The scene itself runs only on an iPhone or the simulator.
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::ios::{self, DeviceOptions, Platform, Toolchain};
use xtask::version::Version;

const DELEGATES: &str = include_str!("../../crates/ios-links/src/ios.rs");

/// The text between `start` and the next `end` after it.
fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let rest = text.split_once(start).unwrap_or_else(|| panic!("no {start}")).1;
    rest.split_once(end).unwrap_or_else(|| panic!("no {end} after {start}")).0
}

fn declares_the_scene(plist: &str) {
    let manifest = between(plist, "\t<key>UIApplicationSceneManifest</key>\n\t<dict>\n", "\n\t</dict>\n");
    assert!(manifest.contains("<key>UIApplicationSupportsMultipleScenes</key>\n\t\t<false/>"), "one window");
    let role = between(manifest, "<key>UIWindowSceneSessionRoleApplication</key>\n\t\t\t<array>", "</array>");
    let named = between(role, "<key>UISceneDelegateClassName</key>\n\t\t\t\t\t<string>", "</string>");
    assert_eq!(named, between(DELEGATES, "#[name = \"", "\"]"), "the class the app registers");
}

#[test]
fn every_build_declares_the_scene_the_app_receives() {
    declares_the_scene(&ios::info_plist(&Version::parse("0.1.0").unwrap(), Platform::Simulator));
    let device = DeviceOptions { build: 7, team: "ABCDE12345".to_string(), marketing_version: "2026.12.1".to_string() };
    let toolchain = Toolchain {
        sdk_version: "27.3".to_string(),
        sdk_build: "24D70".to_string(),
        xcode_version: "27.3".to_string(),
        xcode_build: "18D42".to_string(),
        machine_build: "26D71".to_string(),
    };
    declares_the_scene(&ios::device_info_plist(&device, &toolchain).unwrap());
}
