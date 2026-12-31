//! The iOS shell around the desktop window. Task T421.
//!
//! Owns: how the window lives on an iPhone. eframe opens it through winit's iOS backend, which turns taps into
//! touches and raises the on-screen keyboard when a text field takes focus (egui asks for text input, winit makes its
//! view the first responder, and the typed characters and Backspace arrive as key events). The window and its phone
//! layout are `crewcraft-desktop-ui`'s, with the bundled font, unchanged.
//!
//! What winit 0.30 does not do on iOS is report where the keyboard is, so a field near the bottom of the screen (the
//! composer) would sit under it. `PhoneApp` reads the key window's safe area and its keyboard layout guide from UIKit
//! before every frame and gives egui the larger of the two at the bottom, so the layout ends above the keyboard and
//! clear of the home indicator, the status bar and the Dynamic Island. The keyboard slides in and out without telling
//! winit, so after it moves `PhoneApp` looks again for a moment until it stops.
//!
//! Invitation links (T423): winit 0.30 gives the app no event for the URL iOS opens it with, so `run` installs
//! `crewcraft-ios-links`' scene delegate before the window opens; it puts each `crewcraft://` link (the one that started
//! the app, and any opened while it runs) in that crate's inbox and asks for a frame. `PhoneApp::with_links` takes the
//! link before the next frame and hands it to the app (`DesktopApp::open_link`, which fills the enrollment form when it
//! is an invitation link). Only whether a link was an invitation link is logged, never the link.
//!
//! An organization's sign-in page (T414b): Safari would push the app into the background, where iOS stops it before the
//! browser can come back to it, so the page opens over the app instead. The controller's threads may only ask
//! (`PageRequest`); `PhoneApp::with_pages` opens the page after the next frame, closes it when the app no longer waits
//! for it, and tells the app to stop waiting when the person has left the page.
//!
//! VoiceOver (T582): AccessKit gives UIKit the window's controls. Its double tap arrives as a click; `PhoneApp` asks for the
//! focus as well, so that a text field gets the keyboard.
//!
//! Called by: `main.rs` on iOS (`run`). Calls: `app::DesktopApp`, `crewcraft_ios_links`, and UIKit through its Rust
//! bindings (`objc2-ui-kit`, whose calls used here are safe), on iOS only; everything else is plain Rust, tested
//! everywhere. The Secure Enclave key (T422) is in `ios_keys`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

pub use crewcraft_desktop_ui::appearance::Device;
use crewcraft_ios_links::LinkInbox;
use eframe::egui::{self, SafeAreaInsets, epaint::MarginF32};

/// The launch argument that puts the text cursor in the first text field once the window is up, as a tap on it
/// would, so the keyboard comes up. A simulator has nothing that can tap, so this is how the keyboard is checked there:
/// `xcrun simctl launch <device> io.github.setsuad.crewcraft --focus-first-field`.
pub const FOCUS_FIRST_FIELD: &str = "--focus-first-field";

/// How many frames `FOCUS_FIRST_FIELD` tries before giving up. Each presses Tab (which moves the focus to the next
/// widget) or, once a text field has the focus, places its cursor; the enrollment screen needs two.
pub const FOCUS_TRIES: u8 = 8;

/// How often the insets are read again while the keyboard may be moving.
pub const SETTLE_INTERVAL: Duration = Duration::from_millis(50);
/// How many frames, `SETTLE_INTERVAL` apart, the insets are read again after they or the text focus changed: about
/// twice the keyboard's slide.
pub const SETTLE_FRAMES: u8 = 12;

/// The app's data folder on iOS: `Library/Application Support/CrewCraft` in the app's own container, which iOS names
/// in `HOME`. Only this app can read it, and it goes when the app is deleted. `None` without a home folder.
pub fn data_dir(home: Option<PathBuf>) -> Option<PathBuf> {
    home.filter(|home| home.is_absolute()).map(|home| home.join("Library").join("Application Support").join("CrewCraft"))
}

/// What UIKit reports about the key window, in points: its height, its safe-area insets, and the frame of its
/// keyboard layout guide (top edge and height), which is the keyboard when the keyboard is shown and the bottom of the
/// safe area when it is not. Before UIKit has laid the guide out its frame is empty, and it is then ignored.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Screen {
    pub height: f32,
    pub safe_top: f32,
    pub safe_left: f32,
    pub safe_right: f32,
    pub safe_bottom: f32,
    pub keyboard_top: f32,
    pub keyboard_height: f32,
    /// Whether the phone is set to dark colors, if it says. winit reports this on neither kind of phone.
    pub dark: Option<bool>,
    /// The phone's other settings that the window follows, if it says (T583, T584).
    pub device: Option<Device>,
}

fn points(value: f32) -> f32 {
    if value.is_finite() { value.max(0.0) } else { 0.0 }
}

/// The insets egui lays the window out within, in the phone's points: the safe area, with the bottom raised to the keyboard's top edge
/// whenever the keyboard covers more of the screen than the safe area does.
pub fn insets(screen: &Screen) -> SafeAreaInsets {
    let height = points(screen.height);
    let laid_out = screen.keyboard_top.is_finite() && screen.keyboard_height.is_finite() && screen.keyboard_height > 0.0;
    let covered = if laid_out { (height - screen.keyboard_top).clamp(0.0, height) } else { 0.0 };
    SafeAreaInsets(MarginF32 {
        top: points(screen.safe_top),
        left: points(screen.safe_left),
        right: points(screen.safe_right),
        bottom: points(screen.safe_bottom).max(covered),
    })
}

/// Reads the key window's [`Screen`]. `None` before the window exists, off the main thread, and on other systems.
pub type ReadScreen = fn() -> Option<Screen>;

/// Tells the phone whether the app is dark behind the phone's own bars, so that their icons can be read there; false when
/// it cannot be told yet.
pub type SetBars = fn(dark: bool) -> bool;

/// Tells the app how the phone is set to show programs (`DesktopApp::device_is`).
pub type TellDevice<A> = fn(&mut A, &egui::Context, Device);

/// Hands a link the app was opened with to the app; true when it was an invitation link (`DesktopApp::open_link`).
pub type OpenLink<A> = fn(&mut A, &str) -> bool;

/// What `PhoneApp` did with the links it took, for the log and the tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinksSeen {
    /// Links the app took as invitation links.
    pub invitations: u32,
    /// Links that were not invitation links.
    pub others: u32,
}

/// How often the app looks, while a page is open over it, whether the person has left the page.
pub const PAGE_INTERVAL: Duration = Duration::from_millis(250);

/// A page the app asked for, from whichever thread, until the window's thread opens it. Only the newest is kept.
#[derive(Clone, Default)]
pub struct PageRequest(Arc<Mutex<Option<String>>>);

impl PageRequest {
    pub fn ask(&self, url: &str) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(url.to_owned());
    }

    fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// How a page is shown over the app, and what the app `A` knows about it.
pub struct Pages<A> {
    /// Show the page at this address; false when that is not possible.
    pub open: fn(&str) -> bool,
    /// Whether it is still shown: the person can leave it.
    pub is_open: fn() -> bool,
    pub close: fn(),
    /// Whether the app waits for the person on the page.
    pub waiting: fn(&A) -> bool,
    /// Stop waiting.
    pub cancel: fn(&mut A),
}

/// Where the page over the app is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    None,
    /// Could not be shown, and the app has not said yet that it waits for it (it says so just after asking).
    Refused,
    /// Shown, and the app has not said that it waits for it: not yet, or it is a page nobody has to come back from.
    Opened,
    /// Shown, and the app waits for the person there.
    Waiting,
}

/// Wraps the window app for a phone: the insets before every frame, `FOCUS_FIRST_FIELD`, invitation links, and pages
/// over the app.
pub struct PhoneApp<A> {
    inner: A,
    read: ReadScreen,
    /// Where links arrive and how the app opens one (`with_links`).
    links: Option<(&'static LinkInbox, OpenLink<A>)>,
    /// The pages asked for and how one is shown (`with_pages`), and the one shown now.
    pages: Option<(PageRequest, Pages<A>)>,
    page: Page,
    /// Whether the inbox has been told how to ask for a frame.
    waker_set: bool,
    seen: LinksSeen,
    last: Option<SafeAreaInsets>,
    /// The phone's light or dark setting, as last read.
    system: Option<egui::Theme>,
    /// How the phone is told what is behind its bars (`with_bars`), and whether that was dark when it was last told.
    bars: Option<SetBars>,
    bars_dark: Option<bool>,
    /// How the app is told the phone's settings (`with_device`), and what it was told last.
    tell_device: Option<TellDevice<A>>,
    device: Option<Device>,
    /// Whether a text field had the keyboard focus in the last frame.
    typing: bool,
    /// Frames left to keep reading the insets after the keyboard or the insets moved.
    settle: u8,
    /// Tab presses left for `FOCUS_FIRST_FIELD`.
    focus_tries: u8,
}

impl<A: eframe::App> PhoneApp<A> {
    /// `inner` with the insets read from UIKit. `focus_first_field` is whether the app was launched with
    /// `FOCUS_FIRST_FIELD`.
    pub fn new(inner: A, focus_first_field: bool) -> Self {
        Self::with_reader(inner, focus_first_field, read_uikit)
    }

    /// `new` with another source of the insets (tests pass their own).
    pub fn with_reader(inner: A, focus_first_field: bool, read: ReadScreen) -> Self {
        Self {
            inner,
            read,
            links: None,
            pages: None,
            page: Page::None,
            waker_set: false,
            seen: LinksSeen::default(),
            last: None,
            system: None,
            bars: None,
            bars_dark: None,
            tell_device: None,
            device: None,
            typing: false,
            settle: 0,
            focus_tries: if focus_first_field { FOCUS_TRIES } else { 0 },
        }
    }

    /// Take each link that arrives in `inbox` before the next frame and hand it to the app with `open`. The inbox is
    /// told to ask for a frame when a link comes, so a link opened while the app is running is taken at once.
    pub fn with_links(mut self, inbox: &'static LinkInbox, open: OpenLink<A>) -> Self {
        self.links = Some((inbox, open));
        self
    }

    /// Keep the phone's own bars readable over the app's colors with `set`.
    pub fn with_bars(mut self, set: SetBars) -> Self {
        self.bars = Some(set);
        self
    }

    /// Have the app follow the phone's settings: `tell` it at the start and at each change.
    pub fn with_device(mut self, tell: TellDevice<A>) -> Self {
        self.tell_device = Some(tell);
        self
    }

    /// Show each page that is asked for in `request` over the app. Whoever asks also asks egui for a frame.
    pub fn with_pages(mut self, request: PageRequest, pages: Pages<A>) -> Self {
        self.pages = Some((request, pages));
        self
    }

    pub fn inner(&self) -> &A {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut A {
        &mut self.inner
    }

    /// What the app did with the links taken so far.
    pub fn links_seen(&self) -> LinksSeen {
        self.seen
    }

    /// Before a frame: give the inbox a way to ask for frames (once), then hand a waiting link to the app.
    fn take_link(&mut self, ctx: &egui::Context) {
        let Some((inbox, open)) = self.links else { return };
        if !self.waker_set {
            self.waker_set = true;
            let ctx = ctx.clone();
            inbox.set_waker(move || ctx.request_repaint());
        }
        if let Some(link) = inbox.take() {
            if open(&mut self.inner, &link) {
                self.seen.invitations += 1;
                eprintln!("crewcraft: opened from an invitation link");
            } else {
                self.seen.others += 1;
                eprintln!("crewcraft: opened from a link that is not an invitation link ({} characters)", link.len());
            }
        }
    }

    /// The insets given to egui in the last frame, if UIKit answered.
    pub fn last_insets(&self) -> Option<SafeAreaInsets> {
        self.last
    }
}

/// A phone's screen reader activates what it reads with a double tap, and has no other request for the focus (task T582).
/// egui answers with a click, which gives a text field neither the focus nor the keyboard, so ask for both.
fn focus_what_is_activated(raw_input: &mut egui::RawInput) {
    use egui::accesskit::{Action, ActionRequest};
    let focus = raw_input.events.iter().filter_map(|event| match event {
        egui::Event::AccessKitActionRequest(request) if request.action == Action::Click => {
            Some(egui::Event::AccessKitActionRequest(ActionRequest { action: Action::Focus, data: None, ..request.clone() }))
        }
        _ => None,
    });
    let focus: Vec<_> = focus.collect();
    raw_input.events.extend(focus);
}

impl<A: eframe::App> eframe::App for PhoneApp<A> {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.take_link(ctx);
        self.inner.raw_input_hook(ctx, raw_input);
        focus_what_is_activated(raw_input);
        if let Some(screen) = (self.read)() {
            // The phone's points are not the window's while the person has everything drawn larger or smaller (T575).
            let insets = SafeAreaInsets(insets(&screen).0 / ctx.zoom_factor());
            raw_input.safe_area_insets = Some(insets);
            if let Some(dark) = screen.dark {
                self.system = Some(if dark { egui::Theme::Dark } else { egui::Theme::Light });
            }
            if let (Some(tell), Some(device)) = (self.tell_device, screen.device)
                && self.device != Some(device)
            {
                self.device = Some(device);
                tell(&mut self.inner, ctx, device);
            }
            if self.last != Some(insets) {
                self.last = Some(insets);
                self.settle = SETTLE_FRAMES;
                // The real-iPhone check (T425) reads the layout from the log: the safe area, and the bottom raised
                // to the keyboard while it is up.
                #[cfg(feature = "selftest")]
                eprintln!(
                    "crewcraft self-test: layout screen_height={:.0} safe_top={:.0} safe_bottom={:.0} keyboard_height={:.0} inset_top={:.0} inset_bottom={:.0}",
                    screen.height, screen.safe_top, screen.safe_bottom, screen.keyboard_height, insets.0.top, insets.0.bottom
                );
            }
        }
        raw_input.system_theme = self.system.or(raw_input.system_theme);
        if self.focus_tries > 0 && !self.typing {
            self.focus_tries -= 1;
            focus_step(ctx, raw_input);
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.inner.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        inside_insets(ui, |ui| self.inner.ui(ui, frame));
        self.match_bars(ui.visuals().panel_fill);
        let ctx = ui.ctx().clone();
        // egui asks for text input (`ime`) exactly when a text field has the keyboard focus.
        let typing = ctx.output(|output| output.ime.is_some());
        self.end_frame(&ctx, typing);
        self.turn_page(&ctx);
    }
}

impl<A> PhoneApp<A> {
    /// After each frame: tell the phone when `behind`, the color drawn behind its bars, turns light or dark.
    pub fn match_bars(&mut self, behind: egui::Color32) {
        let dark = behind.intensity() < 0.5;
        if let Some(set) = self.bars
            && self.bars_dark != Some(dark)
            && set(dark)
        {
            self.bars_dark = Some(dark);
        }
    }

    /// After each frame: open a page that was asked for, close it once the app no longer waits for it, and stop the
    /// app's wait when the person has left the page (nothing else would lead back to it).
    pub fn turn_page(&mut self, ctx: &egui::Context) {
        let Some((request, pages)) = &self.pages else { return };
        if let Some(url) = request.take() {
            self.page = if (pages.open)(&url) { Page::Opened } else { Page::Refused };
            if self.page == Page::Refused {
                // Never the address: it holds the sign-in's state.
                eprintln!("crewcraft: a page could not be shown over the app");
            }
        }
        self.page = match (self.page, (pages.waiting)(&self.inner), (pages.is_open)()) {
            (Page::None, _, _) => Page::None,
            (_, true, true) => Page::Waiting,
            (_, true, false) => {
                (pages.cancel)(&mut self.inner);
                Page::None
            }
            (Page::Waiting, false, true) => {
                (pages.close)();
                Page::None
            }
            (Page::Waiting | Page::Opened, false, false) => Page::None,
            (page @ (Page::Refused | Page::Opened), false, _) => page,
        };
        if matches!(self.page, Page::Opened | Page::Waiting) {
            // UIKit tells nobody when the page goes.
            ctx.request_repaint_after(PAGE_INTERVAL);
        }
    }

    /// After each frame: `typing` is whether a text field has the keyboard focus. Schedules the next looks at the
    /// insets while the keyboard may be moving, and the next Tab for `FOCUS_FIRST_FIELD`.
    pub fn end_frame(&mut self, ctx: &egui::Context, typing: bool) {
        if typing != self.typing {
            self.typing = typing;
            self.settle = SETTLE_FRAMES;
        }
        if typing {
            self.focus_tries = 0;
        }
        if self.focus_tries > 0 {
            ctx.request_repaint();
        } else if self.settle > 0 {
            self.settle -= 1;
            ctx.request_repaint_after(SETTLE_INTERVAL);
        }
    }

    /// Whether a text field had the keyboard focus in the last frame.
    pub fn typing(&self) -> bool {
        self.typing
    }
}

/// Runs `add_contents` in the part of the root `ui` inside the insets (egui's content rect). The root Ui covers the
/// whole screen, so the area outside is painted with the window's background instead of eframe's clear colour.
pub fn inside_insets<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let content = ui.ctx().content_rect().intersect(ui.max_rect());
    ui.painter().rect_filled(ui.max_rect(), 0.0, ui.visuals().panel_fill);
    ui.scope_builder(egui::UiBuilder::new().max_rect(content), add_contents).inner
}

/// One step of `FOCUS_FIRST_FIELD`: when a text field has the focus, place its cursor at the start, which is what
/// makes egui ask for text input (a Tab alone focuses a field without a cursor); otherwise press Tab.
fn focus_step(ctx: &egui::Context, raw_input: &mut egui::RawInput) {
    let field = ctx.memory(|memory| memory.focused()).and_then(|id| egui::text_edit::TextEditState::load(ctx, id).map(|state| (id, state)));
    match field {
        Some((id, mut state)) => {
            let start = egui::text::CCursor::new(0);
            state.cursor.set_char_range(Some(egui::text_selection::CCursorRange::one(start)));
            state.store(ctx, id);
        }
        None => {
            for pressed in [true, false] {
                raw_input.events.push(egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
    }
}

#[cfg(target_os = "ios")]
fn read_uikit() -> Option<Screen> {
    use objc2_foundation::MainThreadMarker;
    use objc2_ui_kit::{UIApplication, UISceneActivationState, UIWindowScene};

    let main_thread = MainThreadMarker::new()?;
    for scene in UIApplication::sharedApplication(main_thread).connectedScenes().iter() {
        let Ok(scene) = scene.downcast::<UIWindowScene>() else { continue };
        if !matches!(scene.activationState(), UISceneActivationState::ForegroundActive | UISceneActivationState::ForegroundInactive) {
            continue;
        }
        let Some(window) = scene.keyWindow() else { continue };
        // The window's content view (winit's view, which egui draws into), or the window itself before it has one.
        let content = window.rootViewController().and_then(|controller| controller.view());
        let view: &objc2_ui_kit::UIView = match &content {
            Some(view) => view,
            None => &window,
        };
        let safe = view.safeAreaInsets();
        let guide = view.keyboardLayoutGuide();
        // Resolve any pending layout, so the guide's frame follows the keyboard in this frame rather than the last.
        view.layoutIfNeeded();
        let keyboard = guide.layoutFrame();
        return Some(Screen {
            height: view.bounds().size.height as f32,
            safe_top: safe.top as f32,
            safe_left: safe.left as f32,
            safe_right: safe.right as f32,
            safe_bottom: safe.bottom as f32,
            keyboard_top: keyboard.origin.y as f32,
            keyboard_height: keyboard.size.height as f32,
            dark: crewcraft_ios_links::phone_is_dark(),
            device: Some(Device {
                // What iOS makes of 100 points of ordinary text; the cast keeps to what fits.
                text_size: Some(objc2_ui_kit::UIFontMetrics::defaultMetrics().scaledValueForValue(100.0).round() as u16),
                high_contrast: objc2_ui_kit::UIAccessibilityDarkerSystemColorsEnabled(),
                less_motion: objc2_ui_kit::UIAccessibilityIsReduceMotionEnabled(),
            }),
        });
    }
    None
}

#[cfg(not(target_os = "ios"))]
fn read_uikit() -> Option<Screen> {
    None
}

/// Writes warnings and errors from the window's libraries (eframe, winit, wgpu) to standard error, the app's log on
/// iOS (`xcrun simctl launch --console-pty`), so a window that cannot open says why instead of the app just ending.
#[cfg(target_os = "ios")]
struct StderrLog;

#[cfg(target_os = "ios")]
impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("crewcraft {} {}: {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

#[cfg(target_os = "ios")]
static STDERR_LOG: StderrLog = StderrLog;

/// The simulator self-test (T422; `cargo xtask ios --self-test`, never a release) on its own thread while the
/// window runs: `selftest` with the device key in the Keychain, for the test server fixed when the app was built.
/// Its lines go to standard error (`simctl launch --console`). It keeps its record in a folder of its own, so the
/// window beside it starts as on a new phone.
#[cfg(all(target_os = "ios", feature = "selftest"))]
fn self_test(keys: std::sync::Arc<dyn crate::hardware_key::HardwareKeys>) {
    const ACCOUNT: crate::selftest::Account<'static> = crate::selftest::Account {
        link: env!("CREWCRAFT_SELFTEST_LINK"),
        email: env!("CREWCRAFT_SELFTEST_EMAIL"),
        password: env!("CREWCRAFT_SELFTEST_PASSWORD"),
    };
    let dir = crate::app::data_dir().map(|dir| dir.join("selftest"));
    std::thread::spawn(move || {
        crate::selftest::run(dir.as_deref(), keys, ACCOUNT, "CrewCraft self-test on iOS", &|line| eprintln!("{line}"));
        // Then the links (T423): the window opens the test's invitation link through iOS (`OpensLinkAfterTest`).
        *self_test_link() = Some(ACCOUNT.link);
    });
}

/// The link the self-test's window opens through iOS once the test is done (T423), taken on the main thread.
#[cfg(all(target_os = "ios", feature = "selftest"))]
fn self_test_link() -> std::sync::MutexGuard<'static, Option<&'static str>> {
    static LINK: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);
    LINK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The self-test's window (never in a release): once the test is done it asks iOS to open the test's invitation link
/// from inside the app (`crewcraft_ios_links::open_from_app`). iOS hands it to the scene delegate's
/// `scene:openURLContexts:`, and the enrollment form fills as for a tapped link, without the confirmation iOS
/// shows for a link opened from outside, which nothing can tap on a simulator from a script.
#[cfg(all(target_os = "ios", feature = "selftest"))]
struct OpensLinkAfterTest<A> {
    inner: A,
    opened: bool,
}

#[cfg(all(target_os = "ios", feature = "selftest"))]
impl<A: eframe::App> eframe::App for OpensLinkAfterTest<A> {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if !self.opened
            && let Some(link) = self_test_link().take()
        {
            self.opened = true;
            let asked = crewcraft_ios_links::open_from_app(link);
            eprintln!("crewcraft self-test: asked iOS to open the invitation link from the app ({asked})");
        }
        self.inner.raw_input_hook(ctx, raw_input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.inner.ui(ui, frame);
        // Look again until the test is done (asked during the frame: a request made before it is used up by it).
        if !self.opened {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }
}

/// Pages in Safari's own view over the app's window (T414b).
#[cfg(target_os = "ios")]
const OVER_THE_APP: Pages<crate::app::DesktopApp> = Pages {
    open: crewcraft_ios_links::open_page,
    is_open: crewcraft_ios_links::page_is_open,
    close: crewcraft_ios_links::close_page,
    waiting: crate::app::DesktopApp::waiting_for_browser,
    cancel: crate::app::DesktopApp::cancel_browser,
};

/// The system's pickers and its sheet for a file (T429).
#[cfg(target_os = "ios")]
struct SystemFiles;

#[cfg(target_os = "ios")]
impl crate::phone_files::PhoneFiles for SystemFiles {
    fn folder(&self) -> std::path::PathBuf {
        // iOS empties it now and then, and does not back it up.
        std::env::temp_dir().join("crewcraft-files")
    }

    fn pick(&self, photos: bool, most: usize, into: &std::path::Path) -> std::io::Result<()> {
        shown(crewcraft_ios_links::pick_files(photos, most, into))
    }

    fn keep(&self, path: &std::path::Path) -> std::io::Result<()> {
        shown(crewcraft_ios_links::share_file(path))
    }

    fn news(&self) -> Option<crate::phone_files::FileNews> {
        use crate::phone_files::FileNews;
        use crewcraft_ios_links::FileNews as Seen;
        Some(match crewcraft_ios_links::file_news()? {
            Seen::Picked { files, missed, over } => FileNews::Picked { files, missed, over },
            Seen::Shared => FileNews::Kept(Ok(None)),
        })
    }
}

/// A call's sound: iOS wants to know that the app is in a call, and asks the person for the microphone (T455).
#[cfg(target_os = "ios")]
struct SystemSound;

#[cfg(target_os = "ios")]
impl crate::phone_sound::PhoneSound for SystemSound {
    fn in_call(&self, on: bool) {
        if !crewcraft_ios_links::in_call(on) {
            eprintln!("crewcraft: iOS did not {} the app's sound for calls", if on { "start" } else { "end" });
        }
    }

    fn may_listen(&self, ask: bool) -> bool {
        crewcraft_ios_links::may_listen(ask)
    }

    fn unanswered(&self, what: crate::phone_sound::Wanted) -> bool {
        what == crate::phone_sound::Wanted::Microphone && crewcraft_ios_links::listening_unanswered()
    }
}

#[cfg(target_os = "ios")]
fn shown(shown: bool) -> std::io::Result<()> {
    if shown { Ok(()) } else { Err(std::io::Error::other("iOS did not show it")) }
}

/// Opens the window on iOS and runs it until the app ends (on iOS the event loop never returns).
#[cfg(target_os = "ios")]
pub fn run(focus_first_field: bool) -> std::io::Result<()> {
    if log::set_logger(&STDERR_LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    // eframe asks wgpu for its default limits, which some Metal devices do not reach (the iOS Simulator has 15
    // inter-stage shader variables, not 16, and the window then fails to open). egui needs far less, so the device is
    // asked for exactly what the GPU offers.
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.device_descriptor = std::sync::Arc::new(|adapter| eframe::wgpu::DeviceDescriptor {
        label: Some("crewcraft"),
        required_limits: adapter.limits(),
        ..Default::default()
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("CrewCraft"),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration { wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup), ..Default::default() },
        ..Default::default()
    };
    let join = crate::app::join_from_link(crate::app::JOIN_TIMEOUT);
    // The device key lives in the Secure Enclave, kept in the app's Keychain (T422).
    let keys: std::sync::Arc<dyn crate::hardware_key::HardwareKeys> = std::sync::Arc::new(crate::ios_keys::IosKeychain::new());
    #[cfg(feature = "selftest")]
    self_test(keys.clone());
    // Before winit starts UIKit, so the link that launches the app is not missed (T423).
    let installed = crewcraft_ios_links::install();
    if installed != crewcraft_ios_links::Installed::Watching {
        eprintln!("crewcraft: invitation links will not reach the app ({installed:?})");
    }
    eframe::run_native(
        "CrewCraft",
        options,
        Box::new(move |creation| {
            // winit's window belongs to no scene, and iOS shows only windows that do (T419).
            if !crewcraft_ios_links::attach_window(creation) {
                eprintln!("crewcraft: the window could not be given to iOS, so it stays invisible");
            }
            let (request, frame) = (PageRequest::default(), creation.egui_ctx.clone());
            let browser = crate::loopback::phone_browser({
                let request = request.clone();
                move |url| {
                    request.ask(url);
                    frame.request_repaint();
                    Ok(())
                }
            });
            let phone =
                crate::app::Phone { keys, browser, files: Some(std::sync::Arc::new(SystemFiles)), sound: Some(std::sync::Arc::new(SystemSound)) };
            let app = crate::app::DesktopApp::with_phone(&creation.egui_ctx, join, crate::app::data_dir(), phone);
            let phone = PhoneApp::new(app, focus_first_field)
                .with_links(crewcraft_ios_links::inbox(), crate::app::DesktopApp::open_link)
                .with_pages(request, OVER_THE_APP)
                .with_bars(crewcraft_ios_links::set_dark)
                .with_device(crate::app::DesktopApp::device_is);
            #[cfg(feature = "selftest")]
            let phone = OpensLinkAfterTest { inner: phone, opened: false };
            Ok(Box::new(phone))
        }),
    )
    .map_err(|error| std::io::Error::other(format!("the window could not open: {error}")))
}
