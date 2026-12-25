//! System notifications for new messages (T348): the window decides, this shows.
//!
//! Owns: starting the system's notifications the first time one is wanted, handing over what the window asks
//! (`crewcraft_desktop_ui::Notification`), and reporting the rooms whose notification the person chose. Called by
//! `app::DesktopApp` each frame. Calls `crewcraft-notify` (the Linux notification service, Windows toasts).
//!
//! A system without notifications (a desktop with no notification service, macOS for now, a phone, where the
//! system's own push notifications do this) shows none, says why once on standard error, and the app works the same:
//! the room list and the tray still show what is unread.

use crewcraft_desktop_ui::Notification;
use crewcraft_notify::{App, Event, Notifier, Wake};

/// The application user model id Windows files the app's toasts under.
const WINDOWS_APP_ID: &str = "CrewCraft.Desktop";
/// The desktop entry and icon name the Linux packages install (`xtask/assets/crewcraft.desktop`).
const DESKTOP_ENTRY: &str = "crewcraft";

pub struct Notices {
    wake: Wake,
    slot: Slot,
}

enum Slot {
    NotStarted,
    Running(Notifier),
    Unavailable,
}

impl Notices {
    /// Nothing is asked of the system until the first notification is wanted.
    pub fn new(wake: Wake) -> Self {
        Self { wake, slot: Slot::NotStarted }
    }

    /// Show and take down what the window `asked`; the rooms whose notification the person chose since the last
    /// call, oldest first.
    pub fn run(&mut self, asked: Vec<Notification>) -> Vec<String> {
        let wanted = asked.iter().any(|ask| matches!(ask, Notification::Show { .. }));
        if wanted && matches!(self.slot, Slot::NotStarted) {
            self.slot = if cfg!(any(target_os = "android", target_os = "ios")) {
                Slot::Unavailable
            } else {
                let app = App { name: "CrewCraft".to_owned(), id: WINDOWS_APP_ID.to_owned(), desktop_entry: DESKTOP_ENTRY.to_owned() };
                Slot::Running(Notifier::start(app, self.wake.clone()))
            };
        }
        let Slot::Running(notifier) = &self.slot else {
            return Vec::new();
        };
        for ask in asked {
            match ask {
                Notification::Show { room, title, body } => notifier.show(&room, &title, &body),
                Notification::Clear { room } => notifier.clear(&room),
            }
        }
        let mut chosen = Vec::new();
        let mut gone = false;
        for event in notifier.poll() {
            match event {
                Event::Chosen(room) => chosen.push(room),
                Event::Unavailable(reason) => {
                    eprintln!("crewcraft: no notifications: {reason}");
                    gone = true;
                }
            }
        }
        if gone {
            self.slot = Slot::Unavailable;
        }
        chosen
    }
}
