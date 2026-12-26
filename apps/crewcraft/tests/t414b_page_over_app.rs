//! T414b: on an iPhone an organization's sign-in page opens over the app, so iOS keeps the app running while the person
//! signs in. Tested here: `PhoneApp` opens the page that was asked for, takes it away when the app no longer waits for
//! it, and stops the app's wait when the person has left the page or it could not be shown. Safari's own view is
//! checked on the simulator (docs/MOBILE.md).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crewcraft::ios::{PageRequest, Pages, PhoneApp, Screen};
use eframe::egui::{self, RawInput};

const PAGE: &str = "https://id.example.org/authorize?state=1";

thread_local! {
    /// The phone: the pages it was asked to show, whether one is on the screen, and whether it can show any.
    static ASKED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static ON_SCREEN: Cell<bool> = const { Cell::new(false) };
    static ABLE: Cell<bool> = const { Cell::new(true) };
    static CLOSED: Cell<usize> = const { Cell::new(0) };
}

/// The app: whether it waits for the browser, and how often it was told to stop.
#[derive(Default)]
struct App {
    waiting: Cell<bool>,
    cancelled: usize,
}

impl eframe::App for App {
    fn ui(&mut self, _ui: &mut egui::Ui, _frame: &mut eframe::Frame) {}
}

const PAGES: Pages<App> = Pages {
    open: |url| {
        ASKED.with_borrow_mut(|asked| asked.push(url.to_owned()));
        ON_SCREEN.set(ABLE.get());
        ABLE.get()
    },
    is_open: || ON_SCREEN.get(),
    close: || {
        ON_SCREEN.set(false);
        CLOSED.set(CLOSED.get() + 1);
    },
    waiting: |app| app.waiting.get(),
    cancel: |app| {
        app.cancelled += 1;
        app.waiting.set(false);
    },
};

fn no_window() -> Option<Screen> {
    None
}

struct Phone {
    app: PhoneApp<App>,
    request: PageRequest,
    ctx: egui::Context,
    /// How often egui was asked for another frame.
    frames: Arc<AtomicUsize>,
}

impl Phone {
    fn new() -> Self {
        let (request, ctx, frames) = (PageRequest::default(), egui::Context::default(), Arc::new(AtomicUsize::new(0)));
        let counter = frames.clone();
        ctx.set_request_repaint_callback(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let app = PhoneApp::with_reader(App::default(), false, no_window).with_pages(request.clone(), PAGES);
        let mut phone = Self { app, request, ctx, frames };
        // egui draws its first frames twice; let it settle.
        for _ in 0..3 {
            phone.frame();
        }
        phone
    }

    /// One frame. Whether the app asked for another one by itself.
    fn frame(&mut self) -> bool {
        let before = self.frames.load(Ordering::SeqCst);
        let ctx = self.ctx.clone();
        ctx.run_ui(RawInput::default(), |ui| self.app.turn_page(ui.ctx())).textures_delta.clear();
        self.frames.load(Ordering::SeqCst) > before
    }

    fn waiting(&mut self, waiting: bool) {
        self.app.inner().waiting.set(waiting);
    }

    fn cancelled(&self) -> usize {
        self.app.inner().cancelled
    }
}

fn asked() -> Vec<String> {
    ASKED.with_borrow(Clone::clone)
}

#[test]
fn the_page_stays_while_the_app_waits_and_goes_when_the_sign_in_is_over() {
    let mut phone = Phone::new();
    assert!(!phone.frame(), "an idle window sleeps");
    // The controller's thread asks, never the window's.
    let request = phone.request.clone();
    thread::spawn(move || request.ask(PAGE)).join().unwrap();
    // The app says that it waits just after it asked, so a frame may come in between.
    assert!(phone.frame());
    assert!(ON_SCREEN.get(), "the page stays until the app has said that it waits");
    phone.waiting(true);
    for _ in 0..3 {
        assert!(phone.frame(), "the app keeps looking at the page");
    }
    assert_eq!(asked(), [PAGE], "a page is opened once");
    assert!(ON_SCREEN.get());

    phone.waiting(false);
    phone.frame();
    assert!(!ON_SCREEN.get(), "the page goes when the app no longer waits");
    phone.frame();
    assert_eq!((CLOSED.get(), phone.cancelled()), (1, 0));
    assert!(!phone.frame(), "and the window sleeps again");

    // The next sign-in opens its own page.
    phone.request.ask("https://id.example.org/authorize?state=2");
    phone.frame();
    assert_eq!(asked().len(), 2);
}

#[test]
fn leaving_the_page_ends_the_wait() {
    let mut phone = Phone::new();
    phone.request.ask(PAGE);
    phone.waiting(true);
    phone.frame();
    assert_eq!(phone.cancelled(), 0);
    ON_SCREEN.set(false);
    phone.frame();
    phone.frame();
    assert_eq!((phone.cancelled(), CLOSED.get()), (1, 0), "the app stops waiting, once");
}

#[test]
fn a_page_that_cannot_be_shown_ends_the_wait() {
    let mut phone = Phone::new();
    ABLE.set(false);
    phone.request.ask(PAGE);
    phone.frame();
    assert_eq!(phone.cancelled(), 0, "the app does not wait yet");
    phone.waiting(true);
    phone.frame();
    assert_eq!(phone.cancelled(), 1);
}

#[test]
fn a_page_nobody_waits_for_stays_until_the_person_leaves_it() {
    let mut phone = Phone::new();
    phone.request.ask("https://example.org/get-the-app");
    for _ in 0..3 {
        assert!(phone.frame());
    }
    assert!(ON_SCREEN.get());
    ON_SCREEN.set(false);
    phone.frame();
    assert!(!phone.frame());
    assert_eq!((phone.cancelled(), CLOSED.get()), (0, 0));
}

#[test]
fn there_is_no_page_over_the_app_off_ios() {
    assert!(!crewcraft_ios_links::open_page(PAGE));
    assert!(!crewcraft_ios_links::page_is_open());
}
