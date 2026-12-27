//! `cargo xtask ios`: builds `apps/crewcraft` for the iOS Simulator and writes `CrewCraft.app` (task T420), or for
//! iPhones and writes `CrewCraft.xcarchive` for TestFlight (task T424).
//!
//! The bundle is written here in Rust, with no Xcode project and no Swift or Objective-C source: the program, an
//! `Info.plist`, the home-screen icons rendered from `assets/icon/crewcraft.svg`, `PkgInfo` and the license files,
//! then sealed ad hoc with `codesign --sign -` (no identity). The window inside is the same egui client as the
//! desktop, run through winit's iOS backend (`apps/crewcraft/src/ios.rs`, task T421).
//!
//! A device build adds what the App Store asks of an upload: the SDK and Xcode that built it in the `Info.plist`,
//! the 1024-pixel App Store icon compiled into `Assets.car` by Xcode's `actool` (the one asset catalog), opaque
//! full-bleed icons, and the entitlements the Keychain device key needs (task T422). The app is put in an Xcode archive
//! whose ad-hoc signature carries those entitlements; `xcodebuild -exportArchive` then signs it with the team's
//! distribution identity and App Store profile and uploads it. No signing identity or key is ever handled here.
//!
//! Everything that does not need a Mac is a pure function tested on Linux: the arguments, the `Info.plist`, the
//! icons, the asset catalog, the entitlements, the archive's `Info.plist`, the bundle's files and the check that a
//! built program is for the right platform and iOS 17. Building runs cargo with Apple's SDK, `actool` and
//! `codesign`, so it runs on macOS only.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, Datelike, Timelike};
use flate2::write::ZlibEncoder;
use flate2::{Compression, Crc};
use object::Endianness;
use object::macho::MachHeader64;
use object::read::macho::MachHeader;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options as SvgOptions, Tree};

use crate::archive::TreeFile;
use crate::names::CLIENT;
use crate::version::Version;
use crate::{Context, Error, Result, dist, icon, linkage, macos};

pub const USAGE: &str = "\
usage: cargo xtask ios --version <version> --out <dir> [--target sim-x86_64|sim-arm64] [--self-test]
       cargo xtask ios --version <version> --out <dir> --target device-arm64 --build <number> --team <team id>
                       [--marketing-version <a.b.c>]

Builds crewcraft in release mode for the iOS Simulator and writes <dir>/CrewCraft.app, signed ad hoc. Without
--target it builds for this Mac's simulator: sim-arm64 on Apple Silicon, sim-x86_64 on Intel. Install and start it
with `xcrun simctl install booted <dir>/CrewCraft.app` and `xcrun simctl launch booted io.github.setsuad.crewcraft`.
Runs on macOS only, with Xcode and the iOS Simulator. See docs/RELEASE.md.

--target device-arm64 builds for iPhones and writes <dir>/CrewCraft.xcarchive for TestFlight (task T424). --build is
the App Store build number (CFBundleVersion, higher than every earlier upload), --team the Apple developer team that
signs it, and --marketing-version the version people see (CFBundleShortVersionString; default: the release's three
numbers). The archive is signed ad hoc with the app's entitlements; `xcodebuild -exportArchive` signs it with the
team's distribution identity and uploads it (docs/RELEASE.md).

--self-test also runs the simulator self-test of the Keychain device key (task T422) beside the window, for the test
server named by CREWCRAFT_SELFTEST_LINK, CREWCRAFT_SELFTEST_EMAIL and CREWCRAFT_SELFTEST_PASSWORD; its lines go to
the app's standard error (`xcrun simctl launch --console`). Never for a release. With --target device-arm64 it writes
<dir>/CrewCraft-selftest.xcarchive instead, marked CrewCraftSelfTest in its Info.plist, for a test iPhone through a
development profile (`xcrun devicectl device process launch --console`); never upload it (task T425).";

/// The bundle identifier, the same as the macOS app's.
pub const BUNDLE_ID: &str = macos::BUNDLE_ID;
/// The bundle folder written into the output folder.
pub const APP_DIR: &str = "CrewCraft.app";
/// The Xcode archive a device build writes into the output folder (task T424).
pub const ARCHIVE_DIR: &str = "CrewCraft.xcarchive";
/// The archive of a device self-test build (task T425): a different name, so it is never taken for a release.
pub const SELF_TEST_ARCHIVE_DIR: &str = "CrewCraft-selftest.xcarchive";
/// The `Info.plist` key that marks a self-test build; upload tooling refuses an app that carries it.
pub const SELF_TEST_KEY: &str = "CrewCraftSelfTest";
/// Where the app sits inside the archive, as `ApplicationPath` names it (relative to `Products`).
pub const ARCHIVE_APP_PATH: &str = "Applications/CrewCraft.app";
/// The URL scheme of invitation links (`CFBundleURLSchemes`, task T423): `crewcraft://enroll?...`.
pub const URL_SCHEME: &str = "crewcraft";
/// The class UIKit tells about the app's scene, declared in `crates/ios-links/src/ios.rs` (task T419).
pub const SCENE_DELEGATE: &str = "CrewCraftSceneDelegate";

/// The program inside the bundle (`CFBundleExecutable`).
pub const EXECUTABLE: &str = CLIENT;
/// The oldest iOS the app runs on (docs/SPEC.md, D5). The program is linked for it as well.
pub const MINIMUM_OS: &str = "17.0";
/// `MINIMUM_OS` as Mach-O writes it in `LC_BUILD_VERSION`: `xxxx.yy.zz` in nibbles.
pub const MINIMUM_OS_MACHO: u32 = 17 << 16;
/// The icon name in `CFBundleIconFiles`; iOS adds `@2x.png` or `@3x.png` for the screen.
pub const ICON_NAME: &str = "AppIcon60x60";
/// The home-screen icons as (screen scale, pixel size): 60 points at 2x and 3x, the iPhone sizes.
pub const ICONS: [(u32, u32); 2] = [(2, 120), (3, 180)];
/// The App Store icon's size, in the asset catalog of a device build (task T424).
pub const APP_STORE_ICON: u32 = 1024;
/// The asset catalog's icon set (`CFBundleIconName`, `actool --app-icon`).
pub const ICON_SET: &str = "AppIcon";
/// The asset catalog folder given to `actool`.
pub const ASSET_CATALOG: &str = "Assets.xcassets";
/// The App Store icon's file in the icon set.
pub const APP_STORE_ICON_FILE: &str = "AppIcon-1024.png";

/// The icon file's tile: a rounded square inset in the 512-unit artwork. iOS rounds icons itself and the App Store
/// refuses transparent ones, so the iPhone icons draw the same tile over the whole square ([`FULL_BLEED_TILE`]).
pub const TILE: &str = r#"<rect x="16" y="16" width="480" height="480" rx="108" fill="url(#tile)"/>"#;
/// The tile as the iPhone icons draw it: square, edge to edge.
pub const FULL_BLEED_TILE: &str = r#"<rect x="0" y="0" width="512" height="512" fill="url(#tile)"/>"#;

/// The icon's file in the bundle for a screen scale: `ICON_NAME`, `@`, the scale, `x.png`.
pub fn icon_file(scale: u32) -> String {
    format!("{ICON_NAME}@{scale}x.png")
}

/// Where the program runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Simulator,
    /// An iPhone (task T424).
    Device,
}

impl Platform {
    /// `CFBundleSupportedPlatforms`.
    pub fn plist_name(self) -> &'static str {
        match self {
            Platform::Simulator => "iPhoneSimulator",
            Platform::Device => "iPhoneOS",
        }
    }

    /// The platform number in the program's `LC_BUILD_VERSION` (`PLATFORM_IOSSIMULATOR` or `PLATFORM_IOS`).
    pub fn macho_platform(self) -> u32 {
        match self {
            Platform::Simulator => object::macho::PLATFORM_IOSSIMULATOR,
            Platform::Device => object::macho::PLATFORM_IOS,
        }
    }
}

/// A build target of `cargo xtask ios`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IosTarget {
    /// The simulator on an Intel Mac.
    SimX86_64,
    /// The simulator on an Apple Silicon Mac.
    SimArm64,
    /// iPhones (task T424).
    Device,
}

impl IosTarget {
    pub const ALL: [IosTarget; 3] = [IosTarget::SimX86_64, IosTarget::SimArm64, IosTarget::Device];
    /// The simulator targets.
    pub const SIMULATORS: [IosTarget; 2] = [IosTarget::SimX86_64, IosTarget::SimArm64];

    /// Parses the `--target` value.
    pub fn parse(text: &str) -> Result<IosTarget> {
        match text {
            "sim-x86_64" => Ok(IosTarget::SimX86_64),
            "sim-arm64" => Ok(IosTarget::SimArm64),
            "device-arm64" => Ok(IosTarget::Device),
            _ => Err(Error::new(format!("unknown iOS target {text:?}: expected sim-x86_64, sim-arm64 or device-arm64"))),
        }
    }

    /// The simulator of the Mac running the build: arm64 on Apple Silicon, x86_64 on Intel.
    pub fn host_default() -> IosTarget {
        if cfg!(target_arch = "aarch64") { IosTarget::SimArm64 } else { IosTarget::SimX86_64 }
    }

    pub fn name(self) -> &'static str {
        match self {
            IosTarget::SimX86_64 => "sim-x86_64",
            IosTarget::SimArm64 => "sim-arm64",
            IosTarget::Device => "device-arm64",
        }
    }

    /// The Rust target triple.
    pub fn triple(self) -> &'static str {
        match self {
            IosTarget::SimX86_64 => "x86_64-apple-ios",
            IosTarget::SimArm64 => "aarch64-apple-ios-sim",
            IosTarget::Device => "aarch64-apple-ios",
        }
    }

    pub fn platform(self) -> Platform {
        match self {
            IosTarget::SimX86_64 | IosTarget::SimArm64 => Platform::Simulator,
            IosTarget::Device => Platform::Device,
        }
    }
}

/// What a device build needs beyond the simulator's (task T424).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceOptions {
    /// `CFBundleVersion`: the App Store build number, higher than every earlier upload of the app.
    pub build: u32,
    /// The Apple developer team that signs the app: the prefix of its application identifier and Keychain group.
    pub team: String,
    /// `CFBundleShortVersionString`: the version people see.
    pub marketing_version: String,
}

/// The parsed `ios` command line.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub version: Version,
    pub out: PathBuf,
    pub target: IosTarget,
    /// `--self-test`: the simulator self-test build (crewcraft's feature `selftest`).
    pub self_test: bool,
    /// Set exactly when the target is [`IosTarget::Device`].
    pub device: Option<DeviceOptions>,
}

/// Checks a team identifier: ten capital letters and digits, as Apple issues them.
pub fn check_team(team: &str) -> Result<()> {
    if team.len() == 10 && team.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()) {
        Ok(())
    } else {
        Err(Error::new(format!("team {team:?}: expected the 10-character Apple developer team ID")))
    }
}

/// Checks a `CFBundleShortVersionString`: one to three numbers joined by dots, without leading zeros.
pub fn check_marketing_version(text: &str) -> Result<()> {
    let parts: Vec<&str> = text.split('.').collect();
    let number = |part: &&str| {
        !part.is_empty() && part.len() <= 9 && part.bytes().all(|byte| byte.is_ascii_digit()) && (*part == "0" || !part.starts_with('0'))
    };
    if (1..=3).contains(&parts.len()) && parts.iter().all(number) {
        Ok(())
    } else {
        Err(Error::new(format!("marketing version {text:?}: expected one to three numbers joined by dots, such as 2026.12.1")))
    }
}

/// Parses the arguments after `ios`.
pub fn parse_args(args: &[String]) -> Result<Options> {
    let mut version = None;
    let mut out = None;
    let mut target = None;
    let mut self_test = false;
    let mut build = None;
    let mut team = None;
    let mut marketing_version = None;
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let mut value = || rest.next().ok_or_else(|| Error::new(format!("{flag} needs a value\n\n{USAGE}")));
        match flag.as_str() {
            "--version" => version = Some(Version::parse(value()?)?),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--target" => {
                let parsed = IosTarget::parse(value()?)?;
                if target.is_some_and(|earlier| earlier != parsed) {
                    return Err(Error::new(format!("cargo xtask ios builds one target at a time\n\n{USAGE}")));
                }
                target = Some(parsed);
            }
            "--self-test" => self_test = true,
            "--build" => {
                let text = value()?;
                let number = text.parse::<u32>().ok().filter(|number| *number > 0 && !text.starts_with('0'));
                build = Some(number.ok_or_else(|| Error::new(format!("--build {text:?}: expected a whole number from 1")))?);
            }
            "--team" => {
                let text = value()?;
                check_team(text)?;
                team = Some(text.clone());
            }
            "--marketing-version" => {
                let text = value()?;
                check_marketing_version(text)?;
                marketing_version = Some(text.clone());
            }
            _ => return Err(Error::new(format!("unknown argument {flag:?}\n\n{USAGE}"))),
        }
    }
    let version = version.ok_or_else(|| Error::new(format!("--version is required\n\n{USAGE}")))?;
    let out = out.ok_or_else(|| Error::new(format!("--out is required\n\n{USAGE}")))?;
    let target = target.unwrap_or_else(IosTarget::host_default);
    let device = if target == IosTarget::Device {
        let build = build.ok_or_else(|| Error::new(format!("a device build needs --build, the App Store build number\n\n{USAGE}")))?;
        let team = team.ok_or_else(|| Error::new(format!("a device build needs --team, the Apple developer team that signs it\n\n{USAGE}")))?;
        Some(DeviceOptions { build, team, marketing_version: marketing_version.unwrap_or_else(|| short_version(&version)) })
    } else {
        if build.is_some() || team.is_some() || marketing_version.is_some() {
            return Err(Error::new(format!("--build, --team and --marketing-version are for --target device-arm64 only\n\n{USAGE}")));
        }
        None
    };
    Ok(Options { version, out, target, self_test, device })
}

/// `CFBundleShortVersionString`: the release's three numbers, the only form the App Store accepts. The pre-release
/// shows in `CFBundleVersion`, which is the MSI and macOS numbering (`0.1.0-beta.1` is `0.1.201`).
pub fn short_version(version: &Version) -> String {
    format!("{}.{}.{}", version.major, version.minor, version.patch)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

const PLIST_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
     <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
     <plist version=\"1.0\">\n<dict>\n";

/// The Xcode and iOS SDK that built a device build. The App Store reads them from the `Info.plist` (the `DT` keys
/// and `BuildMachineOSBuild`, which Xcode writes into every app it builds) and refuses builds made with an SDK it
/// no longer takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toolchain {
    /// `xcrun --sdk iphoneos --show-sdk-version`, such as `26.5`.
    pub sdk_version: String,
    /// `xcrun --sdk iphoneos --show-sdk-build-version`.
    pub sdk_build: String,
    /// The first line of `xcodebuild -version` without `Xcode `, such as `26.5`.
    pub xcode_version: String,
    /// The second line of `xcodebuild -version` without `Build version `.
    pub xcode_build: String,
    /// `sw_vers -buildVersion`: the macOS build of the Mac that built it.
    pub machine_build: String,
}

/// `DTXcode` for an Xcode version: its numbers as two digits, one and one (`26.5` is `2650`, `16.2.1` is `1621`,
/// `9.4` is `0940`).
pub fn dt_xcode(version: &str) -> Result<String> {
    let invalid = || Error::new(format!("Xcode version {version:?}: expected MAJOR.MINOR or MAJOR.MINOR.PATCH"));
    let parts: Vec<u32> = version.split('.').map(|part| part.parse::<u32>().map_err(|_| invalid())).collect::<Result<_>>()?;
    match parts.as_slice() {
        [major, minor] if *major < 100 && *minor < 10 => Ok(format!("{major:02}{minor}0")),
        [major, minor, patch] if *major < 100 && *minor < 10 && *patch < 10 => Ok(format!("{major:02}{minor}{patch}")),
        _ => Err(invalid()),
    }
}

/// Reads `xcodebuild -version`'s output: (`26.5`, the build).
pub fn parse_xcodebuild_version(text: &str) -> Result<(String, String)> {
    let mut lines = text.lines().map(str::trim);
    let version = lines.next().and_then(|line| line.strip_prefix("Xcode "));
    let build = lines.next().and_then(|line| line.strip_prefix("Build version "));
    match (version, build) {
        (Some(version), Some(build)) if !version.is_empty() && !build.is_empty() => Ok((version.to_string(), build.to_string())),
        _ => Err(Error::new(format!("unexpected `xcodebuild -version` output: {text:?}"))),
    }
}

impl Toolchain {
    /// The `Info.plist` keys Xcode writes about itself, as (key, value).
    pub fn plist_entries(&self) -> Result<Vec<(&'static str, String)>> {
        Ok(vec![
            ("BuildMachineOSBuild", self.machine_build.clone()),
            ("DTCompiler", "com.apple.compilers.llvm.clang.1_0".to_string()),
            ("DTPlatformBuild", self.sdk_build.clone()),
            ("DTPlatformName", "iphoneos".to_string()),
            ("DTPlatformVersion", self.sdk_version.clone()),
            ("DTSDKBuild", self.sdk_build.clone()),
            ("DTSDKName", format!("iphoneos{}", self.sdk_version)),
            ("DTXcode", dt_xcode(&self.xcode_version)?),
            ("DTXcodeBuild", self.xcode_build.clone()),
        ])
    }
}

/// Writes the `Info.plist` from its string keys (sorted here), then the structured keys every build has.
fn bundle_plist(mut strings: Vec<(&'static str, String)>, platform: Platform, icon_set: bool) -> String {
    strings.sort_by(|a, b| a.0.cmp(b.0));
    let mut text = String::from(PLIST_HEAD);
    for (key, value) in strings {
        text.push_str(&format!("\t<key>{key}</key>\n\t<string>{}</string>\n", escape(&value)));
    }
    // The home-screen icon: PNG files in the bundle, found by name. A device build also names the asset catalog's
    // icon set, which holds the App Store icon (T424).
    let icon_name = if icon_set { format!("\t\t\t<key>CFBundleIconName</key>\n\t\t\t<string>{ICON_SET}</string>\n") } else { String::new() };
    text.push_str(&format!(
        "\t<key>CFBundleIcons</key>\n\t<dict>\n\t\t<key>CFBundlePrimaryIcon</key>\n\t\t<dict>\n\t\t\t<key>CFBundleIconFiles</key>\n\
         \t\t\t<array>\n\t\t\t\t<string>{ICON_NAME}</string>\n\t\t\t</array>\n{icon_name}\t\t</dict>\n\t</dict>\n"
    ));
    text.push_str(&format!("\t<key>CFBundleSupportedPlatforms</key>\n\t<array>\n\t\t<string>{}</string>\n\t</array>\n", platform.plist_name()));
    // Invitation links (task T423): iOS opens the app for a `crewcraft://` link and hands it to the scene delegate.
    text.push_str(&format!(
        "\t<key>CFBundleURLTypes</key>\n\t<array>\n\t\t<dict>\n\t\t\t<key>CFBundleURLName</key>\n\t\t\t<string>{BUNDLE_ID}</string>\n\
         \t\t\t<key>CFBundleURLSchemes</key>\n\t\t\t<array>\n\t\t\t\t<string>{URL_SCHEME}</string>\n\t\t\t</array>\n\t\t</dict>\n\t</array>\n"
    ));
    text.push_str("\t<key>LSRequiresIPhoneOS</key>\n\t<true/>\n");
    // iPhone only for now (1 = iPhone); an iPad runs it in its iPhone mode.
    text.push_str("\t<key>UIDeviceFamily</key>\n\t<array>\n\t\t<integer>1</integer>\n\t</array>\n");
    // A device build is arm64 only, and the App Store refuses an upload whose program has a 64-bit slice unless the
    // app says so here (T424).
    if platform == Platform::Device {
        text.push_str("\t<key>UIRequiredDeviceCapabilities</key>\n\t<array>\n\t\t<string>arm64</string>\n\t</array>\n");
    }
    // An empty launch screen: the system background until the first frame, and the app fills the whole screen
    // instead of running letterboxed at an old iPhone size.
    text.push_str("\t<key>UILaunchScreen</key>\n\t<dict/>\n");
    // The system's sheet for a received photo offers to save it to the library, and iOS ends an app that does not say why
    // (T429). CrewCraft itself never opens the library: the system's picker gives it only what the person picks.
    text.push_str(
        "\t<key>NSPhotoLibraryAddUsageDescription</key>\n\t<string>Saves a photo or video from a conversation when you ask for it.</string>\n",
    );
    // A call goes on while another app is in front or the screen is locked (T455).
    text.push_str("\t<key>UIBackgroundModes</key>\n\t<array>\n\t\t<string>audio</string>\n\t</array>\n");
    // The one scene the app shows its window in, and the class UIKit tells about it. iOS does not start an app built
    // with the iOS 27 SDK that names none (T419).
    text.push_str(&format!(
        "\t<key>UIApplicationSceneManifest</key>\n\t<dict>\n\t\t<key>UIApplicationSupportsMultipleScenes</key>\n\t\t<false/>\n\
         \t\t<key>UISceneConfigurations</key>\n\t\t<dict>\n\t\t\t<key>UIWindowSceneSessionRoleApplication</key>\n\t\t\t<array>\n\
         \t\t\t\t<dict>\n\t\t\t\t\t<key>UISceneConfigurationName</key>\n\t\t\t\t\t<string>CrewCraft</string>\n\
         \t\t\t\t\t<key>UISceneDelegateClassName</key>\n\t\t\t\t\t<string>{SCENE_DELEGATE}</string>\n\
         \t\t\t\t</dict>\n\t\t\t</array>\n\t\t</dict>\n\t</dict>\n"
    ));
    text.push_str("\t<key>UIRequiresFullScreen</key>\n\t<true/>\n");
    text.push_str("\t<key>UISupportedInterfaceOrientations</key>\n\t<array>\n\t\t<string>UIInterfaceOrientationPortrait</string>\n\t</array>\n");
    text.push_str("</dict>\n</plist>\n");
    text
}

/// Why the app asks for local network access. iOS asks people before an app reaches an address on their own
/// network, and a CrewCraft server often is one (an office server, a home lab); without this text the request is
/// unexplained (T425: found on a real iPhone, where the connection waits until the person answers).
pub const LOCAL_NETWORK_USAGE: &str = "CrewCraft connects to your organization's chat server, which may be on this network.";

/// The string keys every build has: the bundle's identity, its versions, the oldest iOS, and why it asks for the local network, the microphone and the camera.
fn common_strings(short: String, bundle_version: String) -> Vec<(&'static str, String)> {
    vec![
        ("NSLocalNetworkUsageDescription", LOCAL_NETWORK_USAGE.to_string()),
        ("NSCameraUsageDescription", macos::CAMERA_USAGE.to_string()),
        ("NSMicrophoneUsageDescription", macos::MICROPHONE_USAGE.to_string()),
        ("CFBundleDevelopmentRegion", "en".to_string()),
        ("CFBundleDisplayName", "CrewCraft".to_string()),
        ("CFBundleExecutable", EXECUTABLE.to_string()),
        ("CFBundleIdentifier", BUNDLE_ID.to_string()),
        ("CFBundleInfoDictionaryVersion", "6.0".to_string()),
        ("CFBundleName", "CrewCraft".to_string()),
        ("CFBundlePackageType", "APPL".to_string()),
        ("CFBundleShortVersionString", short),
        ("CFBundleVersion", bundle_version),
        ("MinimumOSVersion", MINIMUM_OS.to_string()),
    ]
}

/// The simulator app's `Info.plist`, in the XML property-list format.
pub fn info_plist(version: &Version, platform: Platform) -> String {
    bundle_plist(common_strings(short_version(version), macos::bundle_version(version)), platform, false)
}

/// A device build's `Info.plist` (task T424): the build number as `CFBundleVersion`, the marketing version, the
/// toolchain's keys and the asset catalog's icon set.
pub fn device_info_plist(device: &DeviceOptions, toolchain: &Toolchain) -> Result<String> {
    device_info_plist_with(device, toolchain, false)
}

/// [`device_info_plist`], and for a self-test build (task T425) the [`SELF_TEST_KEY`] marker.
pub fn device_info_plist_with(device: &DeviceOptions, toolchain: &Toolchain, self_test: bool) -> Result<String> {
    let mut strings = common_strings(device.marketing_version.clone(), device.build.to_string());
    strings.extend(toolchain.plist_entries()?);
    if self_test {
        strings.push((SELF_TEST_KEY, "test build with a built-in test account: never upload".to_string()));
    }
    Ok(bundle_plist(strings, Platform::Device, true))
}

/// The archive folder a device build writes: [`SELF_TEST_ARCHIVE_DIR`] for a self-test build, else [`ARCHIVE_DIR`].
pub fn archive_dir(self_test: bool) -> &'static str {
    if self_test { SELF_TEST_ARCHIVE_DIR } else { ARCHIVE_DIR }
}

/// Renders the [`ICONS`] from the SVG, as (file name, png).
pub fn render_icons(svg: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    ICONS.iter().map(|&(scale, size)| Ok((icon_file(scale), icon::render_png(svg, size)?))).collect()
}

/// The icon artwork with its tile drawn edge to edge, for the iPhone icons: iOS rounds the corners itself, and the
/// App Store refuses an icon with transparent pixels. Fails when the artwork's tile is not exactly [`TILE`].
pub fn full_bleed_svg(svg: &[u8]) -> Result<Vec<u8>> {
    let text = std::str::from_utf8(svg).map_err(|_| Error::new("the icon SVG is not UTF-8"))?;
    if text.matches(TILE).count() != 1 {
        return Err(Error::new(format!("the icon SVG no longer has exactly one tile {TILE:?}; update ios::TILE")));
    }
    Ok(text.replacen(TILE, FULL_BLEED_TILE, 1).into_bytes())
}

/// A PNG of 8-bit RGB pixels with no alpha channel (colour type 2), from `width * height * 3` bytes.
pub fn rgb_png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>> {
    let row = width as usize * 3;
    if width == 0 || height == 0 || rgb.len() != row * height as usize {
        return Err(Error::new(format!("{} bytes are not a {width}x{height} RGB image", rgb.len())));
    }
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgb.chunks_exact(row) {
        raw.push(0); // filter type None
        raw.extend_from_slice(line);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&raw)?;
    let data = encoder.finish()?;
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]); // depth 8, RGB, deflate, adaptive filtering, no interlace
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, body) in [(b"IHDR", header.as_slice()), (b"IDAT", data.as_slice()), (b"IEND", &[][..])] {
        let length = u32::try_from(body.len()).map_err(|_| Error::new("a PNG chunk is too large"))?;
        png.extend_from_slice(&length.to_be_bytes());
        png.extend_from_slice(kind);
        png.extend_from_slice(body);
        let mut crc = Crc::new();
        crc.update(kind);
        crc.update(body);
        png.extend_from_slice(&crc.sum().to_be_bytes());
    }
    Ok(png)
}

/// Renders the full-bleed artwork as an opaque RGB PNG of `size` pixels. Fails if any pixel is not fully opaque.
pub fn opaque_icon(svg: &[u8], size: u32) -> Result<Vec<u8>> {
    let full = full_bleed_svg(svg)?;
    let tree = Tree::from_data(&full, &SvgOptions::default()).map_err(|error| Error::new(format!("reading the icon SVG: {error}")))?;
    let mut pixmap = Pixmap::new(size, size).ok_or_else(|| Error::new(format!("icon size {size} is not valid")))?;
    let view = tree.size();
    resvg::render(&tree, Transform::from_scale(size as f32 / view.width(), size as f32 / view.height()), &mut pixmap.as_mut());
    let mut rgb = Vec::with_capacity(size as usize * size as usize * 3);
    let (pixels, _) = pixmap.data().as_chunks::<4>();
    for pixel in pixels {
        if pixel[3] != 255 {
            return Err(Error::new(format!("the {size} px iPhone icon has a transparent pixel; the App Store refuses it")));
        }
        rgb.extend_from_slice(&pixel[..3]);
    }
    rgb_png(size, size, &rgb)
}

/// A device build's home-screen icons: the [`ICONS`], full bleed and opaque, as (file name, png).
pub fn device_icons(svg: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    ICONS.iter().map(|&(scale, size)| Ok((icon_file(scale), opaque_icon(svg, size)?))).collect()
}

/// The asset catalog given to `actool` for a device build: one icon set holding the 1024-pixel App Store icon, from
/// which `actool` makes every size it needs into `Assets.car`. Paths start with [`ASSET_CATALOG`].
pub fn asset_catalog(svg: &[u8]) -> Result<Vec<TreeFile>> {
    let catalog = "{\n  \"info\" : {\n    \"author\" : \"xcode\",\n    \"version\" : 1\n  }\n}\n";
    let icon_set = format!(
        "{{\n  \"images\" : [\n    {{\n      \"filename\" : \"{APP_STORE_ICON_FILE}\",\n      \"idiom\" : \"universal\",\n      \
         \"platform\" : \"ios\",\n      \"size\" : \"{APP_STORE_ICON}x{APP_STORE_ICON}\"\n    }}\n  ],\n  \"info\" : {{\n    \
         \"author\" : \"xcode\",\n    \"version\" : 1\n  }}\n}}\n"
    );
    let set = format!("{ASSET_CATALOG}/{ICON_SET}.appiconset");
    Ok(vec![
        TreeFile::new(format!("{ASSET_CATALOG}/Contents.json"), 0o644, catalog.as_bytes().to_vec()),
        TreeFile::new(format!("{set}/{APP_STORE_ICON_FILE}"), 0o644, opaque_icon(svg, APP_STORE_ICON)?),
        TreeFile::new(format!("{set}/Contents.json"), 0o644, icon_set.into_bytes()),
    ])
}

/// The entitlements a device build's archive is signed with (task T424): its application identifier and team, and
/// the Keychain access group that keeps the device key (T422), all under the team's prefix as on every iPhone. The
/// distribution signing checks them against the App Store profile and adds what the profile grants.
pub fn device_entitlements(team: &str) -> Result<String> {
    check_team(team)?;
    Ok(format!(
        "{PLIST_HEAD}\t<key>application-identifier</key>\n\t<string>{team}.{BUNDLE_ID}</string>\n\
         \t<key>com.apple.developer.team-identifier</key>\n\t<string>{team}</string>\n\
         \t<key>keychain-access-groups</key>\n\t<array>\n\t\t<string>{team}.{BUNDLE_ID}</string>\n\t</array>\n</dict>\n</plist>\n"
    ))
}

/// The archive's own `Info.plist`, the one `xcodebuild -exportArchive` reads to find the app and its versions.
/// `created` is the source date (Unix seconds), so the same commit writes the same archive.
pub fn archive_info_plist(device: &DeviceOptions, created: u64) -> Result<String> {
    check_team(&device.team)?;
    let seconds = i64::try_from(created).map_err(|_| Error::new("the source date is out of range"))?;
    let date = DateTime::from_timestamp(seconds, 0).ok_or_else(|| Error::new("the source date is out of range"))?;
    Ok(format!(
        "{PLIST_HEAD}\t<key>ApplicationProperties</key>\n\t<dict>\n\
         \t\t<key>ApplicationPath</key>\n\t\t<string>{ARCHIVE_APP_PATH}</string>\n\
         \t\t<key>Architectures</key>\n\t\t<array>\n\t\t\t<string>arm64</string>\n\t\t</array>\n\
         \t\t<key>CFBundleIdentifier</key>\n\t\t<string>{BUNDLE_ID}</string>\n\
         \t\t<key>CFBundleShortVersionString</key>\n\t\t<string>{}</string>\n\
         \t\t<key>CFBundleVersion</key>\n\t\t<string>{}</string>\n\
         \t\t<key>Team</key>\n\t\t<string>{}</string>\n\t</dict>\n\
         \t<key>ArchiveVersion</key>\n\t<integer>2</integer>\n\
         \t<key>CreationDate</key>\n\t<date>{}</date>\n\
         \t<key>Name</key>\n\t<string>CrewCraft</string>\n\
         \t<key>SchemeName</key>\n\t<string>CrewCraft</string>\n</dict>\n</plist>\n",
        escape(&device.marketing_version),
        device.build,
        device.team,
        format_args!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", date.year(), date.month(), date.day(), date.hour(), date.minute(), date.second()),
    ))
}

/// The files of `CrewCraft.app`, with paths starting `CrewCraft.app/`. An iOS bundle is flat: the program, the
/// `Info.plist` and the icons sit at its top. `docs` are the license files, placed in `licenses/`.
pub fn bundle_files(info_plist: &str, binary: &[u8], icons: &[(String, Vec<u8>)], docs: &[(String, Vec<u8>)]) -> Vec<TreeFile> {
    let mut files = vec![
        TreeFile::new(format!("{APP_DIR}/Info.plist"), 0o644, info_plist.as_bytes().to_vec()),
        TreeFile::new(format!("{APP_DIR}/PkgInfo"), 0o644, b"APPL????".to_vec()),
        TreeFile::new(format!("{APP_DIR}/{EXECUTABLE}"), 0o755, binary),
    ];
    for (name, png) in icons {
        files.push(TreeFile::new(format!("{APP_DIR}/{name}"), 0o644, png.clone()));
    }
    for (name, data) in docs {
        files.push(TreeFile::new(format!("{APP_DIR}/licenses/{name}"), 0o644, data.clone()));
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// The simulator app's files ([`bundle_files`] with [`info_plist`]).
pub fn app_files(version: &Version, platform: Platform, binary: &[u8], icons: &[(String, Vec<u8>)], docs: &[(String, Vec<u8>)]) -> Vec<TreeFile> {
    bundle_files(&info_plist(version, platform), binary, icons, docs)
}

/// Checks a built program: a 64-bit Mach-O for the target's CPU, linked for the target's platform and for
/// [`MINIMUM_OS`] (the `LC_BUILD_VERSION` load command), so the bundle never says one thing and the program another.
pub fn check_program(data: &[u8], target: IosTarget) -> Result<()> {
    linkage::check_macho(data, target.triple())?;
    let read_error = |error: object::Error| Error::new(format!("reading the Mach-O program's load commands: {error}"));
    // Only the header and the load commands are read: the check needs nothing else.
    let header = MachHeader64::<Endianness>::parse(data, 0).map_err(read_error)?;
    let endian = header.endian().map_err(read_error)?;
    let mut commands = header.load_commands(endian, data, 0).map_err(read_error)?;
    let mut build = None;
    while let Some(command) = commands.next().map_err(read_error)? {
        if let Some(found) = command.build_version().map_err(read_error)? {
            build = Some((found.platform.get(endian), found.minos.get(endian)));
        }
    }
    let (platform, minos) = build.ok_or_else(|| Error::new("the program has no LC_BUILD_VERSION, so the platform it was built for is unknown"))?;
    if platform != target.platform().macho_platform() {
        return Err(Error::new(format!(
            "the program is built for Mach-O platform {platform}, not {} ({:?})",
            target.platform().macho_platform(),
            target.platform()
        )));
    }
    if minos != MINIMUM_OS_MACHO {
        return Err(Error::new(format!(
            "the program is linked for iOS {}.{}, not {MINIMUM_OS}; IPHONEOS_DEPLOYMENT_TARGET was not applied",
            minos >> 16,
            (minos >> 8) & 0xff
        )));
    }
    Ok(())
}

/// Fails unless this is a Mac: the iOS targets link against Apple's SDK and the bundle is signed with `codesign`.
pub fn require_macos() -> Result<()> {
    if cfg!(target_os = "macos") {
        Ok(())
    } else {
        Err(Error::new("cargo xtask ios runs on macOS only: it builds with Xcode's iOS SDK and signs with codesign (docs/RELEASE.md)"))
    }
}

/// The entitlements a simulator build carries (task T422): a Keychain access group named after the bundle, without
/// which the simulator's Keychain refuses the app (`errSecMissingEntitlement`) and the device key cannot be kept. As
/// Xcode does for the simulator, they are linked into the program as its `__TEXT,__entitlements` section; the ad-hoc
/// signature carries none. A device build is signed with [`device_entitlements`] instead.
pub fn simulator_entitlements() -> String {
    format!("{PLIST_HEAD}\t<key>keychain-access-groups</key>\n\t<array>\n\t\t<string>{BUNDLE_ID}</string>\n\t</array>\n</dict>\n</plist>\n")
}

/// Builds the client for `target` and returns the program's path.
fn cargo_build(root: &Path, target: IosTarget, epoch: u64, self_test: bool, version: &Version) -> Result<PathBuf> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let place = match target.platform() {
        Platform::Simulator => "the iOS Simulator",
        Platform::Device => "iPhones",
    };
    println!("== building {CLIENT} for {place} ({}, {})", target.name(), target.triple());
    let mut command = Command::new(&cargo);
    command.current_dir(root).args(["build", "--release", "--locked", "--target", target.triple(), "-p", CLIENT]);
    if self_test {
        command.args(["--features", "selftest"]);
    }
    let mut rustflags = dist::release_rustflags(root);
    if target.platform() == Platform::Simulator {
        let entitlements = dist::work_dir(root, "ios-entitlements")?.join("simulator.entitlements");
        fs::write(&entitlements, simulator_entitlements()).context(|| format!("writing {}", entitlements.display()))?;
        rustflags.push("\u{1f}-Clink-arg=-Wl,-sectcreate,__TEXT,__entitlements,");
        rustflags.push(entitlements.as_os_str());
    }
    let (stamp, stamped) = dist::version_stamp(version);
    let status = command
        .env(stamp, stamped)
        .env("SOURCE_DATE_EPOCH", epoch.to_string())
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols")
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags)
        .env("IPHONEOS_DEPLOYMENT_TARGET", MINIMUM_OS)
        .env_remove("RUSTFLAGS")
        .status()
        .context(|| "running cargo build".to_string())?;
    if !status.success() {
        return Err(Error::new(format!("cargo build for {} failed ({status})", target.triple())));
    }
    Ok(dist::target_dir(root).join(target.triple()).join("release").join(EXECUTABLE))
}

/// Runs a tool and returns its standard output, trimmed.
fn capture(command: &mut Command, what: &str) -> Result<String> {
    let output = command.output().context(|| format!("running {what}"))?;
    if !output.status.success() {
        return Err(Error::new(format!("{what} failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Reads the [`Toolchain`] from this Mac's Xcode.
fn read_toolchain() -> Result<Toolchain> {
    let sdk = |flag: &str| capture(Command::new("xcrun").args(["--sdk", "iphoneos", flag]), &format!("xcrun --sdk iphoneos {flag}"));
    let (xcode_version, xcode_build) = parse_xcodebuild_version(&capture(Command::new("xcodebuild").arg("-version"), "xcodebuild -version")?)?;
    Ok(Toolchain {
        sdk_version: sdk("--show-sdk-version")?,
        sdk_build: sdk("--show-sdk-build-version")?,
        xcode_version,
        xcode_build,
        machine_build: capture(Command::new("sw_vers").arg("-buildVersion"), "sw_vers -buildVersion")?,
    })
}

/// Writes `files` (paths starting `CrewCraft.app/`) as `<out>/CrewCraft.app`, replacing an earlier one.
fn write_app(out: &Path, files: &[TreeFile]) -> Result<PathBuf> {
    fs::create_dir_all(out).context(|| format!("creating {}", out.display()))?;
    let app = out.join(APP_DIR);
    if app.exists() {
        fs::remove_dir_all(&app).context(|| format!("removing the earlier {}", app.display()))?;
    }
    // The paths already start with `CrewCraft.app/`, so they are written under a staging folder and moved.
    let staging = out.join(format!(".{APP_DIR}.partial"));
    if staging.exists() {
        fs::remove_dir_all(&staging).context(|| format!("removing {}", staging.display()))?;
    }
    crate::appimage::write_appdir(&staging, files)?;
    fs::rename(staging.join(APP_DIR), &app).context(|| format!("writing {}", app.display()))?;
    fs::remove_dir(&staging).context(|| format!("removing {}", staging.display()))?;
    Ok(app)
}

/// Runs `ios`: builds the program, checks it, and writes `<out>/CrewCraft.app` signed ad hoc (simulator) or
/// `<out>/CrewCraft.xcarchive` (device), replacing an earlier one.
pub fn run(options: &Options) -> Result<()> {
    require_macos()?;
    let root = dist::workspace_root()?;
    let epoch = dist::source_date_epoch(&root)?;
    // The program prints the version it is stamped with (`--version` and its first log line).
    let program = cargo_build(&root, options.target, epoch, options.self_test, &options.version)?;
    let binary = fs::read(&program).context(|| format!("reading {}", program.display()))?;
    check_program(&binary, options.target)?;
    let svg = fs::read(root.join("assets/icon/crewcraft.svg")).context(|| "reading the icon SVG".to_string())?;
    let docs = dist::license_files(&root, CLIENT, &[options.target.triple()], false)?;
    match &options.device {
        None => {
            let files = app_files(&options.version, options.target.platform(), &binary, &render_icons(&svg)?, &docs);
            let app = write_app(&options.out, &files)?;
            macos::adhoc_sign(&app)?;
            println!("   {} ({} bytes program, signed ad hoc)", app.display(), binary.len());
            println!("== install it: xcrun simctl install booted {}", app.display());
            println!("   start it:   xcrun simctl launch booted {BUNDLE_ID}");
            Ok(())
        }
        Some(device) => archive_device(&root, options, device, epoch, &binary, &svg, &docs),
    }
}

/// The device half of [`run`]: the app with its asset catalog, in an Xcode archive signed ad hoc with
/// [`device_entitlements`].
fn archive_device(
    root: &Path,
    options: &Options,
    device: &DeviceOptions,
    epoch: u64,
    binary: &[u8],
    svg: &[u8],
    docs: &[(String, Vec<u8>)],
) -> Result<()> {
    let toolchain = read_toolchain()?;
    println!("   Xcode {} ({}), iOS SDK {}", toolchain.xcode_version, toolchain.xcode_build, toolchain.sdk_version);
    let files = bundle_files(&device_info_plist_with(device, &toolchain, options.self_test)?, binary, &device_icons(svg)?, docs);
    let work = dist::work_dir(root, "ios-device")?;
    let app = write_app(&work, &files)?;

    // The App Store icon: actool compiles the catalog into Assets.car in the app.
    let catalog_root = work.join("catalog");
    if catalog_root.exists() {
        fs::remove_dir_all(&catalog_root).context(|| format!("removing {}", catalog_root.display()))?;
    }
    crate::appimage::write_appdir(&catalog_root, &asset_catalog(svg)?)?;
    let partial = work.join("actool-partial.plist");
    capture(
        Command::new("xcrun")
            .args(["actool", "--compile"])
            .arg(&app)
            .args(["--platform", "iphoneos", "--minimum-deployment-target", MINIMUM_OS, "--app-icon", ICON_SET, "--target-device", "iphone"])
            .arg("--output-partial-info-plist")
            .arg(&partial)
            .args(["--output-format", "human-readable-text", "--errors", "--warnings"])
            .arg(catalog_root.join(ASSET_CATALOG)),
        "actool",
    )?;
    if !app.join("Assets.car").is_file() {
        return Err(Error::new("actool wrote no Assets.car: the App Store icon is missing"));
    }

    let entitlements = work.join("device.entitlements");
    fs::write(&entitlements, device_entitlements(&device.team)?).context(|| format!("writing {}", entitlements.display()))?;
    capture(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--timestamp=none", "--generate-entitlement-der", "--entitlements"])
            .arg(&entitlements)
            .arg(&app),
        "codesign",
    )?;
    capture(Command::new("codesign").args(["--verify", "--strict"]).arg(&app), "codesign --verify")?;

    fs::create_dir_all(&options.out).context(|| format!("creating {}", options.out.display()))?;
    let archive = options.out.join(archive_dir(options.self_test));
    if archive.exists() {
        fs::remove_dir_all(&archive).context(|| format!("removing the earlier {}", archive.display()))?;
    }
    let applications = archive.join("Products/Applications");
    fs::create_dir_all(&applications).context(|| format!("creating {}", applications.display()))?;
    fs::rename(&app, applications.join(APP_DIR)).context(|| format!("moving the app into {}", archive.display()))?;
    fs::write(archive.join("Info.plist"), archive_info_plist(device, epoch)?).context(|| format!("writing {}/Info.plist", archive.display()))?;
    println!(
        "   {} (build {}, version {}, team {}, {} bytes program, signed ad hoc with its entitlements)",
        archive.display(),
        device.build,
        device.marketing_version,
        device.team,
        binary.len()
    );
    if options.self_test {
        println!("== a SELF-TEST build (it carries a test account): never upload it. Export it for a test iPhone with a");
        println!("   development profile (method debugging), install it with `xcrun devicectl device install app`, and read");
        println!("   its result with `xcrun devicectl device process launch --console {BUNDLE_ID}` (docs/RELEASE.md).");
        return Ok(());
    }
    println!("== sign and upload it with the team's distribution identity (docs/RELEASE.md):");
    println!(
        "   xcodebuild -exportArchive -archivePath {} -exportOptionsPlist <options.plist> -exportPath <dir> -allowProvisioningUpdates",
        archive.display()
    );
    Ok(())
}
