//! T424: `cargo xtask ios --target device-arm64` writes `CrewCraft.xcarchive` for TestFlight. Building and signing
//! need a Mac; everything the archive holds is a pure function, checked here on any system.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Read;

use flate2::read::ZlibDecoder;
use xtask::ios::{self, DeviceOptions, IosTarget, Platform, Toolchain};
use xtask::version::Version;

const SVG: &[u8] = include_bytes!("../../assets/icon/crewcraft.svg");
/// A made-up team identifier of the right shape.
const TEAM: &str = "AB12CD34EF";

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| arg.to_string()).collect()
}

fn device() -> DeviceOptions {
    DeviceOptions { build: 7, team: TEAM.to_string(), marketing_version: "2026.12.1".to_string() }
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

/// The `<key>` / `<string>` pairs of a plist at one indentation.
fn strings_at(text: &str, indent: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let lines: Vec<&str> = text.lines().collect();
    for pair in lines.windows(2) {
        let key = pair[0].strip_prefix(indent).and_then(|rest| rest.strip_prefix("<key>")).and_then(|rest| rest.strip_suffix("</key>"));
        let value = pair[1].strip_prefix(indent).and_then(|rest| rest.strip_prefix("<string>")).and_then(|rest| rest.strip_suffix("</string>"));
        if let (Some(key), Some(value)) = (key, value) {
            entries.insert(key.to_string(), value.to_string());
        }
    }
    entries
}

fn balanced(text: &str) {
    for tag in ["dict", "array"] {
        assert_eq!(text.matches(&format!("<{tag}>")).count(), text.matches(&format!("</{tag}>")).count(), "{tag}");
    }
    assert!(text.ends_with("</dict>\n</plist>\n"));
}

/// The size, colour type and pixels of an 8-bit PNG, read with nothing but zlib (one IDAT, filter type 0 rows).
fn decode_png(png: &[u8]) -> (u32, u32, u8, Vec<u8>) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let mut at = 8;
    let (mut width, mut height, mut colour, mut data) = (0, 0, 0, Vec::new());
    while at < png.len() {
        let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind = &png[at + 4..at + 8];
        let body = &png[at + 8..at + 8 + length];
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(body);
        assert_eq!(crc.sum().to_be_bytes(), png[at + 8 + length..at + 12 + length], "chunk CRC");
        match kind {
            b"IHDR" => {
                width = u32::from_be_bytes(body[0..4].try_into().unwrap());
                height = u32::from_be_bytes(body[4..8].try_into().unwrap());
                assert_eq!(body[8], 8, "8 bits per sample");
                colour = body[9];
            }
            b"IDAT" => data.extend_from_slice(body),
            _ => {}
        }
        at += 12 + length;
    }
    let mut raw = Vec::new();
    ZlibDecoder::new(data.as_slice()).read_to_end(&mut raw).unwrap();
    let row = width as usize * 3 + 1;
    assert_eq!(raw.len(), row * height as usize);
    let mut pixels = Vec::new();
    for line in raw.chunks_exact(row) {
        assert_eq!(line[0], 0, "filter type None");
        pixels.extend_from_slice(&line[1..]);
    }
    (width, height, colour, pixels)
}

#[test]
fn device_arguments() {
    let options = ios::parse_args(&args(&[
        "--version",
        "0.1.0-beta.1",
        "--out",
        "o",
        "--target",
        "device-arm64",
        "--build",
        "7",
        "--team",
        TEAM,
        "--marketing-version",
        "2026.12.1",
    ]))
    .unwrap();
    assert_eq!(options.target, IosTarget::Device);
    assert_eq!(options.target.triple(), "aarch64-apple-ios");
    assert_eq!(options.target.platform(), Platform::Device);
    assert_eq!(options.device, Some(device()));
    // The marketing version defaults to the release's three numbers.
    let plain =
        ios::parse_args(&args(&["--version", "0.1.0-beta.1", "--out", "o", "--target", "device-arm64", "--build", "3", "--team", TEAM])).unwrap();
    assert_eq!(plain.device.unwrap().marketing_version, "0.1.0");
    let base = ["--version", "0.1.0", "--out", "o", "--target", "device-arm64"];
    let refused = |extra: &[&str]| {
        let mut list = base.to_vec();
        list.extend_from_slice(extra);
        ios::parse_args(&args(&list)).unwrap_err().to_string()
    };
    assert!(refused(&["--team", TEAM]).contains("--build"));
    assert!(refused(&["--build", "3"]).contains("--team"));
    assert!(refused(&["--build", "3", "--team", TEAM, "--self-test"]).contains("simulator only"), "no test build goes to TestFlight");
    for bad in ["0", "-1", "07", "x", "4294967296"] {
        assert!(ios::parse_args(&args(&[&base[..], &["--build", bad, "--team", TEAM][..]].concat())).is_err(), "build {bad}");
    }
    for bad in ["ab12cd34ef", "AB12CD34E", "AB12CD34EF1", "AB12-D34EF"] {
        assert!(ios::parse_args(&args(&[&base[..], &["--build", "3", "--team", bad][..]].concat())).is_err(), "team {bad}");
    }
    // Four numbers are one too many (built here, so the text is not read as an address).
    let four = ["1", "2", "3", "4"].join(".");
    for bad in ["", four.as_str(), "01.2", "1..2", "1.2a", "v1"] {
        assert!(ios::check_marketing_version(bad).is_err(), "marketing version {bad:?}");
    }
    for good in ["1", "0.1", "2026.12.1", "1.0.0"] {
        ios::check_marketing_version(good).unwrap();
    }
    // The device options belong to a device build only.
    assert!(ios::parse_args(&args(&["--version", "0.1.0", "--out", "o", "--target", "sim-arm64", "--build", "3"])).is_err());
    assert!(ios::parse_args(&args(&["--version", "0.1.0", "--out", "o", "--target", "sim-arm64", "--team", TEAM])).is_err());
    assert!(ios::parse_args(&args(&["--version", "0.1.0", "--out", "o", "--target", "sim-arm64"])).unwrap().device.is_none());
    assert!(IosTarget::parse("aarch64-apple-ios").is_err(), "the target is named device-arm64");
    assert_eq!(IosTarget::ALL.len(), IosTarget::SIMULATORS.len() + 1);
}

#[test]
fn toolchain_keys() {
    assert_eq!(ios::dt_xcode("26.5").unwrap(), "2650");
    assert_eq!(ios::dt_xcode("16.2.1").unwrap(), "1621");
    assert_eq!(ios::dt_xcode("9.4").unwrap(), "0940");
    let four = ["1", "2", "3", "4"].join(".");
    for bad in ["26", "26.10", "x.1", four.as_str(), ""] {
        assert!(ios::dt_xcode(bad).is_err(), "{bad:?}");
    }
    assert_eq!(ios::parse_xcodebuild_version("Xcode 26.5\nBuild version 17F42\n").unwrap(), ("26.5".to_string(), "17F42".to_string()));
    assert!(ios::parse_xcodebuild_version("xcode-select: error: tool 'xcodebuild' requires Xcode\n").is_err());
}

#[test]
fn device_info_plist() {
    let text = ios::device_info_plist(&device(), &toolchain()).unwrap();
    balanced(&text);
    let strings = strings_at(&text, "\t");
    assert_eq!(strings["CFBundleIdentifier"], "io.github.setsuad.crewcraft");
    assert_eq!(strings["CFBundleExecutable"], "crewcraft");
    assert_eq!(strings["CFBundleShortVersionString"], "2026.12.1");
    assert_eq!(strings["CFBundleVersion"], "7", "the App Store build number");
    assert_eq!(strings["MinimumOSVersion"], "17.0");
    assert_eq!(strings["DTPlatformName"], "iphoneos");
    assert_eq!(strings["DTSDKName"], "iphoneos26.5");
    assert_eq!(strings["DTPlatformVersion"], "26.5");
    assert_eq!(strings["DTSDKBuild"], "23F70");
    assert_eq!(strings["DTPlatformBuild"], "23F70");
    assert_eq!(strings["DTXcode"], "2650");
    assert_eq!(strings["DTXcodeBuild"], "17F42");
    assert_eq!(strings["DTCompiler"], "com.apple.compilers.llvm.clang.1_0");
    assert_eq!(strings["BuildMachineOSBuild"], "25F71");
    assert!(text.contains("<key>CFBundleSupportedPlatforms</key>\n\t<array>\n\t\t<string>iPhoneOS</string>"));
    assert!(text.contains("<key>CFBundleIconName</key>\n\t\t\t<string>AppIcon</string>"), "the asset catalog's icon set");
    assert!(
        text.contains("<key>UIRequiredDeviceCapabilities</key>\n\t<array>\n\t\t<string>arm64</string>\n\t</array>"),
        "the App Store refuses a 64-bit program without it"
    );
    assert!(text.contains("<string>AppIcon60x60</string>"));
    assert!(text.contains("<string>crewcraft</string>"), "invitation links (T423)");
    assert!(!text.contains("ITSAppUsesNonExemptEncryption"), "the export answer is the publisher's, not the build's");
    // The string keys are sorted, as in the simulator's plist.
    let keys: Vec<&str> = text.lines().filter(|line| line.starts_with("\t<key>")).collect();
    let strings_only: Vec<&&str> = keys.iter().take_while(|line| !line.contains("CFBundleIcons")).collect();
    let mut sorted = strings_only.clone();
    sorted.sort();
    assert_eq!(strings_only, sorted);
    // The simulator's plist names no icon set (it has no asset catalog) and requires nothing of the device.
    let simulator = ios::info_plist(&Version::parse("0.1.0").unwrap(), Platform::Simulator);
    assert!(!simulator.contains("CFBundleIconName"));
    assert!(!simulator.contains("UIRequiredDeviceCapabilities"));
}

#[test]
fn iphone_icons_are_opaque_and_full_bleed() {
    let full = String::from_utf8(ios::full_bleed_svg(SVG).unwrap()).unwrap();
    assert!(full.contains(ios::FULL_BLEED_TILE) && !full.contains(ios::TILE));
    assert!(ios::full_bleed_svg(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").is_err(), "an artwork without the tile");
    let icons = ios::device_icons(SVG).unwrap();
    assert_eq!(icons.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>(), [ios::icon_file(2), ios::icon_file(3)]);
    assert_eq!(ios::icon_file(2), format!("{}{}2x.png", ios::ICON_NAME, '@'));
    for ((name, png), (_, size)) in icons.iter().zip(ios::ICONS) {
        let (width, height, colour, _) = decode_png(png);
        assert_eq!((width, height), (size, size), "{name}");
        assert_eq!(colour, 2, "{name}: RGB without alpha");
    }
    // The App Store icon: 1024 pixels, RGB, and the tile's colour reaches the corners (no transparent margin).
    let png = ios::opaque_icon(SVG, ios::APP_STORE_ICON).unwrap();
    let (width, height, colour, pixels) = decode_png(&png);
    assert_eq!((width, height, colour), (1024, 1024, 2));
    let pixel = |x: usize, y: usize| &pixels[(y * 1024 + x) * 3..(y * 1024 + x) * 3 + 3];
    for (x, y) in [(0, 0), (1023, 0), (0, 1023), (1023, 1023)] {
        let rgb = pixel(x, y);
        assert!(rgb[0] > 200 && rgb[2] < 120, "corner ({x}, {y}) is the coral tile, not white or black: {rgb:?}");
    }
    assert_eq!(pixel(512, 300), [255, 255, 255], "the speech bubble stays white");
    assert!(ios::rgb_png(2, 2, &[0; 11]).is_err());
}

#[test]
fn the_asset_catalog_holds_the_app_store_icon() {
    let files = ios::asset_catalog(SVG).unwrap();
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(
        paths,
        ["Assets.xcassets/Contents.json", "Assets.xcassets/AppIcon.appiconset/AppIcon-1024.png", "Assets.xcassets/AppIcon.appiconset/Contents.json"]
    );
    let set = String::from_utf8(files[2].data.clone()).unwrap();
    for needle in ["\"filename\" : \"AppIcon-1024.png\"", "\"idiom\" : \"universal\"", "\"platform\" : \"ios\"", "\"size\" : \"1024x1024\""] {
        assert!(set.contains(needle), "{needle}");
    }
    assert_eq!(decode_png(&files[1].data).0, 1024);
}

#[test]
fn device_entitlements_name_the_team() {
    let text = ios::device_entitlements(TEAM).unwrap();
    balanced(&text);
    let strings = strings_at(&text, "\t");
    assert_eq!(strings["application-identifier"], "AB12CD34EF.io.github.setsuad.crewcraft");
    assert_eq!(strings["com.apple.developer.team-identifier"], "AB12CD34EF");
    assert!(text.contains("<key>keychain-access-groups</key>\n\t<array>\n\t\t<string>AB12CD34EF.io.github.setsuad.crewcraft</string>\n\t</array>"));
    assert!(!text.contains("get-task-allow"), "a TestFlight build is never debuggable");
    assert!(ios::device_entitlements("short").is_err());
}

#[test]
fn the_archive_plist_finds_the_app() {
    // 2026-12-01 00:00:00 UTC.
    let text = ios::archive_info_plist(&device(), 1_796_083_200).unwrap();
    balanced(&text);
    let properties = strings_at(&text, "\t\t");
    assert_eq!(properties["ApplicationPath"], "Applications/CrewCraft.app");
    assert_eq!(ios::ARCHIVE_APP_PATH, "Applications/CrewCraft.app");
    assert_eq!(properties["CFBundleIdentifier"], "io.github.setsuad.crewcraft");
    assert_eq!(properties["CFBundleShortVersionString"], "2026.12.1");
    assert_eq!(properties["CFBundleVersion"], "7");
    assert_eq!(properties["Team"], TEAM);
    assert!(text.contains("<key>Architectures</key>\n\t\t<array>\n\t\t\t<string>arm64</string>"));
    assert!(text.contains("<key>ArchiveVersion</key>\n\t<integer>2</integer>"));
    assert!(text.contains("<key>CreationDate</key>\n\t<date>2026-12-01T00:00:00Z</date>"));
    assert_eq!(strings_at(&text, "\t")["Name"], "CrewCraft");
    assert_eq!(ios::ARCHIVE_DIR, "CrewCraft.xcarchive");
}

#[test]
fn the_device_bundle_carries_its_own_plist_and_icons() {
    let plist = ios::device_info_plist(&device(), &toolchain()).unwrap();
    let icons = ios::device_icons(SVG).unwrap();
    let files = ios::bundle_files(&plist, b"program", &icons, &[("LICENSE-MIT".to_string(), b"mit".to_vec())]);
    let paths: Vec<(&str, u32)> = files.iter().map(|file| (file.path.as_str(), file.mode)).collect();
    let (icon2, icon3) = (format!("CrewCraft.app/{}", ios::icon_file(2)), format!("CrewCraft.app/{}", ios::icon_file(3)));
    assert_eq!(
        paths,
        [
            (icon2.as_str(), 0o644),
            (icon3.as_str(), 0o644),
            ("CrewCraft.app/Info.plist", 0o644),
            ("CrewCraft.app/PkgInfo", 0o644),
            ("CrewCraft.app/crewcraft", 0o755),
            ("CrewCraft.app/licenses/LICENSE-MIT", 0o644),
        ]
    );
    assert_eq!(files[2].data, plist.into_bytes());
}

/// A 64-bit little-endian Mach-O executable header and one LC_BUILD_VERSION command (no tools).
fn macho(cpu: u32, platform: u32, minos: u32) -> Vec<u8> {
    let mut data = Vec::new();
    for word in [0xfeed_facf_u32, cpu, 0, 2, 1, 24, 0, 0] {
        data.extend_from_slice(&word.to_le_bytes());
    }
    for word in [0x32_u32, 24, platform, minos, minos, 0] {
        data.extend_from_slice(&word.to_le_bytes());
    }
    data
}

#[test]
fn the_device_program_must_be_for_iphones() {
    const ARM64: u32 = 0x0100_000c;
    const X86_64: u32 = 0x0100_0007;
    const IOS: u32 = 2;
    const IOS_SIMULATOR: u32 = 7;
    ios::check_program(&macho(ARM64, IOS, ios::MINIMUM_OS_MACHO), IosTarget::Device).unwrap();
    assert!(ios::check_program(&macho(ARM64, IOS_SIMULATOR, ios::MINIMUM_OS_MACHO), IosTarget::Device).is_err(), "a simulator program");
    assert!(ios::check_program(&macho(X86_64, IOS, ios::MINIMUM_OS_MACHO), IosTarget::Device).is_err(), "wrong CPU");
    assert!(ios::check_program(&macho(ARM64, IOS, 16 << 16), IosTarget::Device).is_err(), "iOS 16");
}
