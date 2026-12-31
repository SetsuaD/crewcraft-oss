//! The app on the phone (Android only): the entry point Android's `NativeActivity` reaches through
//! `android-activity`, and the eframe app around `crewcraft::app::DesktopApp`. Task T401.
//!
//! Owns: starting the log, the window and the controller with the activity's private data folder, and showing or
//! hiding the soft keyboard as text fields gain and lose the focus. winit also asks for the keyboard when egui
//! wants text input; asking here as well, explicitly, makes it appear on phones where winit's implicit request is
//! ignored. The layout stays clear of Android's bars, a camera cutout and the keyboard (T408): the insets are read
//! before every frame and laid out by the wrapper the iPhone app uses (`crewcraft::ios::PhoneApp`). The controller
//! keeps the device key in the Android Keystore (`keystore`, T403), photos and files come from the phone's pickers
//! (`files`, T431), a call's sound goes through `sound` (T455), and the app ends with its activity (T409,
//! `EndsWithActivity`). A `selftest` build runs the emulator self-test instead of the window. Called by:
//! `android-activity` (`android_main`). Calls: `crewcraft::app`, eframe, `keystore`, `selftest`, the crate root.

#[cfg(not(feature = "selftest"))]
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

#[cfg(not(feature = "selftest"))]
use eframe::egui;
#[cfg(not(feature = "selftest"))]
use winit::application::ApplicationHandler;
#[cfg(not(feature = "selftest"))]
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
#[cfg(not(feature = "selftest"))]
use winit::event_loop::{ActiveEventLoop, EventLoop};
#[cfg(not(feature = "selftest"))]
use winit::platform::android::EventLoopBuilderExtAndroid;
use winit::platform::android::activity::AndroidApp;
#[cfg(not(feature = "selftest"))]
use winit::window::WindowId;

#[cfg(not(feature = "selftest"))]
use crewcraft::app::{DesktopApp, JOIN_TIMEOUT, Phone, join_from_link};
#[cfg(not(feature = "selftest"))]
use crewcraft::hardware_key::HardwareKeys;
#[cfg(not(feature = "selftest"))]
use crewcraft::ios::{self, Screen};
#[cfg(not(feature = "selftest"))]
use crewcraft::loopback::phone_browser;
#[cfg(not(feature = "selftest"))]
use crewcraft::phone_files::PhoneFiles;
#[cfg(not(feature = "selftest"))]
use crewcraft::phone_sound::{PhoneSound, app_behind, phone_turned};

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

/// The window's egui, to ask for a frame from outside one.
#[cfg(not(feature = "selftest"))]
static WINDOW: OnceLock<egui::Context> = OnceLock::new();

/// The link that was opened while the app runs, until the next frame opens it (T500).
#[cfg(not(feature = "selftest"))]
static LINK: Mutex<Option<String>> = Mutex::new(None);

/// Opens a `crewcraft://` link in the window. The log says what became of it, never the link: an invitation is a secret.
#[cfg(not(feature = "selftest"))]
fn open_link(app: &mut DesktopApp, link: &str) {
    if app.open_link(link) {
        log::info!("CrewCraft opened from a link");
    } else {
        log::info!("CrewCraft opened from a link it cannot read ({} characters)", link.len());
    }
}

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
    let settings = crate::jvm::settings(app);
    let bottom = KEYBOARD_REACH.lock().unwrap_or_else(PoisonError::into_inner).believable(covered.bottom, height);
    Some(Screen {
        safe_top: crate::points(covered.top, density),
        safe_left: crate::points(covered.left, density),
        safe_right: crate::points(covered.right, density),
        safe_bottom: crate::points(bottom, density),
        dark: settings.map(|settings| settings.night),
        device: settings.map(|settings| settings.device),
        ..Screen::default()
    })
}

/// The phone's settings and what it covers of the window. When either changes, the window is drawn again.
#[cfg(not(feature = "selftest"))]
fn look_at_phone(app: &AndroidApp) -> (Option<crate::jvm::Settings>, Option<crate::Covered>) {
    (crate::jvm::settings(app), crate::jvm::java_vm().and_then(|vm| crate::jvm::covered(&vm, app.activity_as_ptr())))
}

/// Has the icons in Android's bars drawn light over dark colors and dark over light ones.
#[cfg(not(feature = "selftest"))]
fn bars(dark: bool) -> bool {
    APP.get().is_some_and(|app| crate::jvm::set_bars(app, dark))
}

/// Opens a page in the phone's browser (T414a), from whichever thread asks.
#[cfg(not(feature = "selftest"))]
fn open_page(url: &str) -> std::io::Result<()> {
    let (Some(app), Some(vm)) = (APP.get(), crate::jvm::java_vm()) else {
        return Err(std::io::Error::other("the app has not started"));
    };
    crate::jvm::open_page(&vm, app.activity_as_ptr(), url)
}

/// The app's window, with the device key in the Android Keystore (T403). Without a JVM handle there is no Keystore,
/// and the app says that it cannot keep an enrollment (the desktop key store it falls back to does not exist here).
#[cfg(not(feature = "selftest"))]
fn window(app: AndroidApp, dir: Option<std::path::PathBuf>) {
    let keystore = crate::keystore::AndroidKeystore::new().ok().map(|keys| Arc::new(keys) as Arc<dyn HardwareKeys>);
    let launch_link = crate::jvm::java_vm().and_then(|vm| crate::jvm::launch_link(&vm, app.activity_as_ptr()));
    let _ = APP.set(app.clone());
    let files = crate::files::SystemFiles::new(app.clone()).map(|files| Arc::new(files) as Arc<dyn PhoneFiles>);
    let sound: Arc<dyn PhoneSound> = Arc::new(crate::sound::SystemSound::new(app.clone()));
    let options = eframe::NativeOptions { android_app: Some(app.clone()), renderer: eframe::Renderer::Glow, ..Default::default() };
    let join = join_from_link(JOIN_TIMEOUT);
    let event_loop = match EventLoop::<eframe::UserEvent>::with_user_event().with_android_app(app.clone()).build() {
        Ok(event_loop) => event_loop,
        Err(error) => return log::error!("CrewCraft could not open its window: {error}"),
    };
    let activity = app.clone();
    let inner = eframe::create_native(
        "CrewCraft",
        options,
        Box::new(move |creation| {
            let _ = WINDOW.set(creation.egui_ctx.clone());
            let mut inner = match keystore {
                Some(keys) => DesktopApp::with_phone(
                    &creation.egui_ctx,
                    join,
                    dir,
                    Phone { keys, browser: phone_browser(open_page), files, sound: Some(sound) },
                ),
                None => DesktopApp::with_data_dir(&creation.egui_ctx, join, dir),
            };
            // The license files are inside the package.
            let assets = app.clone();
            inner.read_package_with(Box::new(move |name| {
                let path = std::ffi::CString::new(format!("licenses/{name}")).ok()?;
                let mut file = assets.asset_manager().open(&path)?;
                Some(String::from_utf8_lossy(file.buffer().ok()?).into_owned())
            }));
            if let Some(link) = launch_link {
                open_link(&mut inner, &link);
            }
            Ok(Box::new(PhoneApp {
                inner: ios::PhoneApp::with_reader(inner, false, screen).with_bars(bars).with_device(DesktopApp::device_is),
                app,
                keyboard: crate::Keyboard::default(),
                recheck: crate::Recheck::default(),
            }))
        }),
        &event_loop,
    );
    let started = event_loop.run_app(&mut EndsWithActivity { inner, phone: look_at_phone(&activity), app: activity, hidden: true });
    match started {
        Ok(()) => log::info!("CrewCraft closed"),
        Err(error) => log::error!("CrewCraft could not open its window: {error}"),
    }
    // winit makes one event loop in a process, so a new activity needs a new process.
    if let Some(vm) = crate::jvm::java_vm() {
        crate::jvm::end_process(&vm);
    }
}

/// The window's event handler, which also has the window drawn again when the phone's light or dark setting, its text size
/// or what it covers of the window changes (winit keeps that to itself) and when a link is opened while the app runs, and ends the app when Android destroys the activity. Android's main thread waits
/// in `onDestroy` until `android_main` returns, and winit 0.30 only logs that event: without this the app would hang
/// there for good, and so would the activity Android starts in its place. The process ends here rather than through
/// `ActiveEventLoop::exit`, on which eframe 0.37 panics once Android has taken the window. The app opens again when
/// the person returns to it, or at once if Android was only replacing the activity, and signs in again from what it
/// keeps on the phone.
#[cfg(not(feature = "selftest"))]
struct EndsWithActivity<H> {
    inner: H,
    app: AndroidApp,
    /// Whether the activity has no window. Android takes the window away before it destroys the activity.
    hidden: bool,
    /// The phone's settings and what it covers of the window, at the last look.
    phone: (Option<crate::jvm::Settings>, Option<crate::Covered>),
}

#[cfg(not(feature = "selftest"))]
impl<H: ApplicationHandler<eframe::UserEvent>> ApplicationHandler<eframe::UserEvent> for EndsWithActivity<H> {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.inner.new_events(event_loop, cause);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.hidden = false;
        app_behind(false);
        self.inner.resumed(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        self.inner.user_event(event_loop, event);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window: WindowId, event: WindowEvent) {
        self.inner.window_event(event_loop, window, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, device: DeviceId, event: DeviceEvent) {
        self.inner.device_event(event_loop, device, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.about_to_wait(event_loop);
        // Android builds its bars anew for another text size, and covers nothing until they are there.
        let phone = look_at_phone(&self.app);
        if phone != self.phone {
            self.phone = phone;
            if let Some(window) = WINDOW.get() {
                window.request_repaint();
            }
        }
        if let Some(link) = crate::jvm::link_opened(&self.app) {
            *LINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(link);
            if let Some(window) = WINDOW.get() {
                window.request_repaint();
            }
        }
        if self.hidden
            && let Some(vm) = crate::jvm::java_vm()
            && crate::jvm::destroyed(&vm, self.app.activity_as_ptr())
        {
            log::info!("CrewCraft ends with its activity");
            crate::jvm::reopen_if_replaced(&vm, self.app.activity_as_ptr());
            crate::jvm::end_process(&vm);
        }
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.hidden = true;
        // Android takes the camera from an app that is not in front.
        app_behind(true);
        self.inner.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.memory_warning(event_loop);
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

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.inner.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if let Some(link) = LINK.lock().unwrap_or_else(PoisonError::into_inner).take() {
            open_link(self.inner.inner_mut(), &link);
        }
        eframe::App::ui(&mut self.inner, ui, frame);
        // While the camera is on there is a frame for each of its pictures, so a turn is seen at once.
        if self.inner.inner_mut().camera_on()
            && let Some(degrees) = crate::jvm::turned(&self.app)
        {
            phone_turned(degrees);
        }
        match self.keyboard.after_drawing(ui.ctx()) {
            Some(true) => self.app.show_soft_input(false),
            Some(false) => self.app.hide_soft_input(false),
            None => {}
        }
        if self.inner.inner_mut().take_leaving()
            && let Some(vm) = crate::jvm::java_vm()
        {
            crate::jvm::leave(&vm, self.app.activity_as_ptr());
        }
        if self.recheck.after_frame(ui.ctx().viewport_rect().size(), self.inner.last_insets().is_some()) {
            ui.ctx().request_repaint_after(ios::SETTLE_INTERVAL);
        }
    }
}
