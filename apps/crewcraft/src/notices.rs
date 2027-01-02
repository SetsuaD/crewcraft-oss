//! System notifications for new messages (T348): the window decides, this shows.
//!
//! Owns: starting the system's notifications the first time one is wanted, handing over what the window asks
//! (`crewcraft_desktop_ui::Notification`), reporting the rooms whose notification the person chose, and taking down
//! what is up when the app closes. Called by `app::DesktopApp` each frame. Calls `crewcraft-notify` (the Linux
//! notification service, Windows toasts).
//!
//! macOS and the phones have no notifications from here (the phones have the system's own push notifications), and
//! nothing is started there. Where the system should have them and does not (a Linux desktop with no notification
//! service), the reason is reported once, for the window's status line, and the app works the same: the room list
//! and the tray still show what is unread.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crewcraft_desktop_ui::Notification;
use crewcraft_notify::{App, Event, Notifier, Wake};

/// The application user model id Windows files the app's toasts under.
const WINDOWS_APP_ID: &str = "CrewCraft.Desktop";
/// The desktop entry and icon name the Linux packages install (`xtask/assets/crewcraft.desktop`).
const DESKTOP_ENTRY: &str = "crewcraft";
/// How long closing the app waits for its notifications to be taken down.
const CLOSING: Duration = Duration::from_secs(1);

/// The app's icon as a file in its data `folder`, for Windows, which reads the picture of a notification from a file. None when
/// it cannot be written.
fn icon_file(folder: &Path) -> Option<PathBuf> {
    let (path, icon) = (folder.join("notification-icon.png"), include_bytes!("../../../assets/icon/crewcraft.png"));
    if std::fs::read(&path).is_ok_and(|there| there == icon) || std::fs::write(&path, icon).is_ok() { Some(path) } else { None }
}

pub struct Notices {
    wake: Wake,
    slot: Slot,
    /// The rooms a notification is up for, to take down when the app closes.
    up: BTreeSet<String>,
}

enum Slot {
    NotStarted,
    Running(Notifier),
    Unavailable,
}

/// What `Notices::run` found.
#[derive(Default)]
pub struct Heard {
    /// The rooms whose notification the person chose since the last call, oldest first.
    pub chosen: Vec<String>,
    /// The system shows no notifications, and why. Reported once.
    pub unavailable: Option<String>,
}

impl Notices {
    /// Nothing is asked of the system until the first notification is wanted.
    pub fn new(wake: Wake) -> Self {
        Self { wake, slot: Slot::NotStarted, up: BTreeSet::new() }
    }

    /// Show, with no sound when `silent`, and take down what the window `asked`, and report what the system said since the
    /// last call.
    pub fn run(&mut self, asked: Vec<Notification>, silent: bool) -> Heard {
        let wanted = asked.iter().any(|ask| matches!(ask, Notification::Show { .. }));
        if wanted && matches!(self.slot, Slot::NotStarted) {
            self.slot = if cfg!(any(target_os = "android", target_os = "ios", target_os = "macos")) {
                Slot::Unavailable
            } else {
                let icon = if cfg!(windows) { crate::app::data_dir().and_then(|folder| icon_file(&folder)) } else { None };
                let app = App { name: "CrewCraft".to_owned(), id: WINDOWS_APP_ID.to_owned(), icon, desktop_entry: DESKTOP_ENTRY.to_owned() };
                Slot::Running(Notifier::start(app, self.wake.clone()))
            };
        }
        let Slot::Running(notifier) = &self.slot else {
            return Heard::default();
        };
        if wanted {
            notifier.silent(silent);
        }
        for ask in asked {
            match ask {
                Notification::Show { room, title, body } => {
                    notifier.show(&room, &title, &body);
                    self.up.insert(room);
                }
                Notification::Clear { room } => {
                    notifier.clear(&room);
                    self.up.remove(&room);
                }
            }
        }
        let mut heard = Heard::default();
        for event in notifier.poll() {
            match event {
                Event::Chosen(room) => heard.chosen.push(room),
                // Said once by the notifier. It stays: a service that was away for one notification shows the next.
                Event::Unavailable(reason) => heard.unavailable = Some(reason),
            }
        }
        heard
    }
}

impl Drop for Notices {
    /// The app is closing: a notification nobody listens for any more would open nothing, so each goes.
    fn drop(&mut self) {
        if let Slot::Running(notifier) = &self.slot {
            for room in &self.up {
                notifier.clear(room);
            }
            if !self.up.is_empty() {
                notifier.settle(CLOSING);
            }
        }
    }
}
