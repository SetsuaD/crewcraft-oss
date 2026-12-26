//! The app's scene on iOS (tasks T423, T419): receives `crewcraft://` links, and puts the app's window on the screen.
//! The crate's one `unsafe` module: declaring an Objective-C class, calling it by hand and turning the window's
//! handle into a view are unsafe code to the compiler.
//!
//! iOS shows an app through a scene, and refuses to start an app built with the iOS 27 SDK that has none. The app's
//! `Info.plist` names `CrewCraftSceneDelegate` (`xtask/src/ios.rs`), and UIKit makes one when it connects the scene.
//! winit 0.30 knows nothing of scenes: its window belongs to none and stays invisible until `attach_window` gives it
//! the connected one. iOS may take the scene of an app in the background away and connect a new one later, so the
//! window is kept here and moves to each scene that connects.
//!
//! A link reaches the delegate in the connection's options when it starts the app, and through
//! `scene:openURLContexts:` when the app is running.

#![expect(unsafe_code, reason = "declaring the scene delegate class (task T423) and reading the window's handle (task T419)")]

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::NSSet;
use objc2_ui_kit::{
    UIApplication, UIOpenURLContext, UIResponder, UIScene, UISceneConnectionOptions, UISceneDelegate, UISceneSession, UIView, UIWindow,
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

    unsafe impl UIWindowSceneDelegate for SceneDelegate {}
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

/// `crate::open_from_app` (self-test only).
#[cfg(feature = "selftest")]
pub(crate) fn open_from_app(link: &str) -> bool {
    let Some(main_thread) = MainThreadMarker::new() else { return false };
    let Some(url) = objc2_foundation::NSURL::URLWithString(&objc2_foundation::NSString::from_str(link)) else { return false };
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
