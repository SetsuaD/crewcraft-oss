# Phone apps: plan for milestone M6

Due dates: **Android 2027-02-28, iOS 2027-03-31** (ROADMAP.md). Both are the same Rust client the desktop runs: the
egui window (`crewcraft-desktop-ui`) over the shared client core, the connection worker, enrollment and the device
store, in a phone layout (REQUIREMENTS 2.9). No Kotlin, Java, Swift or Objective-C source (SPEC.md section 7):
platform features are reached from Rust.

"Working" for the dates means: install the app, enroll the phone from an invitation link, sign in with an
authenticator code, see your rooms, read and send messages, and come back to it after the app was closed, with the
device key held by the phone's hardware key store. Photos and files come from the phone's own pickers
(T429, T431). Calls and push notifications come with M7 and M8.

## What carries over unchanged

The protocol, enrollment, the connection worker, the room list, composer and feed models, the invitation link and the
root-certificate check. The system test (T310) already proves them together; phones add a new shell, a new key store
and a new layout.

## Android (due 2027-02-28)

| Task | Piece | Proven by |
|---|---|---|
| T400 | Build lane: `cargo xtask apk` cross-compiles `aarch64-linux-android` (and `x86_64-linux-android` for the emulator) with the Android NDK and packages an APK around a `NativeActivity` (no Java), signed with a test key | **Done.** The APK installs on an emulator (Android 14, x86_64) and its log shows `crewcraft <version> (protocol <n>) on Android` |
| T401 | The egui window on Android through `eframe`'s Android support (`android-activity`), with the bundled font and the keyboard shown for text fields | **Done.** The enrollment screen renders on the emulator; tapping a field raises the soft keyboard and typing (on it, or with `adb shell input text`) reaches the field |
| T402 | Phone layout in `crewcraft-desktop-ui`: one pane at a time with back navigation, a bottom tab bar, larger touch targets, the composer above the keyboard | headless tests (egui_kittest) at phone sizes |
| T403 | Device key in Android Keystore: a P-256 key generated inside the Keystore (hardware-backed where the phone has it), used for the enrollment request and for every TLS client signature through a custom rustls signer, so the private key never leaves the Keystore | **Done.** The emulator self-test enrolls against a real server and signs in, then signs in again after a restart; the Keystore's `KeyInfo` says where the key lives (below) |
| T404 | App storage and lifecycle: the device record and last email in the app's private storage; reconnect after the app returns to the foreground | **Storage and restart done:** the T403 self-test reopens the app from its saved record. **Reconnect done by T240:** a lost connection or a reopened app resumes the session without a new code for 12 hours from the sign-in (docs/SECURITY-DESIGN.md section 5). The self-test checks it on the emulator: the connection drops, the session resumes with no code over a connection signed by the Keystore key, and after signing out the server refuses the ticket. Still to check on a real phone with T407: a long stay in the background |
| T405 | Invitation links open the app: an intent filter for `crewcraft://enroll` | **Done** for a link that starts the app: on the emulator, a link from a real server opened the enrollment screen with the link filled in, and enrolling went on to the server's authenticator setup. T500 added links to rooms and messages, and links tapped while the app runs (below) |
| T406 | Release packaging: a signed APK beside the desktop assets in the release, with `SHA256SUMS.txt`; a Play Store bundle (AAB) when the store listing exists | the APK installs on a real phone from the release page |
| T407 | Acceptance on a real phone (Android 10+): the two-person flow with a desktop on the other side | recorded in the release notes |

### How the Android app is built (T400, T401)

- `apps/crewcraft-android` is a library (`libcrewcraft_android.so`) that Android's own `android.app.NativeActivity`
  loads; the manifest names it in `android.app.lib_name`. The activity itself is `MainActivity`, a class on top of
  `NativeActivity` that only remembers what a picker answered (T431, below). A second class, `CallService`, is the service
  of a call (T456, below). There is no Java source for them: `cargo xtask` writes `classes.dex` (`xtask/src/dex.rs`). `android-activity` (through winit and eframe) runs the app's `android_main` on its own thread, and
  that opens the same `DesktopApp` and `Window` as the desktop, with the bundled Inter font, rendered with OpenGL ES
  (glow). eframe's screen-reader support needs GameActivity (Java) on Android, so it is off there for now.
- The exceptions to `unsafe_code = "forbid"`, all in `apps/crewcraft-android`, which lowers the lint to `deny` and
  allows it on three functions only (`#[expect(unsafe_code)]` with the reason): android-activity finds the entry
  point by its symbol name, and `#[unsafe(no_mangle)] fn android_main` is unsafe code to the compiler; `java_vm`
  (T403) turns the JVM pointer android-activity records (in `ndk-context`) into a `jni::JavaVM` handle; and
  `activity` (T405) does the same for the activity pointer (`AndroidApp::activity_as_ptr`). Everything else in the
  crate, and every other crate, stays `forbid`. No reviewed dependency exports that symbol for an app.
- The soft keyboard: winit asks for it when egui wants text input, and the app also asks explicitly
  (`show_soft_input`) when a text field gains the focus and hides it when none has the focus. On Android, typing
  arrives as key events that winit maps to characters, which egui turns into text.
- The app's data folder is `<internal data path>/crewcraft` (`/data/user/<user>/<package>/files/crewcraft`). The
  device key lives in the Android Keystore (T403, below), and the record there only names it.
- `cargo xtask apk` (docs/RELEASE.md) builds it. The APK zip, its alignment and its v2 signature are written in
  Rust; the NDK's clang links the library and `aapt2` compiles the manifest and icon (docs/NON-RUST-DEPENDENCIES.md).
- The window covers the whole screen, and Android draws its bars and the keyboard over it. The layout stays inside what
  they leave free (T408): before every frame the app reads the root window insets of the activity's view over JNI
  (`jvm::covered`) and lays out inside them with the wrapper the iPhone app uses (`crewcraft::ios::PhoneApp`). Android
  sends the app no event for them, so it looks again until the first answer comes, and for a moment after the
  keyboard, a rotation or a fold. On the Android 14 emulator the enrollment screen stays below the status bar and
  moves up above the keyboard, upright and sideways. Sideways with the keyboard up, little of the screen is left, so the
  enrollment and sign-in forms scroll and keep the field in use in view; without that, the keyboard would close and
  open for ever, because egui asks for it only while the field is visible.
  Android also reports the whole window as covered once a keyboard is up sideways, which is not so; the app then
  keeps what the keyboard covered while it slid in (`KeyboardReach`).
- The back button (T411) closes the innermost thing open, as Esc does on the desktop; then a conversation or the account
  gives way to the room list; and from there, or from the enrollment and sign-in screens, the app goes behind whatever
  was used before it and keeps running. The keyboard takes the button first while it is up. Android sends the button
  as a key (`Key::BrowserBack`), and `crewcraft-desktop-ui` decides what it does (`Window::take_leaving`).
- The app ends with its activity (T409). When Android destroys an activity it waits in `onDestroy` until `android_main`
  returns, and winit 0.30 does not pass that event on, so the app used to hang there, and with it the activity Android
  started in its place. The manifest now names every settings change the running app can take as it is
  (`CONFIG_CHANGES`), so most changes do not restart it. When Android destroys the activity all the same, the app ends
  its process, and opens again at once if the activity was only being replaced. A message being typed at that moment
  is lost.
- The app targets Android 16 (API 36, T410), which Google Play asks of a new app. Android then draws every app behind
  its bars, which T408 already handles, and no longer sends the back button as a key unless the manifest asks for it,
  which ours does. Building against that platform also lets the manifest name a change of theme colours
  (`assetsPaths`), so that no longer restarts the app; older Android versions honour it too (seen on Android 14).
- The app follows the phone's light or dark setting, also while it is open, on Android and on iPhone. winit reports the
  setting on neither, so the app reads it before each frame (`crewcraft::ios::PhoneApp`): from the activity's resources
  on Android, and from the scene on iPhone. It tells the phone in turn whether its colors behind the phone's bars are
  dark, so that the icons there can be read. On Android only the main thread may do that, so the activity's own class
  does (`run` in `xtask/src/dex.rs`). To check it: `adb shell cmd uimode night yes`, or
  `xcrun simctl ui booted appearance dark`.
- Emoji and the letters Inter lacks are drawn with the phone's own fonts (T642): Android's are found through its
  `fonts.xml`, an iPhone's through CoreText.
- The size the phone's text is set to is read in the same place (T583): `fontScale` on Android, and what `UIFontMetrics`
  makes of 100 points on iPhone. The window draws everything that large, from 80 to 200 %, until the person chooses a size
  in the app. For a new text size Android builds its bars again, and says for about half a second that nothing is covered
  below; the app looks again when that changes. To check it: `adb shell settings put system font_scale 1.3`, or
  `xcrun simctl ui booted content_size accessibility-medium`.
- High contrast and less motion are read there too (T584): `UiModeManager.getContrast` (Android 14 and later) and
  `ValueAnimator.areAnimatorsEnabled` on Android, `UIAccessibilityDarkerSystemColorsEnabled` and
  `UIAccessibilityIsReduceMotionEnabled` on iPhone. To check it: `adb shell settings put secure contrast_level 1.0`,
  `adb shell settings put global animator_duration_scale 0`, or `xcrun simctl ui booted increase_contrast enabled`. Android
  may say so only when the app is opened again.
- To check it on an emulator: change the text size while the app is open (`adb shell settings put system font_scale
  1.3`); start the app on an emulator with wiped data right after it boots, when Android sets its theme colours; and,
  with `adb shell settings put global always_finish_activities 1` and a reboot, leave the app and open it again. It
  must take a tap each time.

### Sign-in through an organization (T414a)

- A page opens in the phone's browser with an `ACTION_VIEW` intent (`jvm::open_page`), from the app's own activity. The
  call goes to the controller when it starts (`Controller::start_phone`), because the connection of a saved device
  starts with it. `loopback::phone_browser` lets only https addresses through, as on the desktop.
- The provider sends the browser back to a port the app listens on at 127.0.0.1, the same way as on the desktop
  ([SECURITY-DESIGN.md](SECURITY-DESIGN.md) section 9). Android may freeze the app while another app is in front: on the
  Android 14 emulator ten seconds after a second app was opened. The browser then waits on the last page, and the
  sign-in goes through as soon as the person comes back to CrewCraft. The window says to come back. The five minutes
  a sign-in may take go on meanwhile.
- Seen on the Android 14 emulator with a real server and a made-up provider: enrollment, a sign-in with the app frozen
  for more than two minutes, and the message on a phone without a browser.

### A conversation on a phone (T427)

- The bar over a conversation holds the way back, the room's name and one Options button. Options shows and hides the
  calls, read marks, the person's own settings for the room, and Members. A call that is going on stays in sight.
- Back puts the options away before it leaves the conversation.
- This is the phone layout on every system: a window narrower than `PHONE_MAX_WIDTH` has it too.

### Calls on a phone (T455, T456, T461)

What both phones share is in [CALLS.md](CALLS.md). Nothing is asked of the person before their first call.

| | iPhone (`crates/ios-links/src/ios/sound.rs`) | Android (`apps/crewcraft-android/src/sound.rs`) |
|---|---|---|
| In a call | The app's audio session is one for calls: the loudspeaker, or the headset or Bluetooth device that is connected. Music in another app stops, and may go on afterwards | The app holds the audio focus, so music in another app stops. Android takes the connected headset, otherwise the loudspeaker |
| Another app in front | The call goes on (`UIBackgroundModes` audio) | The call goes on, by a foreground service of type microphone with a notification, **You are in a call**, that leads back to the app (T456). Taking the app out of the list of recent apps ends the call |
| The screen | May go off | May go off; a wake lock keeps the phone working. It stays on only while the app may not use the microphone, because Android allows the service only then |
| A voice message (T567) | The same audio session while it is recorded | The app holds the audio focus and the screen stays on. Behind another app Android gives no microphone without a call, so the recording ends there, and what was said is kept |
| Camera (T461) | Asked for when it is first turned on. iOS turns the picture and stops the camera behind other apps | The same question. The app tells the camera how the phone is held and whether the app is in front (`apps/crewcraft-android/src/shell.rs`) |
| Permissions | The microphone, asked in the first call or voice message, and the camera | The microphone and, from Android 13 on, notifications, asked together in the first call or voice message, and the camera. Without notifications the call goes on as well, and Android lists the app among those that are active. `WAKE_LOCK`, `FOREGROUND_SERVICE` and `FOREGROUND_SERVICE_MICROPHONE`, never asked |

- While the question is open, the call bar says that the system asks. A yes counts within 3 seconds, in the same call. After a no the call goes on without a microphone. Android and iOS then stop
  asking, and only the phone's settings can allow it.
- Seen with real servers: on the Android 14 emulator, the question, the partner's voice played, the microphone open, and the
  audio focus taken; on the iPhone simulator (27.3), the question and the partner speaking. The computer under the
  simulator has no microphone, so nothing was sent from there, and the app said so.
- Android with another app in front, on the same emulator: after 70 seconds, and after 40 more with the screen off, the
  microphone was still not silenced and the call was up. Leaving the call, or swiping the app away, ended the service,
  its notification and the wake lock.
- The camera on the same emulator, which has a drawn one on each side: both questions one after the other, the picture with
  the other person at 480 by 640 and at 640 by 480 with the phone on its side, always upright; the change to the back
  camera; no picture 9 seconds after another app came to the front, and the picture again on return; and a refused camera,
  which the app says. On the iPhone simulator, the question and the other person's picture. It has no camera, and the app
  said so.
- Not tried: a real phone's camera; a real phone, whose maker may end apps in the background more eagerly; Android 15 and 16; a headset, Bluetooth, a phone call that comes in meanwhile.

### Photos and files on Android (T431)

The message box offers **Attach photo** and **Attach file**, as on an iPhone (T429, below), and the same code keeps the
order of things (`crewcraft::phone_files`). What differs is in `apps/crewcraft-android/src/files.rs`:

- **Photos and videos** come from Android's photo picker (Android 13 and newer), otherwise from its document picker, as
  files do. Both hand over only what the person picks, so this needs no permission.
- **HEIC** (T438). A picture that the phone keeps as HEIC and that comes from **Attach photo** is made a JPEG by Android's
  own decoder, turned the way it was taken, because not every computer opens HEIC and the preview does not show it. A
  picture Android cannot read is sent as it is, and so is everything from **Attach file**.
- **The answer.** Android tells only the activity's own class what was picked. `MainActivity` puts it in fields, and the
  app looks at them while a picker is open. Each request has a number, so an old answer is never taken for a new one.
- **Saving** puts a received file in the phone's Downloads folder (`MediaStore`, no permission needed from Android 10
  on), says so, and never replaces a file with the same name.
- If Android ends the app while a picker is open (it is short of memory, for one), the pick is lost and has to be made
  again.

The Android 14 emulator showed: two pictures picked and sent, a document picked and sent, both saved (the same bytes; twice
gives two files), and pickers left with the back button. Not tried: a real phone, the document picker for photos on
Android 10 to 12, a file from the network.

### The device key in the Android Keystore (T403)

- `crewcraft::hardware_key` is the platform-neutral half, shared with the iOS Secure Enclave (T422): a key store
  (`HardwareKeys`) makes, finds and deletes P-256 keys by alias, and adapters let such a key sign the certificate
  request (rcgen) and the TLS 1.3 client handshake (rustls, `ecdsa_secp256r1_sha256` only). The controller starts
  with `Controller::start_with_hardware_keys`; each enrollment makes a new key, `crewcraft-default-` and 16 random
  hex digits, and the device store keeps a version 3 record that names it (`DeviceStore::open_hardware`).
- `apps/crewcraft-android/src/keystore.rs` is the Android half, in Rust over JNI: `KeyPairGenerator("EC",
  "AndroidKeyStore")` with a `KeyGenParameterSpec` for signing with SHA-256 on `secp256r1`, in StrongBox first and
  otherwise in the trusted environment; `Signature("SHA256withECDSA")` to sign; `KeyInfo` to say where the key
  lives (security level on Android 12 and later, `isInsideSecureHardware` before).
- The emulator test: `cargo xtask apk --self-test` builds `selftest.rs` in place of the window, for a server named
  at build time. It joins from the invitation link, makes the key in the Keystore, enrolls, saves and reloads the
  record, and signs in over mutual TLS; started again, it signs in from the saved record. Each run then drops the
  connection and resumes the session with the resume ticket and no code, over a new connection signed by the same
  Keystore key (T404, T240), signs out, and checks that the server refuses the ticket afterwards. Run against a real
  `crewcraft-server` on the Android 14 emulator, see the T403 pull request for the log. The emulator's Keystore
  is software, so the hardware level is checked on a real phone with T407.

### Links (T405, T500)

- The manifest lets the activity open `crewcraft://enroll` (an invitation) `crewcraft://share` (a document of a library) and `crewcraft://open` links (a room or a
  message) (`VIEW`, `DEFAULT`, `BROWSABLE`). At start the
  app reads the launching intent's data over JNI (`jvm::launch_link`, through `AndroidApp::activity_as_ptr`; the
  `ndk-context` context is the Application, not the activity), and `crewcraft::app::opened_with_link` takes it only
  if it parses as an invitation link. The window then fills the enrollment form's link field
  (`Update::InvitationLink`), only while the enrollment screen shows. The link is never logged.
- `crewcraft://open` links go to `Window::open_place` (T498), once signed in when nobody is. Going back to the app from
  the list of recent apps starts it with the link it was started with before; such a link opens no room again
  (`crewcraft_android::opens`). The activity's class keeps what `onCreate` was given in its field `restored`, which tells
  an activity that Android brings back from a new one.
- The activity is `singleTask`, so a link tapped while the app runs brings it forward. Android tells only
  `Activity.onNewIntent`, which the app's own class (`xtask/src/dex.rs`) keeps in its field `opened`; the event loop takes
  it from there (`jvm::link_opened`).

## iOS (due 2027-03-31)

| Task | Piece | Status |
|---|---|---|
| T420 | Build lane on a Mac: `cargo xtask ios` builds `apps/crewcraft` for the iOS Simulator and writes `CrewCraft.app` in Rust (`xtask/src/ios.rs`): no Xcode project, asset catalog, storyboard, Swift or Objective-C. The device target (`aarch64-apple-ios`) came with T424 | done |
| T421 | The egui window on iOS (winit's iOS backend through eframe, wgpu on Metal), the bundled font and the phone layout, the on-screen keyboard for text fields, safe areas | done |
| T422 | Device key in the Secure Enclave (P-256, non-exportable), used for enrollment and TLS client signatures | **Done.** The simulator self-test enrolls against a real server and signs in, then signs in again after a restart, with the key in the (simulated) Secure Enclave (below) |
| T423 | App storage, lifecycle, and `crewcraft://` links (a URL type) | **Links done:** on the simulator, iOS offers CrewCraft for a `crewcraft://` link, and a link routed through iOS to the running app filled the enrollment form (below). A link that starts the app goes through the same delegate; it is checked by hand on a real iPhone with T425, because iOS asks "Open in CrewCraft?" first and nothing can tap that from a script. Storage is the data folder (T421) and the Secure Enclave record (T422); the resume after a dropped connection is shown by the self-test (T404, T240) |
| T424 | Distribution through TestFlight, then the App Store | **TestFlight build lane done:** `cargo xtask ios --target device-arm64` writes an Xcode archive with the App Store icon, the toolchain keys and the device key's entitlements, which `xcodebuild -exportArchive` signs and uploads ([RELEASE.md](RELEASE.md#ios-testflight)). The App Store listing is later |
| T425 | Acceptance on a real iPhone (iOS 17+) | |

### How the iOS app is put together (T420, T421)

`cargo xtask ios --version <v> --out <dir>` ([RELEASE.md](RELEASE.md#ios-simulator)) builds the same `crewcraft` program
as the desktop for `x86_64-apple-ios` or `aarch64-apple-ios-sim`, linked for iOS 17, and writes a flat `CrewCraft.app`:
the program, an `Info.plist` (identifier `io.github.setsuad.crewcraft`, `MinimumOSVersion` 17.0, an empty
`UILaunchScreen` so the app fills the screen, iPhone, portrait), the home-screen icons rendered from
`assets/icon/crewcraft.svg` and the license files, sealed ad hoc with `codesign --sign -`.

On iOS, `crewcraft` opens `DesktopApp` through `crewcraft::ios` (`apps/crewcraft/src/ios.rs`):

- **Window.** eframe runs winit's iOS backend, which starts UIKit's application loop from Rust's `main`. Only wgpu
  (Metal) is built for iOS; glow stays desktop-only (glutin has no iOS backend).
- **VoiceOver (T582).** eframe's `accesskit` feature gives UIKit every control of the window as an accessibility element:
  its name, kind, state, value and place on the screen. AccessKit builds them once the system first asks, so without
  VoiceOver, Switch Control or the like nothing is sent. VoiceOver's double tap arrives as a click, which alone gives a
  text field neither the focus nor the keyboard; `PhoneApp` asks for both.
- **Keyboard.** Tapping a text field gives it the focus; egui then asks for text input, and winit makes its view the
  first responder, which raises the keyboard; typed characters and Backspace arrive as key events. The enrollment and
  sign-in forms are as wide as the screen at most, so their fields always have a visible cursor (a field pushed past
  the screen's edges never asks for the keyboard).
- **Safe areas and the keyboard's frame.** `PhoneApp` reads the safe area and the keyboard layout guide of winit's
  view from UIKit (`objc2-ui-kit`, safe calls only) before every frame and lays the window out inside them, raising the
  bottom to the keyboard's top edge, so nothing sits under the status bar, the Dynamic Island, the home indicator or
  the keyboard.
- **GPU limits and the log.** The wgpu device is asked for exactly the limits the GPU offers (the simulator's Metal
  falls short of wgpu's defaults, and the window would not open). Warnings and errors from eframe, winit and wgpu go
  to standard error, which `xcrun simctl launch --console-pty` shows.
- **Data folder.** `Library/Application Support/CrewCraft` in the app's container (T423 decides what is kept there
  and whether it goes into device backups). The device key is in the Secure Enclave (T422), and the record there
  only names it.

Known gaps, each for a later task: the keyboard's Return key does nothing (winit 0.30 sends it as a `"\n"` character,
which egui does not treat as Enter; the forms' buttons and the composer's Send button work), and
the app is iPhone-only and portrait-only. A device build adds the App Store's 1024-pixel icon in a one-image asset catalog, compiled by `actool` (T424).

**Checking it on a simulator.** Nothing can tap a simulator from a script, so `crewcraft --focus-first-field` (a
launch argument, `xcrun simctl launch <device> io.github.setsuad.crewcraft --focus-first-field`) gives the first text
field the focus and its cursor once the window is up, exactly as a tap would; the keyboard then comes up through the
same path. To try it by hand, open Simulator.app, turn off **I/O, Keyboard, Connect Hardware Keyboard** so the
on-screen keyboard shows, and tap a field.

### The device key in the Secure Enclave (T422)

- `crewcraft::ios_keys::IosKeychain` implements the same `HardwareKeys` as the Android Keystore (T403), over the safe
  `security-framework` crate (no unsafe code): `SecKey::new` with the Secure Enclave token makes a P-256 key, which is
  then added to the app's Keychain under its alias (`security-framework` makes generated keys permanent only on
  macOS, so on iOS the key is stored with `ItemAddOptions`; a Secure Enclave key may already be stored, which counts
  as success) and read back from it. Signing is `ECDSASignatureMessageX962SHA256`. The key's location is read from
  whether its private half can be exported: a Secure Enclave key cannot. Without a Secure Enclave the key is made in
  software and the log says so.
- The Keychain refuses an app without a Keychain access group (`errSecMissingEntitlement`, -34018). A simulator build
  carries one (`keychain-access-groups` naming the bundle) the way Xcode does for the simulator: linked into the
  program as its `__TEXT,__entitlements` section, with an ad-hoc signature that claims no entitlements (the simulator
  will not launch an ad-hoc app whose signature claims restricted ones). A device build gets its entitlements from
  its signature: the archive is signed ad hoc with `<team>.io.github.setsuad.crewcraft` as its Keychain group, and
  the distribution signing keeps it (T424).
- The simulator test: `cargo xtask ios --self-test` builds `crewcraft::selftest` (shared with Android) to run beside
  the window, for a server named at build time; its lines go to standard error. Run on an iPhone 17 simulator (iOS
  26.5) against a real `crewcraft-server` on the same Mac: it enrolled and signed in, then signed in again after a
  restart, with the key reported in `TrustedEnvironment`. Since T404's check, each run also drops the connection,
  resumes without a code, signs out and sees the ticket refused (`Chat(SignInRefused)`); both runs PASS. The simulator's Secure Enclave is simulated, so the
  hardware is checked on a real iPhone with T425.
- `simctl launch --stdout/--stderr` needs absolute paths: with relative ones the launch is refused ("denied by service
  delegate").

### Invitation links on iOS (T423)

- The Info.plist declares a URL type (`CFBundleURLTypes`, scheme `crewcraft`), so iOS opens the app for a
  `crewcraft://enroll?...` link.
- winit 0.30 gives Rust no event for the URL the app is opened with. `crates/ios-links` fills that gap with the app's
  scene delegate (T419, below), declared in Rust with `objc2` (no Objective-C or Swift source). UIKit hands it a link
  that started the app in the scene's connection options, and every later link through `scene:openURLContexts:`.
- Each link goes to the crate's inbox (only the newest, at most 4096 bytes, only the `crewcraft` scheme, wiped from
  memory when dropped), which asks the window for a frame. `PhoneApp` hands it to the app before that frame
  (`DesktopApp::open_link`, the same path as Android's T405), which fills the enrollment form when it is an
  invitation link and goes to the room or the message of a `crewcraft://open` link (T499). Only whether a link arrived
  and whether the app could read it is logged, never the link.
- Unlike Android, a link opened while the app is running fills the form too.
- `crates/ios-links` is the one place on iOS with `unsafe` code (declaring the Objective-C class and using the window's
  handle): the crate sets `unsafe_code = "deny"` and allows it in its iOS module only. Its plain-Rust half (the
  inbox) and `PhoneApp`'s link handling are tested on Linux (`cargo test -p crewcraft --test t423_ios_links`).
- Checking it on a simulator: `xcrun simctl openurl <device> '<link>'` makes iOS ask "Open in “CrewCraft”?" (for any
  link opened from outside an app), which only a person can answer. So the self-test build (`cargo xtask ios
  --self-test`), once its test is done, asks iOS to open the test's invitation link from inside the app
  (`crewcraft_ios_links::open_from_app`, test builds only); iOS routes it to the delegate without asking. Run on an
  iPhone 17 simulator (iOS 26.5), twice: `crewcraft links: open link received (168 characters)`, then `crewcraft:
  opened from an invitation link`, and the screenshot shows the link in the enrollment form. With
  `simctl openurl`, iOS offered CrewCraft for the link, which shows the URL type is registered.

### The app's scene (T419)

- iOS refuses to start an app built with the iOS 27 SDK (Xcode 27) that does not use the scene life cycle: it ends at
  launch with "UIScene life cycle is required for apps built with this SDK". winit 0.30 has none, so the app brings its
  own: the Info.plist declares one window scene (`UIApplicationSceneManifest`, no second window) and names its delegate,
  `CrewCraftSceneDelegate` in `crates/ios-links`. UIKit finds the class by that name, so `crewcraft::ios::run` registers
  it before the window opens; a test keeps the two names the same.
- winit's window belongs to no scene, and iOS shows only windows that do. `crewcraft_ios_links::attach_window` puts it
  into the connected scene as soon as eframe has made it. The window is kept, and moves to each scene iOS connects
  later: iOS may take the scene of an app in the background away.
- winit goes on hearing about the foreground and background from UIKit's application notifications, which iOS still
  sends to an app with one scene.
- Run on an iPhone 17 simulator (iOS 27.3), built with Xcode 27.3: the app starts; the text field takes the keyboard;
  an invitation link fills the form when the app is running and when the link starts it; and the app goes to the
  background and comes back.

### Sign-in through an organization on iOS (T414b)

- The page opens over the app, in Apple's `SFSafariViewController` (`crewcraft_ios_links::open_page`), not in Safari.
  iOS stops an app soon after another one comes to the front, and the app must be running to receive the browser that
  comes back to its port at 127.0.0.1. The sign-in happens in Safari's own process: the app cannot see what is typed.
- The page is presented over the full screen without taking the app's view away
  (`UIModalPresentationStyle::OverFullScreen`). With the usual style the app drew no more frames, and its frames are
  what notices that the sign-in is over: the page stayed.
- `PhoneApp::turn_page` closes the page when the sign-in is over. When the person leaves the page, or it could not be
  shown, the app stops waiting and says that the sign-in was cancelled.
- `loopback::phone_browser` lets only https addresses through, as on the other systems.
- Seen on the iPhone simulator (iOS 27.3) with a real server and a made-up provider: enrollment, leaving the page, a
  sign-in with a visit to the home screen in between, then making a room and sending a message. Not tried on a real
  iPhone.

### Photos and files on iOS (T429)

A phone has no paths to type. When the app is started with the phone's pickers (`Phone::files`, the trait
`phone_files::PhoneFiles`), the message box offers **Attach photo** and **Attach file** instead of the path entry.

- **Photos and videos** come from the system's photo picker (`PHPickerViewController`), files from its document picker
  (`UIDocumentPickerViewController`). Both run outside the app and hand over copies of what the person picks and
  nothing else, so CrewCraft never asks to see the photo library. A photo kept in Apple's own format comes as JPEG,
  which other devices show. The picker says when a photo carries its location and lets the person leave it out.
- **On the way.** The copies wait in the app's temporary folder, go through the same upload as a file on a computer,
  and are removed as soon as they were sent. Until then the message box says how many files are being added, and Send
  waits. At most ten, as many as one message takes.
- **Saving** a received file downloads it to the temporary folder and hands it to the system's sheet, where the person
  saves it to Photos or Files or shares it. That copy goes at the next pick or save. Copies an interrupted run left are
  removed at the next start.
- **When iOS says nothing.** A picker that is swiped away does not always report it, so the app also looks whether it is
  still on the screen. While one is open the app looks four times a second; otherwise not at all.

The simulator showed: two photos picked and sent, a file picked and sent, a photo saved to the library, and pickers
left by the button and by a swipe. Not tried: a real iPhone, a video, a photo that iCloud has to fetch first.

## Prerequisites outside the code

- **Android SDK and NDK** on the Linux build machine (command-line tools, a platform, build-tools, NDK r27) and an
  emulator image for tests.
- **Signing identities.** A release APK and an AAB need an upload key; App Store builds need an Apple Developer
  identity. Which identity publishes the apps (and so whose name the stores show) is decided before T406 and T424.
- **Test devices:** an Android 10+ phone and an iPhone for T407 and T425.
