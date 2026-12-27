//! The app's scene on an iPhone: hands the `crewcraft://` link iOS opens the app with to the Rust app (task T423), puts
//! the app's window on the screen (task T419), and shows a web page over the app (task T414b).
//!
//! Owns: the link inbox (`LinkInbox`), plain Rust and tested everywhere, and on iOS the scene delegate that fills it
//! (`ios`, the crate's one `unsafe` module). winit 0.30 has no scene support and offers no event for an opened URL. iOS
//! hands a link to the scene delegate in two ways: with the scene's connection when the link starts the app, and through
//! `scene:openURLContexts:` when the app is already running.
//!
//! The inbox keeps only the newest link, at most `MAX_LINK_BYTES` long and only with the `crewcraft` scheme; the app
//! takes it before its next frame and decides whether it is an invitation link. A link carries an invitation code, a
//! secret: it is wiped from memory when dropped and never logged here.
//!
//! The page (`open_page`, `page_is_open`, `close_page`) is Safari's own view inside the app. An organization's sign-in
//! page opens there, because iOS stops an app soon after another one comes to the front, and the app must be running to
//! receive the browser that comes back from the page.
//!
//! Photos and files (`pick_files`, `share_file`, `file_news`; task T429) come from the system's own pickers and go to its
//! own sheet, in `ios/files.rs`.
//!
//! A call's sound (`in_call`, `may_listen`; task T455): the audio session and the microphone's permission, in
//! `ios/sound.rs`.
//!
//! Light and dark (`phone_is_dark`, `set_dark`): what the phone is set to, and the look of what iOS draws over the app.
//!
//! Called by: `crewcraft::ios` (the iOS shell installs it before the window opens, attaches the window, takes links
//! each frame, and opens and closes the page).
//! Calls: UIKit and Foundation through objc2, on iOS only.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use zeroize::Zeroizing;

#[cfg(target_os = "ios")]
mod ios;

/// The longest link the inbox accepts. An invitation link is well under 300 bytes; anything far longer is not one.
pub const MAX_LINK_BYTES: usize = 4096;

/// The URL scheme the app registers (`CFBundleURLSchemes` in its Info.plist).
pub const SCHEME: &str = "crewcraft";

type Waker = Box<dyn Fn() + Send + Sync>;

/// The newest link the app was opened with that the app has not taken yet, and how to wake the app when one comes.
pub struct LinkInbox {
    pending: Mutex<Option<Zeroizing<String>>>,
    waker: Mutex<Option<Waker>>,
}

impl Default for LinkInbox {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkInbox {
    pub const fn new() -> Self {
        Self { pending: Mutex::new(None), waker: Mutex::new(None) }
    }

    /// Keep `link` for the app, replacing one it has not taken yet, and wake the app. False, and nothing kept, for a
    /// link longer than `MAX_LINK_BYTES` or with another scheme than `crewcraft` (compared without case, as URL
    /// schemes are).
    pub fn offer(&self, link: &str) -> bool {
        if !acceptable(link) {
            return false;
        }
        *lock(&self.pending) = Some(Zeroizing::new(link.to_owned()));
        self.wake();
        true
    }

    /// The link waiting for the app, if any; the inbox is empty afterwards.
    pub fn take(&self) -> Option<Zeroizing<String>> {
        lock(&self.pending).take()
    }

    /// Whether a link is waiting.
    pub fn is_waiting(&self) -> bool {
        lock(&self.pending).is_some()
    }

    /// Call `waker` whenever a link arrives (for the window: ask for a frame). Replaces an earlier waker, and calls the
    /// new one at once when a link is already waiting.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *lock(&self.waker) = Some(Box::new(waker));
        if self.is_waiting() {
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(waker) = lock(&self.waker).as_ref() {
            waker();
        }
    }
}

/// Whether the inbox keeps `link`: not too long, and the `crewcraft` scheme.
pub fn acceptable(link: &str) -> bool {
    link.len() <= MAX_LINK_BYTES && link.split_once(':').is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case(SCHEME))
}

/// A poisoned lock still holds a usable value here (an `Option`), so a panic elsewhere never loses the inbox.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The app's inbox, which the iOS scene delegate fills.
pub fn inbox() -> &'static LinkInbox {
    static INBOX: LinkInbox = LinkInbox::new();
    &INBOX
}

/// Test only (feature `selftest`, never in a release): ask iOS to open `link` from inside the app, as a link the app
/// opens itself, so it goes through iOS's routing to the scene delegate's `scene:openURLContexts:` without the
/// confirmation iOS shows for a link opened from outside (which a script cannot tap). Call it on the main thread.
/// False when it could not be asked (not iOS, not the main thread, not a URL).
#[cfg(feature = "selftest")]
pub fn open_from_app(link: &str) -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::open_from_app(link)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = link;
        false
    }
}

/// Show the page at `url` over the app, in Safari's own view, which has a button to leave it. Call it on the main
/// thread. False when it could not be shown (not iOS, not the main thread, no window yet, not a URL).
pub fn open_page(url: &str) -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::open_page(url)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = url;
        false
    }
}

/// Whether the page `open_page` showed is still there: false once the person has left it. Main thread only (false
/// elsewhere).
pub fn page_is_open() -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::page_is_open()
    }
    #[cfg(not(target_os = "ios"))]
    {
        false
    }
}

/// Take away the page `open_page` showed, if it is still there. Main thread only.
pub fn close_page() {
    #[cfg(target_os = "ios")]
    ios::close_page();
}

/// What became of the picker or the sheet `pick_files` or `share_file` showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileNews {
    /// The person is done picking: the copies in the order they were picked (none when they left the picker), how many
    /// could not be copied, and how many were left out because they picked more than was asked for.
    Picked { files: Vec<PathBuf>, missed: usize, over: usize },
    /// The sheet is closed, whatever the person did with the file.
    Shared,
}

/// Show the system's picker for photos and videos, or for any file, and copy at most `most` of them into folders of
/// their own under `into`, which exists. Call it on the main thread. False when it could not be shown (not iOS, no window
/// yet, something else is shown over the app).
pub fn pick_files(photos: bool, most: usize, into: &Path) -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::files::pick(photos, most, into)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (photos, most, into);
        false
    }
}

/// Show the system's sheet to keep or share the file at `path`, which must stay until `FileNews::Shared`. As
/// `pick_files`.
pub fn share_file(path: &Path) -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::files::share(path)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = path;
        false
    }
}

/// What happened since `pick_files` or `share_file`, told once. Main thread only (`None` elsewhere).
pub fn file_news() -> Option<FileNews> {
    #[cfg(target_os = "ios")]
    {
        ios::files::news()
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

/// The app is in a call from now on, or no longer (task T455): microphone and speaker for a call, and iOS keeps the app
/// running behind others. From any thread, and it may take a moment. False when iOS refused, and elsewhere than on iOS.
pub fn in_call(on: bool) -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::sound::in_call(on)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = on;
        false
    }
}

/// Whether the person lets the app use the microphone. When they were never asked and `ask` is set, iOS asks them now,
/// and a later call says what they answered. From any thread. False elsewhere than on iOS.
pub fn may_listen(ask: bool) -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::sound::may_listen(ask)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = ask;
        false
    }
}

/// Whether the person has not said yet if the app may use the microphone. From any thread. False elsewhere than on iOS.
pub fn listening_unanswered() -> bool {
    #[cfg(target_os = "ios")]
    {
        ios::sound::listening_unanswered()
    }
    #[cfg(not(target_os = "ios"))]
    {
        false
    }
}

/// What `install` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installed {
    /// The scene delegate is ready for UIKit, and receives every link (iOS).
    Watching,
    /// Not on the main thread, so nothing was registered.
    NotMainThread,
    /// Not iOS: there is nothing to install.
    Unsupported,
}

/// Make the scene delegate ready, which receives links into `inbox()`. Call it once, on the main thread, before the
/// window opens (before winit starts UIKit), so UIKit finds it. Elsewhere than on iOS it does nothing.
pub fn install() -> Installed {
    #[cfg(target_os = "ios")]
    {
        ios::install()
    }
    #[cfg(not(target_os = "ios"))]
    {
        Installed::Unsupported
    }
}

/// Put the app's window on the screen: into the app's scene, and into each scene iOS connects later. Call it on the main
/// thread once the window exists. False when that was not possible (not the main thread, not a window of UIKit's).
#[cfg(target_os = "ios")]
pub fn attach_window(window: &impl raw_window_handle::HasWindowHandle) -> bool {
    ios::attach_window(window)
}

/// Whether the phone is set to dark colors; `None` before `attach_window`, or if iOS does not say.
#[cfg(target_os = "ios")]
pub fn phone_is_dark() -> Option<bool> {
    ios::phone_is_dark()
}

/// Give the app's window iOS's dark or light look: the status bar, the keyboard, and the system's pages and pickers over the
/// app follow. False when there is no window yet.
#[cfg(target_os = "ios")]
pub fn set_dark(dark: bool) -> bool {
    ios::set_dark(dark)
}
