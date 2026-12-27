//! The app's scene on iOS (tasks T423, T419): receives `crewcraft://` links, and puts the app's window on the screen;
//! and shows a web page over the app (task T414b). The crate's one `unsafe` module: declaring an Objective-C class,
//! calling a class the bindings do not have, and turning the window's handle into a view are unsafe code to the compiler.
//!
//! iOS shows an app through a scene, and refuses to start an app built with the iOS 27 SDK that has none. The app's
//! `Info.plist` names `CrewCraftSceneDelegate` (`xtask/src/ios.rs`), and UIKit makes one when it connects the scene.
//! winit 0.30 knows nothing of scenes: its window belongs to none and stays invisible until `attach_window` gives it
//! the connected one. iOS may take the scene of an app in the background away and connect a new one later, so the
//! window is kept here and moves to each scene that connects.
//!
//! A link reaches the delegate in the connection's options when it starts the app, and through
//! `scene:openURLContexts:` when the app is running.
//!
//! The page is `SFSafariViewController`: the person's sign-in happens in Safari's own process, which this app cannot
//! look into, and the app stays in front, so iOS keeps it running.

#![expect(
    unsafe_code,
    reason = "the scene delegate class (task T423), the window's handle (task T419), Safari's page (task T414b) the pickers (task T429), which have no Rust binding, the phone's light or dark setting, whose binding is unsafe, and the audio session (task T455), whose binding is unsafe"
)]

pub(crate) mod files;
pub(crate) mod sound;

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, extern_class, msg_send};
use objc2_foundation::{NSSet, NSString, NSURL};
use objc2_ui_kit::{
    UIApplication, UICoordinateSpace, UIInterfaceOrientation, UIModalPresentationStyle, UIOpenURLContext, UIResponder, UIScene,
    UISceneConnectionOptions, UISceneDelegate, UISceneSession, UITraitCollection, UIUserInterfaceStyle, UIView, UIViewController, UIWindow,
    UIWindowScene, UIWindowSceneDelegate,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::Installed;

thread_local! {
    /// The app's window, on the main thread, once `attach_window` has been given it.
    static WINDOW: RefCell<Option<Retained<UIWindow>>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: UIResponder has no subclassing requirements, and this class has no instance variables and no `Drop`.
    #[unsafe(super(UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CrewCraftSceneDelegate"]
    struct SceneDelegate;

    unsafe impl NSObjectProtocol for SceneDelegate {}

    unsafe impl UISceneDelegate for SceneDelegate {
        #[unsafe(method(scene:willConnectToSession:options:))]
        fn will_connect(&self, scene: &UIScene, _session: &UISceneSession, options: &UISceneConnectionOptions) {
            // SAFETY: the declared property. It is null when no link started the app (seen on iOS 27), which the
            // binding's own `URLContexts` does not allow for.
            let links: Option<Retained<NSSet<UIOpenURLContext>>> = unsafe { msg_send![options, URLContexts] };
            if let Some(links) = links {
                deliver(&links, "launch");
            }
            if let Some(scene) = scene.downcast_ref::<UIWindowScene>() {
                WINDOW.with_borrow(|window| {
                    if let Some(window) = window {
                        show(window, scene);
                    }
                });
            }
        }

        #[unsafe(method(scene:openURLContexts:))]
        fn open_urls(&self, _scene: &UIScene, contexts: &NSSet<UIOpenURLContext>) {
            deliver(contexts, "open");
        }
    }

    unsafe impl UIWindowSceneDelegate for SceneDelegate {
        // Also when the phone's light or dark setting changes. The app sees it in its next frame.
        #[unsafe(method(windowScene:didUpdateCoordinateSpace:interfaceOrientation:traitCollection:))]
        fn traits_changed(&self, _: &UIWindowScene, _: &ProtocolObject<dyn UICoordinateSpace>, _: UIInterfaceOrientation, _: &UITraitCollection) {
            crate::inbox().wake();
        }
    }
);

/// Hand the links' text to the inbox. A link is a secret: only whether it was kept is logged, never the link.
fn deliver(contexts: &NSSet<UIOpenURLContext>, how: &str) {
    for context in contexts {
        let Some(text) = context.URL().absoluteString() else { continue };
        let text = zeroize::Zeroizing::new(text.to_string());
        let kept = crate::inbox().offer(&text);
        eprintln!("crewcraft links: {how} link {} ({} characters)", if kept { "received" } else { "ignored" }, text.len());
    }
}

/// Put `window` on the screen, in `scene`.
fn show(window: &UIWindow, scene: &UIWindowScene) {
    window.setWindowScene(Some(scene));
    window.makeKeyAndVisible();
}

pub(crate) fn attach_window(window: &impl HasWindowHandle) -> bool {
    let Some(main_thread) = MainThreadMarker::new() else { return false };
    let Ok(handle) = window.window_handle() else { return false };
    let RawWindowHandle::UiKit(handle) = handle.as_raw() else { return false };
    // SAFETY: `HasWindowHandle` promises a UIView that is valid while `window` is borrowed, and this is the main
    // thread, the only one that may use it.
    let view: &UIView = unsafe { handle.ui_view.cast().as_ref() };
    let Some(window) = view.window() else { return false };
    let scene = UIApplication::sharedApplication(main_thread).connectedScenes().iter().find_map(|scene| scene.downcast::<UIWindowScene>().ok());
    if let Some(scene) = &scene {
        show(&window, scene);
    }
    // Without a scene yet, the delegate shows the window when one connects.
    WINDOW.set(Some(window));
    true
}

/// `crate::phone_is_dark`.
pub(crate) fn phone_is_dark() -> Option<bool> {
    // The scene's setting is the phone's own; the window's is what `set_dark` made it.
    let scene = WINDOW.with_borrow(|window| window.as_ref()?.windowScene())?;
    // SAFETY: reading a property of the scene's traits on the main thread: `WINDOW` holds the window on that thread only.
    match unsafe { scene.traitCollection().userInterfaceStyle() } {
        UIUserInterfaceStyle::Dark => Some(true),
        UIUserInterfaceStyle::Light => Some(false),
        _ => None,
    }
}

/// `crate::set_dark`.
pub(crate) fn set_dark(dark: bool) -> bool {
    let style = if dark { UIUserInterfaceStyle::Dark } else { UIUserInterfaceStyle::Light };
    WINDOW.with_borrow(|window| window.as_ref().map(|window| window.setOverrideUserInterfaceStyle(style))).is_some()
}

/// `crate::open_from_app` (self-test only).
#[cfg(feature = "selftest")]
pub(crate) fn open_from_app(link: &str) -> bool {
    let Some(main_thread) = MainThreadMarker::new() else { return false };
    let Some(url) = NSURL::URLWithString(&NSString::from_str(link)) else { return false };
    let options = objc2_foundation::NSDictionary::new();
    // SAFETY: an empty options dictionary of the declared key and value types, and no completion handler.
    unsafe { UIApplication::sharedApplication(main_thread).openURL_options_completionHandler(&url, &options, None) };
    true
}

pub(crate) fn install() -> Installed {
    if MainThreadMarker::new().is_none() {
        return Installed::NotMainThread;
    }
    // UIKit looks the class up by its name, so it must be registered before it does.
    let _ = SceneDelegate::class();
    Installed::Watching
}

#[link(name = "SafariServices", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    /// Safari's page inside an app (`SFSafariViewController`, iOS 9), as far as this module uses it.
    // SAFETY: the class and its superclasses are the ones Apple's SafariServices declares; it is a view controller, so
    // it belongs to the main thread.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SFSafariViewController"]
    struct SafariPage;
);

/// `SFSafariViewControllerDismissButtonStyleCancel`: leaving the page ends what the app opened it for.
const DISMISS_BUTTON_CANCEL: isize = 2;

thread_local! {
    /// The page shown last, on the main thread; no other thread ever has one.
    static PAGE: RefCell<Option<Retained<SafariPage>>> = const { RefCell::new(None) };
}

pub(crate) fn open_page(url: &str) -> bool {
    let Some(main_thread) = MainThreadMarker::new() else { return false };
    // `initWithURL:` raises an exception for any other scheme.
    if !url.starts_with("https://") {
        return false;
    }
    let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else { return false };
    let Some(window) = WINDOW.with_borrow(|window| window.as_ref().and_then(|window| window.rootViewController())) else { return false };
    close_page();
    // SAFETY: the declared initialiser, with a URL whose scheme it accepts.
    let page: Retained<SafariPage> = unsafe { msg_send![SafariPage::alloc(main_thread), initWithURL: &*url] };
    // SAFETY: a declared property (iOS 11), an NSInteger enumeration with this value.
    let () = unsafe { msg_send![&page, setDismissButtonStyle: DISMISS_BUTTON_CANCEL] };
    // Over the app, not in its place: iOS takes a covered window's view off the screen, and the app would draw no more
    // frames, in which it looks whether the sign-in is over.
    page.setModalPresentationStyle(UIModalPresentationStyle::OverFullScreen);
    window.presentViewController_animated_completion(&page, true, None);
    PAGE.set(Some(page));
    page_is_open()
}

pub(crate) fn page_is_open() -> bool {
    PAGE.with_borrow(|page| page.as_ref().is_some_and(|page| page.presentingViewController().is_some()))
}

pub(crate) fn close_page() {
    if let Some(page) = PAGE.take()
        && let Some(under) = page.presentingViewController()
    {
        under.dismissViewControllerAnimated_completion(true, None);
    }
}
