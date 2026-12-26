//! The app on the phone (Android only): the entry point Android's `NativeActivity` reaches through
//! `android-activity`, and the eframe app around `crewcraft::app::DesktopApp`. Task T401.
//!
//! Owns: starting the log, the window and the controller with the activity's private data folder, and showing or
//! hiding the soft keyboard as text fields gain and lose the focus. winit also asks for the keyboard when egui
//! wants text input; asking here as well, explicitly, makes it appear on phones where winit's implicit request is
//! ignored. The layout stays clear of Android's bars, a camera cutout and the keyboard (T408): the insets are read
//! before every frame and laid out by the wrapper the iPhone app uses (`crewcraft::ios::PhoneApp`). The controller
//! keeps the device key in the Android Keystore (`keystore`, T403). A `selftest` build runs the emulator self-test
//! instead of the window. Called by: `android-activity` (`android_main`). Calls: `crewcraft::app`, eframe, `keystore`,
//! `selftest`, the crate root.

#[cfg(not(feature = "selftest"))]
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

#[cfg(not(feature = "selftest"))]
use eframe::egui;
use winit::platform::android::activity::AndroidApp;

#[cfg(not(feature = "selftest"))]
use crewcraft::app::{DesktopApp, JOIN_TIMEOUT, join_from_link};
#[cfg(not(feature = "selftest"))]
use crewcraft::hardware_key::HardwareKeys;
#[cfg(not(feature = "selftest"))]
use crewcraft::ios::{self, Screen};

/// The app's entry point, called by `android-activity` on its own thread once the activity is created; returning
/// ends the app.
// One of the crate's three pieces of unsafe code (see Cargo.toml): android-activity finds this function by its symbol
// name.
#[expect(unsafe_code, reason = "android-activity calls the app through the unmangled symbol android_main")]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("CrewCraft"));
    std::panic::set_hook(Box::new(|panic| log::error!("CrewCraft stopped: {panic}")));
    log::info!("{}", crate::version_line());
    let dir = crate::data_dir(app.internal_data_path().as_deref());
    #[cfg(feature = "selftest")]
    self_test(&app, dir);
    #[cfg(not(feature = "selftest"))]
    window(app, dir);
}

/// The running app, for `screen`, which is a plain function.
#[cfg(not(feature = "selftest"))]
static APP: OnceLock<AndroidApp> = OnceLock::new();

/// How far the keyboard reaches, for `screen` too.
#[cfg(not(feature = "selftest"))]
static KEYBOARD_REACH: Mutex<crate::KeyboardReach> = Mutex::new(crate::KeyboardReach::new());

/// What Android covers of the window, in points; the keyboard is part of the bottom edge.
#[cfg(not(feature = "selftest"))]
fn screen() -> Option<Screen> {
    let app = APP.get()?;
    let covered = crate::jvm::covered(&crate::jvm::java_vm()?, app.activity_as_ptr())?;
    let density = app.config().density();
    let height = app.native_window().map_or(0, |window| window.height());
    let bottom = KEYBOARD_REACH.lock().unwrap_or_else(PoisonError::into_inner).believable(covered.bottom, height);
    Some(Screen {
        safe_top: crate::points(covered.top, density),
        safe_left: crate::points(covered.left, density),
        safe_right: crate::points(covered.right, density),
        safe_bottom: crate::points(bottom, density),
        ..Screen::default()
    })
}

/// The app's window, with the device key in the Android Keystore (T403). Without a JVM handle there is no Keystore,
/// and the app says that it cannot keep an enrollment (the desktop key store it falls back to does not exist here).
#[cfg(not(feature = "selftest"))]
fn window(app: AndroidApp, dir: Option<std::path::PathBuf>) {
    let keystore = crate::keystore::AndroidKeystore::new().ok().map(|keys| Arc::new(keys) as Arc<dyn HardwareKeys>);
    let launch_link = crate::jvm::java_vm().and_then(|vm| crate::jvm::launch_link(&vm, app.activity_as_ptr()));
    let _ = APP.set(app.clone());
    let options = eframe::NativeOptions { android_app: Some(app.clone()), renderer: eframe::Renderer::Glow, ..Default::default() };
    let join = join_from_link(JOIN_TIMEOUT);
    let started = eframe::run_native(
        "CrewCraft",
        options,
        Box::new(move |creation| {
            let mut inner = match keystore {
                Some(keys) => DesktopApp::with_hardware_keys(&creation.egui_ctx, join, dir, keys),
                None => DesktopApp::with_data_dir(&creation.egui_ctx, join, dir),
            };
            // Opened from a crewcraft://enroll link (T405): the link fills the enrollment form. Never logged.
            if let Some(link) = launch_link {
                if inner.open_link(&link) {
                    log::info!("CrewCraft opened from an invitation link");
                } else {
                    log::info!("CrewCraft opened from a link that is not an invitation link ({} characters)", link.len());
                }
            }
            Ok(Box::new(PhoneApp {
                inner: ios::PhoneApp::with_reader(inner, false, screen),
                app,
                keyboard: crate::Keyboard::default(),
                recheck: crate::Recheck::default(),
            }))
        }),
    );
    match started {
        Ok(()) => log::info!("CrewCraft closed"),
        Err(error) => log::error!("CrewCraft could not open its window: {error}"),
    }
}

/// The emulator self-test (`selftest`) on its own thread, while this thread keeps answering Android's events so the
/// activity stays responsive; the app ends when the test does.
#[cfg(feature = "selftest")]
fn self_test(app: &AndroidApp, dir: Option<std::path::PathBuf>) {
    let test = std::thread::spawn(move || crate::selftest::run(dir.as_deref()));
    while !test.is_finished() {
        app.poll_events(Some(std::time::Duration::from_millis(200)), |_| {});
    }
    let _ = test.join();
}

/// The desktop app, inside the part of the window Android leaves free, plus the soft keyboard.
#[cfg(not(feature = "selftest"))]
struct PhoneApp {
    inner: ios::PhoneApp<DesktopApp>,
    app: AndroidApp,
    keyboard: crate::Keyboard,
    recheck: crate::Recheck,
}

#[cfg(not(feature = "selftest"))]
impl eframe::App for PhoneApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.inner.raw_input_hook(ctx, raw_input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        eframe::App::ui(&mut self.inner, ui, frame);
        match self.keyboard.after_drawing(ui.ctx()) {
            Some(true) => self.app.show_soft_input(false),
            Some(false) => self.app.hide_soft_input(false),
            None => {}
        }
        if self.recheck.after_frame(ui.ctx().viewport_rect().size(), self.inner.last_insets().is_some()) {
            ui.ctx().request_repaint_after(ios::SETTLE_INTERVAL);
        }
    }
}
