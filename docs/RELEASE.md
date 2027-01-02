# Release packages

`cargo xtask dist` builds the release binaries and writes the release assets plus `SHA256SUMS.txt`: the Linux and
Windows assets on one Linux x86_64 machine, the macOS assets on a Mac ([below](#macos)). The packages are written in
Rust (`xtask/`). These are not: the MinGW-w64 linker for the Windows binaries, `mksquashfs` for the AppImage's image,
the prebuilt AppImage runtime at the front of the AppImage, Apple's `lipo` and `hdiutil` on the Mac, the Android
NDK's linker and `aapt2` for the Android app ([below](#android)), and Xcode's iOS SDK and `codesign` for the iPhone
app ([below](#ios-simulator)) ([NON-RUST-DEPENDENCIES.md](NON-RUST-DEPENDENCIES.md)).

## Build the release packages

On Linux x86_64 (Debian or Ubuntu shown), with Rust 1.95:

```sh
rustup target add x86_64-pc-windows-gnu
sudo apt-get install gcc-mingw-w64-x86-64 squashfs-tools   # the Windows linker; mksquashfs for the AppImage

cargo xtask dist --out dist --appimage-runtime /path/to/runtime-x86_64
(cd dist && sha256sum -c SHA256SUMS.txt)
```

The packages carry the date version of the checked-out commit, such as `2026.12.2` ([Versions](#versions)); `dist`
prints it first.

The AppImage runtime is the file `runtime-x86_64` of release `20251108` of
[AppImage/type2-runtime](https://github.com/AppImage/type2-runtime/releases/tag/20251108). Get it yourself and pass its
path with `--appimage-runtime` or `CREWCRAFT_APPIMAGE_RUNTIME`; the build never downloads it, and refuses a file whose
SHA-256 is not `2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d`. `--no-appimage` leaves the
AppImage out.

`--target linux-x86_64` or `--target windows-x86_64` builds one platform (both when the flag is left out; it can be
repeated; on a Mac the default is `macos-universal`). Each run rewrites `SHA256SUMS.txt` over every asset in the output folder, so two runs into one folder give
one list.

Nobody sets the version by hand. `dist` derives it from the commit and stamps both binaries with it, so
`crewcraft --version` and `crewcraft-server --version` print it; `--version <YEAR.MONTH.DAY>` is optional and, when
given, must equal the derived version. `workspace.package.version` in `Cargo.toml` stays `0.0.0`, the version an
unstamped build (`cargo build`, `cargo run`) prints, and `ci/validate.sh` refuses any other value.

## Verify a release candidate

Build the desktop and server packages from the same clean Git revision on both builders; the
same commit gives both the same version. Give each build an empty package directory and a separate
receipt path outside that directory. Candidate mode (`--receipt`) refuses a `--version` other than
the commit's, a dirty checkout, or a Linux build without the required AppImage.

```sh
# On the Linux builder, from the repository root.
cargo xtask dist --out ../linux-windows --receipt ../linux-windows.receipt \
  --appimage-runtime /path/to/runtime-x86_64
# On the macOS builder, from the same revision.
cargo xtask dist --out ../macos --receipt ../macos.receipt --target macos-universal
```

Copy the seven packages into a fresh staging directory. Keep the two receipts beside the directory
for verification. Use the full Git SHA selected for this release, and run preflight in a checkout
that has that commit: the version it checks is the commit's date version (`--version` is optional
and must equal it).

```sh
cargo xtask preflight --commit "$RELEASE_COMMIT" --dir ../staged-packages \
  --receipt ../linux-windows.receipt --receipt ../macos.receipt
(cd ../staged-packages && sha256sum -c SHA256SUMS.txt)
```

Preflight checks the exact file list, version, source revision in each receipt, and checksum of
each package before writing `SHA256SUMS.txt`. Retain the receipts with the build evidence. A
receipt records what an owned builder produced. Signing and native installation tests each supply
their own release evidence.

## What it writes

| Asset | Contents |
|---|---|
| `crewcraft-<v>-linux-x86_64.deb` | `/usr/bin/crewcraft`; the desktop entry, which also opens `crewcraft://` links; the icon as SVG and as PNG from 16 to 512 px in the hicolor theme; the license files and a Debian `copyright` under `/usr/share/doc/crewcraft/`. `Depends:` is what the binary links, read from it (the build fails on a library it cannot map), plus the OpenGL, keyboard and Wayland-or-X11 libraries the window opens at run time; `Recommends:` lists the rest of the Wayland and X11 libraries |
| `crewcraft-<v>-linux-x86_64.AppImage` | The AppImage runtime, then a SquashFS image (zstd) of an AppDir: `AppRun` (the program), `crewcraft.desktop`, `crewcraft.png`, `.DirIcon`, the `.deb`'s files under `usr/`, and the runtime's `LICENSE`, `LGPL-2.1` and `SOURCE.txt` in `usr/share/licenses/appimage-runtime/`. It uses the system's C library and window libraries: it needs a glibc at least as new as the `.deb`'s `Depends:` names (2.35 for a build on Debian 12) |
| `crewcraft-server-<v>-linux-x86_64.tar.gz` | One folder `crewcraft-server-<v>-linux-x86_64/` with the server, the license files and a `README.txt` on `first-run` and `serve` |
| `crewcraft-<v>-windows-x86_64.msi` | A per-machine install of `crewcraft.exe` and the license files into `Program Files\CrewCraft`, a Start menu and a desktop shortcut, the registration of `crewcraft://` links for the computer (`HKLM\Software\Classes\crewcraft`, removed with the program), and an Installed apps entry with the icon offering Modify (repairs: there is one feature), Repair and Uninstall. Installed apps lists the MSI version (`26.12.2` for `2026.12.2`, [Versions](#versions)), and its comment and `crewcraft.exe`'s file properties carry the date version. A newer MSI removes the older version inside its own install transaction, so a failed or cancelled upgrade leaves the older version installed; an older MSI refuses to install over a newer one. The person's enrolled device lives in their profile and is never touched by install, upgrade, repair or uninstall |
| `crewcraft-server-<v>-windows-x86_64.zip` | The same folder as the Linux archive, with `crewcraft-server.exe` and `.txt` names |
| `SHA256SUMS.txt` | `sha256sum` format, one line per asset |

The MSI is per-machine, so Windows asks for administrator approval. Install it with `msiexec /i <file>.msi`, or
silently with `/qn`; `INSTALLDIR=<folder>` changes the folder. Its UpgradeCode,
`{7B22B52D-5053-41BB-A254-FF039F9B37C3}`, is fixed for every version; never change it, or new versions install beside
old ones instead of replacing them.

The AppImage needs FUSE to mount itself. Without FUSE, `APPIMAGE_EXTRACT_AND_RUN=1 ./crewcraft-<v>-linux-x86_64.AppImage`
unpacks it to a temporary folder and runs it from there; `--appimage-extract` unpacks it to `squashfs-root/`.

The runtime links libfuse, which is under the GNU LGPL 2.1, so anyone may replace it with a runtime they built
(from https://github.com/AppImage/type2-runtime/tree/20251108, or modified) without rebuilding CrewCraft:

```sh
./crewcraft-<v>-linux-x86_64.AppImage --appimage-extract
mksquashfs squashfs-root crewcraft.squashfs -noappend -root-owned -comp zstd
cat my-runtime-x86_64 crewcraft.squashfs > crewcraft.AppImage && chmod +x crewcraft.AppImage
```

## License files

Every package carries `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, the font's `OFL.txt` (not the server) and:

- `THIRD-PARTY-LICENSES.txt`: every crate by others that the program links for the package's target, with its license,
  its source and all license texts it came with. The list is from `cargo tree`, without what only runs during the
  build, so nobody has to keep it. For a Windows or an Android program it also names the parts that the linker
  adds from its own toolchain, which no crate names: `xtask/licenses/README.md` says which, and how to look again after
  a change of toolchain.
- `RUST-LIBRARY-LICENSES.html`: the same for Rust's standard library, as the toolchain ships it.

The app shows them under About, and `crewcraft licenses` prints them (T471): `apps/crewcraft/src/license_files.rs` knows
where each package keeps them, so a package that puts them elsewhere must be added there.

Some crates come without a license text. They get the one of a crate from the same source under the same license, or
else the usual text of Apache-2.0 or MIT, and the file says so. For any other license the build stops: a package must
not leave without it. A notice that stands only in a source file's comment is not found; such code gets its notice in
`NOTICE`, as the RFC 6386 tables have.

`cargo xtask licenses --package <name> --target <triple> --out <file>` writes the first file for a program that is
packaged in another way, such as a container image.

## Versions

The desktop app and the server carry a **date version**: the release date `YEAR.MONTH.DAY` with no leading zeros, such
as `2026.12.2`, so anyone can tell from the version how current an installed app is.

- **Which date.** The calendar day in America/Chicago of the commit being built, from its committer time (`git show -s
  --format=%ct`), not the build machine's clock or time zone. Rebuilding one commit, on any machine, any day, gives the
  same version. US Central time is UTC-6, and UTC-5 from the second Sunday in March at 2:00 to the first Sunday in
  November at 2:00 (the rule since 2007, as in the IANA time zone database); `xtask/src/version.rs` encodes it, and
  `cargo test -p xtask --test t307_release_packages` checks the day boundaries on both sides of each change against
  known times. A commit at 2026-12-02 05:59 UTC (23:59 on December 1 in Chicago) is `2026.12.1`; at 06:00 UTC it is
  `2026.12.2`.
- **Stamped, not typed.** `cargo xtask dist` sets `CREWCRAFT_VERSION` for the cargo build. `crewcraft --version`,
  `crewcraft-server --version` and the Windows resource of `crewcraft.exe` (file version `2026,12,2,0`) use it; a build
  without it prints `0.0.0`, the workspace placeholder, so an unstamped build is obvious. `cargo test -p xtask --test
  version_stamp` builds the server both ways and checks what each prints.
- **One version per day.** Two commits on one Chicago day get the same version, and Windows treats packages with the
  same version as the same product. Publish at most one release per day; a second release waits for the next day's
  commit.
- **Asset names and Debian** use the date version as it is: `crewcraft-2026.12.2-linux-x86_64.deb`, Debian version
  `2026.12.2`, which sorts above the earlier `0.1.0~beta.1`.
- **Windows Installer** compares three numbers and allows at most 255 in the first two, so a year does not fit. The
  MSI ProductVersion is the year minus 2000, then the month and the day: `2026.12.2` is `26.12.2`. That is larger than
  the earlier beta's `0.1.201`, so the new MSI replaces the old one, and later days are always larger (`26.12.31`,
  then `27.1.1`); an older MSI still refuses to install over a newer one. Installed apps lists `26.12.2` as the
  version, because Windows Installer writes the ProductVersion there; the entry's comment (`ARPCOMMENTS`, shown in the
  Control Panel's Programs and Features), the package summary and `crewcraft.exe`'s file properties carry
  `2026.12.2`. The mapping works until the year 2255.
- **macOS** shows the date version (`CFBundleShortVersionString` `2026.12.2`); `CFBundleVersion`, which macOS
  compares as numbers, is the MSI's three numbers (`26.12.2`).

| Commit time (UTC) | Chicago | Version | MSI ProductVersion |
|---|---|---|---|
| 2026-12-02 05:59:59 | 2026-12-01 23:59:59 CST | `2026.12.1` | `26.12.1` |
| 2026-12-02 06:00:00 | 2026-12-02 00:00:00 CST | `2026.12.2` | `26.12.2` |
| 2026-07-04 05:00:00 | 2026-07-04 00:00:00 CDT | `2026.7.4` | `26.7.4` |
| 2027-01-01 06:00:00 | 2027-01-01 00:00:00 CST | `2027.1.1` | `27.1.1` |

The phone builds (`cargo xtask apk`, `cargo xtask ios`) and release manifests still take a version by hand, and xtask
stamps the phone builds with it. That version may be a date version or the older `MAJOR.MINOR.PATCH`, optionally
`-alpha.N`, `-beta.N` or `-rc.N` (N up to 99), which the first builds used: Debian writes `0.1.0~beta.1`, which sorts
before `0.1.0`, and the MSI packs the patch and the pre-release into the third number, `PATCH * 1000 + 100 + N` for
alpha, `200 + N` for beta, `300 + N` for rc and `900` for the release (`0.1.0-beta.1` is `0.1.201`, `0.1.0` is
`0.1.900`; the patch number can be at most 64). The Android version code is not derived from a date version, so
`cargo xtask apk` takes the older form and `cargo xtask aab` needs `--version-code` with a date version.

## Reproducible builds

The same commit and toolchain give the same assets:

- every archive entry carries one time, `SOURCE_DATE_EPOCH` when it is set, otherwise the commit's time;
- entries are sorted, each folder comes before its contents, and every entry is owned by root;
- the binaries are built with `--remap-path-prefix` for the checkout and the cargo home, so no folder of the build
  machine is written into them, and stripped of symbols;
- the MSI's ProductCode, PackageCode and component GUIDs are name-based UUIDs under the UpgradeCode;
- the AppImage's image is made with fixed times and root ownership.

## Checking a build

These tools are not needed to build; they read the packages independently:

```sh
dpkg-deb --info dist/crewcraft-*-linux-x86_64.deb
dpkg-deb --contents dist/crewcraft-*-linux-x86_64.deb
msiinfo export dist/crewcraft-*-windows-x86_64.msi Property      # Debian package msitools
msiextract -C extracted dist/crewcraft-*-windows-x86_64.msi
file extracted/PFiles/CrewCraft/crewcraft.exe                    # PE32+ executable x86-64
dist/crewcraft-*-linux-x86_64.AppImage --appimage-extract        # lists and unpacks the AppDir
```

`cargo test -p xtask` checks the layouts from fake binaries without building a release (task T307).

## macOS

The macOS assets are built on a Mac, because the Apple targets link against Apple's SDK, which is licensed for Apple
hardware only. With Rust 1.95 and Xcode's command-line tools (`xcode-select --install`, which provides the linker and
`lipo`; `hdiutil` is part of macOS):

```sh
rustup target add x86_64-apple-darwin aarch64-apple-darwin
cargo xtask dist --out dist --target macos-universal
(cd dist && shasum -a 256 -c SHA256SUMS.txt)
```

It builds both binaries for `x86_64-apple-darwin` and `aarch64-apple-darwin`, checks each build's architecture, joins
each pair with `lipo -create`, signs `CrewCraft.app` ad hoc (`codesign --sign -`: it seals the bundle without naming
anyone, so an Apple Silicon Mac offers "Open" instead of calling the app damaged; it is not a Developer ID signature),
and writes:

| Asset | Contents |
|---|---|
| `crewcraft-<v>-macos-universal.dmg` | A compressed disk image (`hdiutil create -format UDZO`, volume `CrewCraft`) holding `CrewCraft.app` and a link to `/Applications` to drag it onto. The app: `Contents/MacOS/crewcraft` (universal), `Contents/Info.plist` (identifier `io.github.setsuad.crewcraft`, version shown as the date version, `CFBundleVersion` the same three numbers as the MSI version, macOS 11.0 or later, high-resolution capable), `Contents/Resources/crewcraft.icns` (16 to 1024 px, rendered from the SVG) and the license files in `Contents/Resources/licenses/` |
| `crewcraft-server-<v>-macos-universal.tar.gz` | The same folder as the Linux server archive, with the universal server |

To assemble one release with every platform, follow [Verify a release candidate](#verify-a-release-candidate)
with separate Linux and macOS build receipts. The plist, icon and bundle layout are checked on Linux by
`cargo test -p xtask`. On any other system `--target macos-universal` stops before building.

## Android

`cargo xtask apk` builds the Android app (`apps/crewcraft-android`, task T400) as one APK per ABI, on Linux x86_64 or
a Mac, with Rust 1.95 and the Android SDK and NDK from Google's command-line tools:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
sdkmanager "platforms;android-36" "build-tools;36.0.0" "ndk;27.3.13750724"
export ANDROID_HOME=/path/to/android-sdk     # the NDK is found under $ANDROID_HOME/ndk, or set ANDROID_NDK_HOME

cargo xtask apk --version 0.1.0-beta.1 --out dist                   # phones: crewcraft-<v>-android-aarch64.apk
cargo xtask apk --version 0.1.0-beta.1 --out dist --target x86_64   # the emulator: ...-android-x86_64.apk
```

It builds the library with the NDK's clang as linker (API 29, 16 KiB pages), checks it exports
`ANativeActivity_onCreate` and links only Android system libraries, renders the launcher icon from the SVG at five
densities, compiles the generated `AndroidManifest.xml` and the icons with `aapt2`, and writes the APK in Rust:

| Entry | Contents |
|---|---|
| `AndroidManifest.xml` | Package `io.github.setsuad.crewcraft`, `versionName` the version, `versionCode` as below, Android 10 (API 29) or later, target API 36, the permissions INTERNET and, for calls, RECORD_AUDIO, CAMERA (a phone without one can install the app), WAKE_LOCK, FOREGROUND_SERVICE, FOREGROUND_SERVICE_MICROPHONE and POST_NOTIFICATIONS, no backups, the service of a call (`CallService`, type microphone; Google Play asks the publisher to declare what it is for), one activity (`MainActivity`, a `NativeActivity`) that loads `libcrewcraft_android.so` and is the launcher entry |
| `resources.arsc`, `res/mipmap-*/crewcraft.png` | The app label and the icon at 48 to 192 px; stored, 4-byte aligned |
| `assets/licenses/` | `LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`, the font's `OFL.txt`, `THIRD-PARTY-LICENSES.txt` and `RUST-LIBRARY-LICENSES.html` ([License files](#license-files)) |
| `classes.dex` | `MainActivity`, which remembers what a picker answered, and `CallService`, which runs during a call; written by `xtask/src/dex.rs` |
| `lib/<abi>/libcrewcraft_android.so` | The app; stored and 16 KiB aligned, so Android maps it from the APK (`extractNativeLibs="false"`) |

The `versionCode` is `MAJOR * 10000000 + MINOR * 100000 + PATCH * 1000 + STAGE`, with STAGE as in the MSI version
(`100 + N` alpha, `200 + N` beta, `300 + N` rc, `900` release): `0.1.0-beta.1` is `100201`, and every later release
has a larger code, which Android needs to install it as an update. The minor number can be at most 99.

**Signing.** Without `--keystore` the APK is signed in Rust with APK Signature Scheme v2 (ECDSA P-256) by a test
key that the first build makes and keeps in `target/xtask-apk/test-signing-key/` (it is never committed), so later
test builds install over earlier ones; a new checkout makes a new key, and Android then needs the old app removed
first. xtask verifies every signature it writes. A test-signed APK is for emulators and test phones, not a release.
Which identity signs released APKs is decided before task T406; the hook for it is a keystore:

```sh
export CREWCRAFT_APK_KEYSTORE_PASS=...        # read by apksigner from the environment, never on the command line
cargo xtask apk --version 0.1.0 --out dist --keystore release.p12 --key-alias upload
```

which signs the same APK with the build-tools' `apksigner` (a Java program; it needs a Java runtime) instead.

Check an APK independently, install it and read its log:

```sh
$ANDROID_HOME/build-tools/36.0.0/apksigner verify --verbose dist/crewcraft-*-android-x86_64.apk
$ANDROID_HOME/build-tools/36.0.0/zipalign -c -p 4 dist/crewcraft-*-android-x86_64.apk
$ANDROID_HOME/build-tools/36.0.0/aapt2 dump badging dist/crewcraft-*-android-x86_64.apk
adb install -r dist/crewcraft-*-android-x86_64.apk
adb shell am start -n io.github.setsuad.crewcraft/android.app.NativeActivity
adb logcat -s CrewCraft      # crewcraft <version> (protocol <n>) on Android
```

`cargo test -p xtask --test t400_android_apk` checks the manifest, icons, zip layout and signature without the SDK.

### Google Play

Google Play takes a new app only as an Android App Bundle, from which it makes and signs the APKs that phones get:

```sh
cargo xtask aab --version 2026.12.2 --version-code 1 --out dist --target aarch64 --target x86_64
jarsigner -keystore upload.p12 dist/crewcraft-2026.12.2-android.aab upload      # asks for the keystore's password
```

The bundle (task T412) is the same app under the same package name, with the library for each `--target`. Every upload
needs a larger `--version-code` than the last. xtask writes the bundle in Rust and does not sign it: the upload key is
the publisher's. The names of the library's functions are in it, under `BUNDLE-METADATA/`, so Play's crash reports are
readable; phones do not get them.

To check a bundle without uploading it, use Google's `bundletool` (a Java program):

```sh
bundletool validate --bundle dist/crewcraft-2026.12.2-android.aab
bundletool build-apks --mode universal --bundle dist/crewcraft-2026.12.2-android.aab --output dist/crewcraft.apks
unzip -p dist/crewcraft.apks universal.apk > dist/universal.apk && adb install -r dist/universal.apk
```

`cargo test -p xtask --test t412_android_bundle` checks the bundle's layout and settings without the SDK.

## iOS (simulator)

The iPhone app is built on a Mac with Xcode and its iOS Simulator (Rust 1.95; Xcode provides the iOS SDK, the linker
and `codesign`). It is not a release asset: iPhones get it through TestFlight ([below](#ios-testflight)).

```sh
rustup target add x86_64-apple-ios aarch64-apple-ios-sim
cargo xtask ios --version 0.1.0-beta.1 --out dist-ios        # --target sim-x86_64 or sim-arm64; default: this Mac's
xcrun simctl boot "iPhone 17"                                 # any iPhone on iOS 17 or later
xcrun simctl install booted dist-ios/CrewCraft.app
xcrun simctl launch --console-pty booted io.github.setsuad.crewcraft
```

It builds `crewcraft` for `x86_64-apple-ios` (Intel Macs) or `aarch64-apple-ios-sim` (Apple Silicon) with
`IPHONEOS_DEPLOYMENT_TARGET=17.0`, checks that the program is a Mach-O for that CPU built for the simulator and iOS
17.0, and writes `dist-ios/CrewCraft.app`, replacing an earlier one, signed ad hoc (`codesign --sign -`). The bundle
is flat and written by xtask in Rust, with no Xcode project:

| File | Contents |
|---|---|
| `crewcraft` | The program (stripped, with the build machine's folders remapped as in the release builds) |
| `Info.plist` | Identifier `io.github.setsuad.crewcraft`, `CFBundleShortVersionString` the release's three numbers (the only form the App Store accepts), `CFBundleVersion` the same numbers as the MSI and macOS (`0.1.0-beta.1` is `0.1.201`), `MinimumOSVersion` 17.0, an empty `UILaunchScreen`, one window scene and its delegate (`UIApplicationSceneManifest`, T419), iPhone (`UIDeviceFamily` 1), portrait, `CFBundleSupportedPlatforms` `iPhoneSimulator` |
| `AppIcon60x60` at `@2x` and `@3x` | The home-screen icon at 120 and 180 px, rendered from `assets/icon/crewcraft.svg` and named in `CFBundleIcons` |
| `PkgInfo`, `licenses/` | `APPL????`, and the license files with the font's license |

`--console-pty` shows what the program prints (its first line is `crewcraft <version> (protocol <n>)`); the system's
log of the app is `xcrun simctl spawn booted log stream --predicate 'process == "crewcraft"'`.
The plist, the icons, the bundle layout and the program check are tested on Linux by `cargo test -p xtask` (task
T420); on any other system `cargo xtask ios` stops before building, with an error.

## iOS (TestFlight)

A build for iPhones (task T424) is an Xcode archive, signed and uploaded by whoever publishes the app through their
own Apple developer team:

```sh
rustup target add aarch64-apple-ios
cargo xtask ios --version 0.1.0-beta.1 --out dist-ios --target device-arm64 --build 1 --team <TEAM ID> \
    [--marketing-version 0.1.0]
xcodebuild -exportArchive -archivePath dist-ios/CrewCraft.xcarchive -exportOptionsPlist upload.plist \
    -exportPath dist-ios/export -allowProvisioningUpdates
```

- `--build` is the App Store build number (`CFBundleVersion`): every upload of the app needs a higher one.
- `--team` is the 10-character team ID; it prefixes the application identifier and the Keychain group the device key
  is kept in (T422).
- `--marketing-version` is the version people see (`CFBundleShortVersionString`). Without it, the release's three
  numbers.

It builds `crewcraft` for `aarch64-apple-ios` (iOS 17.0), checks the program is an arm64 Mach-O for the iOS platform,
and writes `dist-ios/CrewCraft.xcarchive` with `Products/Applications/CrewCraft.app`, which differs from the
simulator's app in:

| Part | Device build |
|---|---|
| `Info.plist` | `CFBundleSupportedPlatforms` `iPhoneOS`, the build number and marketing version, `CFBundleIconName` `AppIcon`, `UIRequiredDeviceCapabilities` `arm64` (the App Store refuses a 64-bit program without it), and the keys Xcode writes about itself (`DTXcode`, `DTSDKName`, `DTPlatformVersion`, `BuildMachineOSBuild` and the rest), read from this Mac: the App Store checks which SDK built an upload. It does not declare `ITSAppUsesNonExemptEncryption`: the export-compliance answer is the publisher's |
| Icons | The artwork's tile drawn edge to edge (iOS rounds the corners) as opaque RGB PNGs: the App Store refuses transparent icons |
| `Assets.car` | The 1024-pixel App Store icon, from a one-image asset catalog compiled by `xcrun actool` |
| Signature | Ad hoc, with the entitlements `application-identifier`, `com.apple.developer.team-identifier` and `keychain-access-groups` (`<team>.io.github.setsuad.crewcraft`) |

`xcodebuild -exportArchive` re-signs the app with the team's Apple Distribution identity and an App Store profile
for `io.github.setsuad.crewcraft` (made by `-allowProvisioningUpdates`, or installed beforehand) and, with an
export options plist like this one, uploads it to App Store Connect:

```xml
<dict>
  <key>method</key><string>app-store-connect</string>
  <key>destination</key><string>upload</string>
  <key>teamID</key><string>TEAM ID</string>
  <key>signingStyle</key><string>automatic</string>
</dict>
```

The bundle identifier must be registered to the team, and an App Store Connect app record made for it, before the
first upload. xtask never handles a signing identity, key or password. The plists, icons, asset catalog,
entitlements and program check are tested on Linux by `cargo test -p xtask --test t424_ios_testflight`.

### Self-test on a real iPhone (T425)

`--self-test` with `--target device-arm64` writes `CrewCraft-selftest.xcarchive` instead: the same app plus the shared
phone self-test, for the test server named at build time (`CREWCRAFT_SELFTEST_LINK`, `CREWCRAFT_SELFTEST_EMAIL`,
`CREWCRAFT_SELFTEST_PASSWORD`). Its `Info.plist` carries `CrewCraftSelfTest`; never upload it. On a test iPhone with
Developer Mode on, paired with the Mac:

```sh
cargo xtask ios --version 0.1.0-beta.1 --out dist-ios --target device-arm64 --build 1 --team <TEAM ID> --self-test
xcodebuild -exportArchive -archivePath dist-ios/CrewCraft-selftest.xcarchive -exportOptionsPlist debug.plist \
    -exportPath dist-ios/selftest -allowProvisioningUpdates -allowProvisioningDeviceRegistration
xcrun devicectl device install app --device <id> dist-ios/selftest/CrewCraft.ipa
xcrun devicectl device process launch --console --terminate-existing --device <id> io.github.setsuad.crewcraft
```

`debug.plist` is an export options plist with `method` `debugging` and `signingStyle` `automatic`. The app prints
`CrewCraft self-test: PASS enrolled_now=true key_location=... resumed=true refused_after_sign_out=true` (or `FAIL` with
the reason); a second launch signs in again from the saved record (`enrolled_now=false`). `--payload-url
'crewcraft://enroll?...'` on the launch starts the app from a link, which logs `crewcraft: opened from an invitation
link`. `cargo test -p xtask --test t425_ios_device_self_test` checks the archive name and the marker.

## The guest's page

`cargo xtask guest-web` builds the page on which guests join a meeting in their browser
([MEETINGS.md](MEETINGS.md#the-guests-page)):

```bash
rustup target add wasm32-unknown-unknown      # once; clang and llvm too (Debian: apt install clang llvm)
cargo xtask guest-web --out guest-page
```

The folder holds `index.html` and, compressed, the program, its styles and the licenses of all that is in it. Name it as
`page` under `[guest-lab]` in the server's `guest-lab.toml`; the server reads it at its next start. `cargo xtask dist` does
not make it yet, because the guest entrance is a lab until it can face the internet
([plan](plans/EXTERNAL-MEETINGS.md), T370p).

## Signing the Windows package

Anyone who publishes their own Windows package can sign it with their own certificate. Windows checks two files, so two
are signed: `crewcraft.exe`, before it goes into the MSI, and the MSI itself. From one clean checkout, on one machine:

```sh
cargo xtask dist --out dist-unsigned --target windows-x86_64
# sign target/x86_64-pc-windows-gnu/release/crewcraft.exe with your signing tool, writing signed/crewcraft.exe
cargo xtask dist --out dist --target windows-x86_64 --signed-windows-client signed/crewcraft.exe
# sign dist/crewcraft-<v>-windows-x86_64.msi, then write its new checksum
(cd dist && sha256sum crewcraft-*.msi crewcraft-*.zip > SHA256SUMS.txt)
```

The second run builds the same program again and packs the signed file only when it is that program with a signature
added: every other byte must match, so a client from another commit, or one changed after the build, stops the run.
It does not check who signed the file or whether the signature is valid. Check both files with `signtool verify /pa /v`
on Windows, or `osslsigncode verify` elsewhere. The server's `.zip` is not signed.

## Unsigned beta builds

The beta builds are not code-signed.

- Windows: SmartScreen warns before the MSI runs; choose **More info**, then **Run anyway**.
- macOS: Gatekeeper refuses to open an unsigned app downloaded from the internet. Open it the first time with
  right-click (or Control-click) on `CrewCraft.app`, then **Open**, then **Open** again; or, after copying it to
  Applications, remove the download mark with `xattr -dr com.apple.quarantine /Applications/CrewCraft.app`. On macOS 15
  and later, if right-click Open is not offered, allow it under System Settings, Privacy & Security, **Open Anyway**.
- Linux: the deb and the AppImage are not signed; check them against `SHA256SUMS.txt`.

## Signed release manifests (milestone M5)

What a server does with one, and how its apps update themselves from it: [SERVER.md](SERVER.md#hand-out-new-versions-of-the-desktop-app-yourself).

A server updates itself, and its apps update from it, only from a release manifest signed with a release key whose
public half the build pins (REQUIREMENTS 2.21, `crewcraft_update`). `cargo xtask release` (task T501) makes and
checks them:

```sh
# Once, on the release owner's own machine: a new release key and its public half.
cargo xtask release key --out ~/crewcraft-release.key
# For each release, after `dist` and `apk` wrote the packages into dist/:
cargo xtask release manifest --version 0.2.0 --channel beta --published 2026-12-31 --min-client 0.1.0 \
  --dir dist --out dist/crewcraft-0.2.0.release.toml
cargo xtask release sign --manifest dist/crewcraft-0.2.0.release.toml --key ~/crewcraft-release.key \
  --out dist/crewcraft-0.2.0.release.toml.sig
# Anyone, with the published public key:
cargo xtask release verify --manifest dist/crewcraft-0.2.0.release.toml --signature dist/crewcraft-0.2.0.release.toml.sig \
  --public <public-key-hex> --dir dist
```

- The key file holds the private key (64 hex characters). `key` writes it to a new file, owner-only on Unix, and
  prints only the public key; `sign` refuses a key file others can read. Keep it off build machines and out of the
  repository; where it lives is the release owner's decision. Several public keys may be pinned at once, so a key can
  be replaced by pinning its successor a release before the switch.
- The manifest lists one package per kind and platform: the server archives, the desktop AppImage, MSI and DMG (the
  `.deb` is updated by the system's package manager instead), and the phone APK. Each entry carries the file's size
  and SHA-256, so a client checks the download against the signed manifest.
- `sign` checks the new signature with the public key before writing it, and never overwrites a file. `verify` is
  what a server or client does on receipt: the signature against the pinned keys, then each file.
- **The pinned key** (task T502): `crewcraft_update::ed25519::PINNED_RELEASE_KEYS` holds the public half of release
  key 1 (made 2026-11-24), and `pinned_release_keys()` is the check a server or app builds from it. Its public half is
  `4e80d59df55a73d42cea0e49ab61aeaee0ef784e057aeff873f1035cba32f2bf`. Verify a release against it with
  `cargo xtask release verify ... --public 4e80d59df55a73d42cea0e49ab61aeaee0ef784e057aeff873f1035cba32f2bf`.
- **Where the private key is kept.** In the release owner's secrets vault, so a build agent can sign a release on
  request, and only a release the owner has approved; offline on the owner's own machine, with a backup, so losing
  one copy loses nothing; and on a hardware security key for releases that need it (below).
- **Signing with a hardware security key** (task T503). A key made on a device such as a YubiKey never leaves it, so
  it is a new key: pin its public half (`PINNED_RELEASE_KEYS`) in a release before the first release it signs.
  `cargo xtask release public --pem <file>` turns the device's exported Ed25519 public key (a `BEGIN PUBLIC KEY`
  PEM) into the hex to pin. To sign, write a small signer program for your device: it is run with the manifest's path
  as its only argument, may ask for the PIN or a touch on the terminal, and prints the raw Ed25519 signature over the
  manifest's exact bytes (64 bytes, or 128 hex characters) on standard output. Then:

  ```sh
  cargo xtask release sign --manifest dist/crewcraft-0.2.0.release.toml --signer ~/bin/crewcraft-yubikey-sign \
    --public <device-public-key-hex> --out dist/crewcraft-0.2.0.release.toml.sig
  ```

  `sign` keeps the signature only if it verifies with `--public`, and never overwrites a file. The device must make a
  plain Ed25519 signature of the bytes (for a YubiKey, an Ed25519 key in its PIV application, firmware 5.7 or later);
  an OpenPGP or SSH signature is a different format and is refused. The tests use a test key and a script in place of
  a device; the first time with a real device, sign a test manifest and check it with `release verify`.
- Not yet: the server's self-update and the apps' updaters (the rest of M5), which will use the pinned key.
