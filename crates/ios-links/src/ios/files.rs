//! Photos and files on an iPhone (task T429): the system's own pickers, and its sheet to keep or share a file.
//!
//! Both pickers run in a process of the system's own and give the app copies of what the person picks and nothing else,
//! so the app never asks to see the photo library. Everything here is on the main thread, except that iOS hands over a
//! photo's file on a thread of its own (`Copies`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, extern_class, extern_protocol, msg_send};
use objc2_foundation::{NSArray, NSError, NSItemProvider, NSString, NSURL};
use objc2_ui_kit::{UIActivityViewController, UIDocumentPickerDelegate, UIDocumentPickerViewController, UIResponder, UIViewController};

use crate::FileNews;

#[link(name = "PhotosUI", kind = "framework")]
unsafe extern "C" {}

#[link(name = "UniformTypeIdentifiers", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    /// What the photo picker offers (`PHPickerConfiguration`, iOS 14), as far as this module uses it.
    // SAFETY: the class and its superclass are the ones Apple's PhotosUI declares.
    #[unsafe(super(NSObject))]
    #[name = "PHPickerConfiguration"]
    struct PhotoChoice;
);

extern_class!(
    /// The photo picker (`PHPickerViewController`, iOS 14).
    // SAFETY: the class and its superclasses are the ones Apple's PhotosUI declares; it is a view controller, so it
    // belongs to the main thread.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PHPickerViewController"]
    struct PhotoPicker;
);

extern_class!(
    /// A kind of file (`UTType`, iOS 14).
    // SAFETY: the class and its superclass are the ones Apple's UniformTypeIdentifiers declares.
    #[unsafe(super(NSObject))]
    #[name = "UTType"]
    struct FileKind;
);

extern_protocol!(
    /// How the photo picker reports back (iOS 14). It ignores a delegate whose class does not declare the protocol.
    ///
    /// # Safety
    ///
    /// The one method is the one Apple's PhotosUI declares, called on the main thread.
    #[expect(clippy::missing_safety_doc, reason = "the section is there; clippy does not see documentation inside this macro")]
    #[name = "PHPickerViewControllerDelegate"]
    unsafe trait PhotoPickerDelegate: NSObjectProtocol + MainThreadOnly {
        #[unsafe(method(picker:didFinishPicking:))]
        fn picked(&self, picker: &UIViewController, results: &NSArray<NSObject>);
    }
);

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class has no instance variables and no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CrewCraftFilesDelegate"]
    struct FilesDelegate;

    unsafe impl NSObjectProtocol for FilesDelegate {}

    unsafe impl PhotoPickerDelegate for FilesDelegate {
        #[unsafe(method(picker:didFinishPicking:))]
        fn picked(&self, picker: &UIViewController, results: &NSArray<NSObject>) {
            // The photo picker stays until the app takes it away; the document picker leaves by itself.
            picker.dismissViewControllerAnimated_completion(true, None);
            with_picker(|copies, most| {
                copies.expect(results.len().min(most), results.len().saturating_sub(most));
                for (nth, result) in results.iter().take(most).enumerate() {
                    // SAFETY: each result is a `PHPickerResult`, and this is its declared property.
                    let provider: Retained<NSItemProvider> = unsafe { msg_send![&*result, itemProvider] };
                    load(&provider, copies.clone(), nth);
                }
            });
        }
    }

    unsafe impl UIDocumentPickerDelegate for FilesDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn picked_documents(&self, _picker: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            with_picker(|copies, most| {
                copies.expect(urls.len().min(most), urls.len().saturating_sub(most));
                for (nth, url) in urls.iter().take(most).enumerate() {
                    copies.take(nth, &url);
                }
            });
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn cancelled(&self, _picker: &UIDocumentPickerViewController) {
            with_picker(|copies, _| copies.expect(0, 0));
        }
    }
);

/// The copies of what was picked, which arrive one by one.
struct Copies {
    into: PathBuf,
    state: Mutex<Arrived>,
}

#[derive(Default)]
struct Arrived {
    /// How many are still to come; `None` while the person has not decided.
    left: Option<usize>,
    /// Each with its place in the order they were picked.
    files: Vec<(usize, PathBuf)>,
    missed: usize,
    over: usize,
}

impl Copies {
    fn state(&self) -> std::sync::MutexGuard<'_, Arrived> {
        crate::lock(&self.state)
    }

    /// The person is done: `files` will come, and `over` more were picked than fit.
    fn expect(&self, files: usize, over: usize) {
        let mut state = self.state();
        state.left = Some(files);
        state.over = over;
    }

    /// Move the file at `url`, the `nth` picked, into a folder of its own, under the name it has. It is a copy made for
    /// this app, which iOS deletes when the caller returns.
    fn take(&self, nth: usize, url: &NSURL) {
        let moved = url.path().and_then(|path| {
            let from = PathBuf::from(path.to_string());
            let folder = self.into.join(nth.to_string());
            let to = folder.join(from.file_name()?);
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::rename(&from, &to).or_else(|_| std::fs::copy(&from, &to).map(|_| ())).ok()?;
            Some(to)
        });
        self.came(nth, moved);
    }

    fn came(&self, nth: usize, file: Option<PathBuf>) {
        let mut state = self.state();
        state.left = state.left.map(|left| left.saturating_sub(1));
        match file {
            Some(file) => state.files.push((nth, file)),
            None => state.missed += 1,
        }
    }

    /// Everything that was picked, once all of it is there.
    fn news(&self) -> Option<FileNews> {
        let mut state = self.state();
        if state.left != Some(0) {
            return None;
        }
        state.files.sort();
        let files = state.files.drain(..).map(|(_, file)| file).collect();
        Some(FileNews::Picked { files, missed: state.missed, over: state.over })
    }

    fn undecided(&self) -> bool {
        self.state().left.is_none()
    }
}

/// Ask iOS for the photo's or video's file. A photo comes as JPEG where the phone keeps it in Apple's own format, which
/// few other devices show (`PHPickerConfigurationAssetRepresentationModeCompatible`).
fn load(provider: &NSItemProvider, copies: Arc<Copies>, nth: usize) {
    let kinds = ["public.movie", "public.jpeg", "public.image"];
    let Some(kind) = kinds.map(NSString::from_str).into_iter().find(|kind| provider.hasItemConformingToTypeIdentifier(kind)) else {
        return copies.came(nth, None);
    };
    let done = RcBlock::new(move |url: *mut NSURL, _error: *mut NSError| {
        // SAFETY: iOS passes a URL that is valid during this call, or null when there is no file.
        match unsafe { url.as_ref() } {
            Some(url) => copies.take(nth, url),
            None => copies.came(nth, None),
        }
    });
    // SAFETY: the block may be called on any thread: it holds only the shared `Copies`, which is `Send` and `Sync`.
    let _progress = unsafe { provider.loadFileRepresentationForTypeIdentifier_completionHandler(&kind, &done) };
}

/// What is on the screen over the app.
struct Shown {
    controller: Retained<UIViewController>,
    /// The picker's copies and the most of them wanted; `None` for the sheet that shares a file.
    picking: Option<(Arc<Copies>, usize)>,
    /// The pickers do not keep their delegate alive.
    _delegate: Option<Retained<FilesDelegate>>,
    /// Whether it has been on the screen: iOS may put it there a moment after it was asked to.
    seen: bool,
    /// Since when it is not on the screen.
    away: Option<Instant>,
}

/// How long a picker or a sheet is gone before the app stops waiting for word from it. A picker that was swiped away
/// does not always say so, and one that was used may leave the screen a moment before it reports.
const GONE: Duration = Duration::from_millis(1500);

/// How long iOS may take to show one.
const LATE: Duration = Duration::from_secs(5);

thread_local! {
    /// On the main thread; no other thread ever has one.
    static SHOWN: std::cell::RefCell<Option<Shown>> = const { std::cell::RefCell::new(None) };
}

/// Run `then` with the open picker's copies. Not while `SHOWN` is borrowed: iOS may call the delegate again from it.
fn with_picker(then: impl FnOnce(&Arc<Copies>, usize)) {
    let picking = SHOWN.with_borrow(|shown| shown.as_ref().and_then(|shown| shown.picking.clone()));
    if let Some((copies, most)) = picking {
        then(&copies, most);
    }
}

/// Show `controller` over the app. False when there is no window yet, or something else is shown over it.
fn show(controller: Retained<UIViewController>, picking: Option<(Arc<Copies>, usize)>, delegate: Option<Retained<FilesDelegate>>) -> bool {
    let Some(root) = super::WINDOW.with_borrow(|window| window.as_ref().and_then(|window| window.rootViewController())) else { return false };
    if root.presentedViewController().is_some() {
        return false;
    }
    SHOWN.set(Some(Shown { controller: controller.clone(), picking, _delegate: delegate, seen: false, away: None }));
    root.presentViewController_animated_completion(&controller, true, None);
    true
}

pub(crate) fn pick(photos: bool, most: usize, into: &Path) -> bool {
    let Some(main_thread) = MainThreadMarker::new() else { return false };
    // SAFETY: NSObject's `init`, on a class without instance variables.
    let delegate: Retained<FilesDelegate> = unsafe { msg_send![FilesDelegate::alloc(main_thread), init] };
    let copies = Arc::new(Copies { into: into.to_owned(), state: Mutex::default() });
    let controller = if photos { photo_picker(main_thread, most, &delegate) } else { file_picker(main_thread, most, &delegate) };
    controller.is_some_and(|controller| show(controller, Some((copies, most)), Some(delegate)))
}

/// `PHPickerConfigurationAssetRepresentationModeCompatible`.
const COMPATIBLE: isize = 2;

fn photo_picker(main_thread: MainThreadMarker, most: usize, delegate: &FilesDelegate) -> Option<Retained<UIViewController>> {
    let most = isize::try_from(most).ok()?;
    // SAFETY: the declared initialiser, properties (both NSInteger) and initialiser, in that order.
    let picker: Retained<PhotoPicker> = unsafe {
        let choice: Retained<PhotoChoice> = msg_send![PhotoChoice::class(), new];
        let () = msg_send![&choice, setSelectionLimit: most];
        let () = msg_send![&choice, setPreferredAssetRepresentationMode: COMPATIBLE];
        msg_send![PhotoPicker::alloc(main_thread), initWithConfiguration: &*choice]
    };
    // SAFETY: the declared property; the delegate conforms to its protocol and is kept in `SHOWN` as long as the picker.
    let () = unsafe { msg_send![&picker, setDelegate: delegate] };
    Some(picker.into_super())
}

fn file_picker(main_thread: MainThreadMarker, most: usize, delegate: &FilesDelegate) -> Option<Retained<UIViewController>> {
    // Everything that is a file, and no folders.
    // SAFETY: the declared class method, which gives null for a type it does not know.
    let any: Option<Retained<FileKind>> = unsafe { msg_send![FileKind::class(), typeWithIdentifier: &*NSString::from_str("public.data")] };
    let kinds = NSArray::from_retained_slice(&[any?]);
    // SAFETY: the declared initialiser. As copies: the app gets files of its own instead of access to the originals.
    let picker: Retained<UIDocumentPickerViewController> =
        unsafe { msg_send![UIDocumentPickerViewController::alloc(main_thread), initForOpeningContentTypes: &*kinds, asCopy: true] };
    picker.setAllowsMultipleSelection(most > 1);
    picker.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    Some(picker.into_super())
}

pub(crate) fn share(path: &Path) -> bool {
    let (Some(main_thread), Some(path)) = (MainThreadMarker::new(), path.to_str()) else { return false };
    let file: Retained<AnyObject> = NSURL::fileURLWithPath(&NSString::from_str(path)).into();
    let items = NSArray::from_retained_slice(&[file]);
    // SAFETY: a file's URL is an item the sheet takes.
    let sheet =
        unsafe { UIActivityViewController::initWithActivityItems_applicationActivities(UIActivityViewController::alloc(main_thread), &items, None) };
    show(sheet.into_super(), None, None)
}

pub(crate) fn news() -> Option<FileNews> {
    MainThreadMarker::new()?;
    let news = SHOWN.with_borrow_mut(|shown| {
        let shown = shown.as_mut()?;
        if let Some(news) = shown.picking.as_ref().and_then(|(copies, _)| copies.news()) {
            return Some(news);
        }
        if shown.controller.presentingViewController().is_some() {
            (shown.seen, shown.away) = (true, None);
            return None;
        }
        let gone = shown.away.get_or_insert_with(Instant::now).elapsed() >= if shown.seen { GONE } else { LATE };
        match &shown.picking {
            _ if !gone => None,
            Some((copies, _)) => copies.undecided().then(|| FileNews::Picked { files: Vec::new(), missed: 0, over: 0 }),
            None => Some(FileNews::Shared),
        }
    });
    if news.is_some() {
        SHOWN.set(None);
    }
    news
}
