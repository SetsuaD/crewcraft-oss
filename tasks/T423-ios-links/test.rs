//! T423: a `crewcraft://` link opens the iOS app with the link filled in. The scene delegate runs only on an iPhone or the
//! simulator; what it feeds is tested here: the link inbox (only the newest `crewcraft` link, never an endless one,
//! and a wake-up for the window), and `PhoneApp` handing a waiting link to the app before its next frame, both for the
//! link that started the app and for one opened while it runs.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crewcraft::app::opened_with_link;
use crewcraft::ios::{LinksSeen, PhoneApp, Screen};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_enroll::{EnrollmentCode, InvitationLink};
use crewcraft_ios_links::{Installed, LinkInbox, MAX_LINK_BYTES, acceptable, install};
use eframe::App as _;
use eframe::egui::{self, Pos2, RawInput, Rect, vec2};

fn link(byte: u8) -> String {
    InvitationLink::new("chat.example.org:7443", EnrollmentCode::from_bytes([byte; 20]), RootFingerprint::from_der(b"test root")).unwrap().to_string()
}

/// A fresh inbox for one test (the app's own is a process-wide static).
fn inbox() -> &'static LinkInbox {
    Box::leak(Box::new(LinkInbox::new()))
}

/// An app that remembers the links it was handed, and takes only invitation links, as `DesktopApp::open_link` does.
#[derive(Default)]
struct Opened {
    links: Vec<String>,
}

impl eframe::App for Opened {
    fn ui(&mut self, _ui: &mut egui::Ui, _frame: &mut eframe::Frame) {}
}

fn open(app: &mut Opened, text: &str) -> bool {
    app.links.push(text.to_owned());
    opened_with_link(text).is_some()
}

fn no_window() -> Option<Screen> {
    None
}

fn hook(app: &mut PhoneApp<Opened>, ctx: &egui::Context) {
    let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(393.0, 852.0))), ..Default::default() };
    app.raw_input_hook(ctx, &mut input);
}

#[test]
fn only_crewcraft_links_of_a_sane_length_are_kept() {
    let inbox = inbox();
    assert!(inbox.take().is_none());
    for other in ["https://chat.example.org/", "crewcraftx://enroll", "mailto:someone", "crewcraft", "", "enroll?code=1"] {
        assert!(!acceptable(other), "{other:?}");
        assert!(!inbox.offer(other), "{other:?}");
    }
    assert!(!inbox.is_waiting());
    // URL schemes have no case.
    assert!(inbox.offer("CrewCraft://enroll?server=chat.example.org:7443"));
    assert!(inbox.offer(&link(1)));
    assert_eq!(inbox.take().unwrap().as_str(), link(1), "only the newest link is kept");
    assert!(inbox.take().is_none(), "a link is taken once");

    let longest = format!("crewcraft://enroll?pad={}", "a".repeat(MAX_LINK_BYTES - "crewcraft://enroll?pad=".len()));
    assert_eq!(longest.len(), MAX_LINK_BYTES);
    assert!(inbox.offer(&longest));
    assert!(!inbox.offer(&format!("{longest}a")), "one byte more is refused");
    assert_eq!(inbox.take().unwrap().len(), MAX_LINK_BYTES, "and does not replace the waiting link");
}

#[test]
fn a_link_wakes_the_window() {
    let inbox = inbox();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    inbox.set_waker(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(wakes.load(Ordering::SeqCst), 0, "nothing waiting, no wake-up");
    inbox.offer(&link(2));
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert!(!inbox.offer("https://chat.example.org/"));
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "a refused link wakes nobody");

    // A link that came before the window could be woken (the launch link) wakes it as soon as it can be.
    let early = self::inbox();
    early.offer(&link(3));
    let woken = Arc::new(AtomicUsize::new(0));
    let counter = woken.clone();
    early.set_waker(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(woken.load(Ordering::SeqCst), 1);
}

#[test]
fn the_launch_link_reaches_the_app_before_its_first_frame() {
    let inbox = inbox();
    // The delegate fills the inbox while UIKit finishes launching, before the window exists.
    inbox.offer(&link(4));
    let ctx = egui::Context::default();
    let mut app = PhoneApp::with_reader(Opened::default(), false, no_window).with_links(inbox, open);
    hook(&mut app, &ctx);
    assert_eq!(app.inner().links, [link(4)]);
    assert_eq!(app.links_seen(), LinksSeen { invitations: 1, others: 0 });
    assert!(!inbox.is_waiting());
    hook(&mut app, &ctx);
    assert_eq!(app.inner().links.len(), 1, "a link is handed over once");
}

#[test]
fn a_link_opened_while_the_app_runs_asks_for_a_frame_and_is_taken() {
    let inbox = inbox();
    let ctx = egui::Context::default();
    let mut app = PhoneApp::with_reader(Opened::default(), false, no_window).with_links(inbox, open);
    // What eframe would do when egui asks for a frame: here, count.
    let frames = Arc::new(AtomicUsize::new(0));
    let counter = frames.clone();
    ctx.set_request_repaint_callback(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    hook(&mut app, &ctx);
    assert!(app.inner().links.is_empty());
    assert_eq!(frames.load(Ordering::SeqCst), 0, "an idle window sleeps");

    inbox.offer(&link(5));
    assert!(frames.load(Ordering::SeqCst) > 0, "the link asks for a frame");
    hook(&mut app, &ctx);
    assert_eq!(app.inner().links, [link(5)]);

    // Something with the app's scheme that is not an invitation link is handed over too; the app ignores it.
    inbox.offer("crewcraft://settings");
    hook(&mut app, &ctx);
    assert_eq!(app.links_seen(), LinksSeen { invitations: 1, others: 1 });
}

#[test]
fn without_links_the_phone_app_takes_nothing() {
    let inbox = crewcraft_ios_links::inbox();
    let ctx = egui::Context::default();
    let mut app = PhoneApp::with_reader(Opened::default(), false, no_window);
    inbox.offer(&link(6));
    hook(&mut app, &ctx);
    assert!(app.inner().links.is_empty(), "only with_links takes links");
    assert_eq!(inbox.take().unwrap().as_str(), link(6));
}

#[test]
fn there_is_nothing_to_install_off_ios() {
    assert_eq!(install(), Installed::Unsupported);
    assert!(std::ptr::eq(crewcraft_ios_links::inbox(), crewcraft_ios_links::inbox()), "one inbox for the app");
}
