//! The app delegate that receives `crewcraft://` links on iOS (task T423), and a web page shown over the app (task
//! T414b). The crate's one `unsafe` module: declaring an Objective-C class, registering it with Foundation and UIKit,
//! and calling a class the Rust bindings do not have are unsafe code to the compiler.
//!
//! `install`, before winit starts UIKit, makes one `CrewCraftLinkDelegate` and asks the notification centre to call it
//! when the launch has finished. Then it reads the launch options for the link that started the app (if any) and
//! becomes the app's delegate, so UIKit calls its `application:openURL:options:` for every later link. UIKit keeps
//! neither the observer nor the delegate alive (both references are unretained), so the one delegate is kept for the
//! life of the process. If something else already is the app's delegate, it is left in place: links then arrive only
//! at launch, and the log says so.
//!
//! The page is `SFSafariViewController`: the person's sign-in happens in Safari's own process, which this app cannot
//! look into, and the app stays in front, so iOS keeps it running.

#![expect(unsafe_code, reason = "the app delegate class (task T423) and Safari's page, which has no Rust binding (task T414b)")]
// winit 0.30 runs the app without scenes (no UIApplicationSceneManifest), so links come through the app delegate's
// launch options and `application:openURL:options:`, which Apple marks deprecated in favour of the scene lifecycle.
#![expect(deprecated, reason = "winit 0.30 uses the app-delegate lifecycle, where these are how links arrive")]

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, extern_class, msg_send, sel};
use objc2_foundation::{NSDictionary, NSNotification, NSNotificationCenter, NSString, NSURL};
use objc2_ui_kit::{
    UIApplication, UIApplicationDelegate, UIApplicationDidFinishLaunchingNotification, UIApplicationLaunchOptionsURLKey,
    UIApplicationOpenURLOptionsKey, UIResponder, UIViewController,
};

use crate::Installed;

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class has no instance variables and no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CrewCraftLinkDelegate"]
    struct LinkDelegate;

    impl LinkDelegate {
        /// `UIApplicationDidFinishLaunchingNotification`: its user info is the launch options.
        #[unsafe(method(crewcraftDidFinishLaunching:))]
        fn did_finish_launching(&self, notification: &NSNotification) {
            if let Some(options) = notification.userInfo() {
                // SAFETY: a constant UIKit exports.
                let key: &AnyObject = unsafe { UIApplicationLaunchOptionsURLKey };
                if let Some(url) = options.objectForKey(key).and_then(|object| object.downcast::<NSURL>().ok()) {
                    deliver(&url, "launch");
                }
            }
            become_delegate(self);
        }
    }

    unsafe impl NSObjectProtocol for LinkDelegate {}

    unsafe impl UIApplicationDelegate for LinkDelegate {
        /// A link opened while the app is running (or once more for the link it was launched with).
        #[unsafe(method(application:openURL:options:))]
        fn open_url(
            &self,
            _application: &UIApplication,
            url: &NSURL,
            _options: &NSDictionary<UIApplicationOpenURLOptionsKey, AnyObject>,
        ) -> bool {
            deliver(url, "open");
            true
        }
    }
);

impl LinkDelegate {
    fn new(main_thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(());
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

/// Hand `url`'s text to the inbox. The link is a secret: only whether it was kept is logged, never the link.
fn deliver(url: &NSURL, how: &str) {
    let Some(text) = url.absoluteString() else { return };
    let text = zeroize::Zeroizing::new(text.to_string());
    let kept = crate::inbox().offer(&text);
    eprintln!("crewcraft links: {how} link {} ({} characters)", if kept { "received" } else { "ignored" }, text.len());
}

/// Become the app's delegate, unless something else already is.
fn become_delegate(delegate: &LinkDelegate) {
    let application = UIApplication::sharedApplication(delegate.mtm());
    // SAFETY: reading the delegate property.
    if unsafe { application.delegate() }.is_some() {
        eprintln!("crewcraft links: the app already has a delegate; links reach the app only when they start it");
        return;
    }
    // SAFETY: the delegate is kept for the life of the process (`install` never releases it), so the unretained
    // reference UIKit holds stays valid.
    unsafe { application.setDelegate(Some(ProtocolObject::from_ref(delegate))) };
}

/// `crate::open_from_app` (self-test only).
#[cfg(feature = "selftest")]
pub(crate) fn open_from_app(link: &str) -> bool {
    let Some(main_thread) = MainThreadMarker::new() else { return false };
    let Some(url) = NSURL::URLWithString(&NSString::from_str(link)) else { return false };
    let options = NSDictionary::new();
    // SAFETY: an empty options dictionary of the declared key and value types, and no completion handler.
    unsafe { UIApplication::sharedApplication(main_thread).openURL_options_completionHandler(&url, &options, None) };
    true
}

pub(crate) fn install() -> Installed {
    let Some(main_thread) = MainThreadMarker::new() else { return Installed::NotMainThread };
    let delegate = LinkDelegate::new(main_thread);
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: the selector names the method declared above with the signature the notification centre calls
    // (one `NSNotification`), and the observer is kept alive below for the life of the process.
    unsafe {
        center.addObserver_selector_name_object(
            &delegate,
            sel!(crewcraftDidFinishLaunching:),
            Some(UIApplicationDidFinishLaunchingNotification),
            None,
        );
    }
    // Kept for the life of the process: UIKit and the notification centre hold it unretained.
    std::mem::forget(delegate);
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
    let Some(window) = UIApplication::sharedApplication(main_thread).keyWindow().and_then(|window| window.rootViewController()) else {
        return false;
    };
    close_page();
    // SAFETY: the declared initialiser, with a URL whose scheme it accepts.
    let page: Retained<SafariPage> = unsafe { msg_send![SafariPage::alloc(main_thread), initWithURL: &*url] };
    // SAFETY: a declared property (iOS 11), an NSInteger enumeration with this value.
    let () = unsafe { msg_send![&page, setDismissButtonStyle: DISMISS_BUTTON_CANCEL] };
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
