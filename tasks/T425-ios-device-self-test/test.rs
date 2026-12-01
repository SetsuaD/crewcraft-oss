//! T425: a self-test build for a real iPhone. `cargo xtask ios --target device-arm64 --self-test` writes a separate,
//! marked archive that a test iPhone installs through a development profile and that never goes to TestFlight.
#![allow(clippy::unwrap_used, clippy::panic)]

use xtask::ios::{self, DeviceOptions, Toolchain};

/// A made-up team identifier of the right shape.
const TEAM: &str = "AB12CD34EF";

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| arg.to_string()).collect()
}

fn device() -> DeviceOptions {
    DeviceOptions { build: 1, team: TEAM.to_string(), marketing_version: "2026.12.1".to_string() }
}

fn toolchain() -> Toolchain {
    Toolchain {
        sdk_version: "26.5".to_string(),
        sdk_build: "23F70".to_string(),
        xcode_version: "26.5".to_string(),
        xcode_build: "17F42".to_string(),
        machine_build: "25F71".to_string(),
    }
}

#[test]
fn a_device_self_test_build_is_accepted() {
    let options =
        ios::parse_args(&args(&["--version", "0.1.0", "--out", "o", "--target", "device-arm64", "--build", "1", "--team", TEAM, "--self-test"]))
            .unwrap();
    assert!(options.self_test);
    assert_eq!(options.device, Some(DeviceOptions { marketing_version: "0.1.0".to_string(), ..device() }));
    // It still needs the build number and team, as every device build does.
    assert!(ios::parse_args(&args(&["--version", "0.1.0", "--out", "o", "--target", "device-arm64", "--self-test"])).is_err());
}

#[test]
fn the_app_explains_local_network_access() {
    // Found on a real iPhone: iOS holds a connection to a server on the local network until the person allows it.
    let key = format!("\t<key>NSLocalNetworkUsageDescription</key>\n\t<string>{}</string>", ios::LOCAL_NETWORK_USAGE);
    let device = ios::device_info_plist(&device(), &toolchain()).unwrap();
    let simulator = ios::info_plist(&xtask::version::Version::parse("0.1.0").unwrap(), ios::Platform::Simulator);
    for plist in [&device, &simulator] {
        assert!(plist.contains(&key), "{plist}");
    }
    assert!(ios::LOCAL_NETWORK_USAGE.starts_with("CrewCraft ") && ios::LOCAL_NETWORK_USAGE.ends_with('.'));
}

#[test]
fn the_self_test_archive_is_separate_and_marked() {
    assert_eq!(ios::archive_dir(false), "CrewCraft.xcarchive");
    assert_eq!(ios::archive_dir(true), "CrewCraft-selftest.xcarchive");
    assert_ne!(ios::SELF_TEST_ARCHIVE_DIR, ios::ARCHIVE_DIR);
    let marked = ios::device_info_plist_with(&device(), &toolchain(), true).unwrap();
    assert!(marked.contains(&format!("<key>{}</key>", ios::SELF_TEST_KEY)), "upload tooling can refuse the build");
    assert!(marked.contains("never upload"));
    // A release build carries no marker, and the self-test build is otherwise the same app.
    let release = ios::device_info_plist(&device(), &toolchain()).unwrap();
    assert!(!release.contains(ios::SELF_TEST_KEY));
    assert_eq!(release, ios::device_info_plist_with(&device(), &toolchain(), false).unwrap());
    let without_marker: Vec<&str> = marked.lines().filter(|line| !line.contains(ios::SELF_TEST_KEY) && !line.contains("never upload")).collect();
    assert_eq!(without_marker, release.lines().collect::<Vec<_>>());
    // The string keys stay sorted with the marker among them.
    let keys: Vec<&str> = marked.lines().filter(|line| line.starts_with("\t<key>")).take_while(|line| !line.contains("CFBundleIcons")).collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted);
}
