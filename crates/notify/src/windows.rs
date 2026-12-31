//! Notifications on Windows: toasts (T348).
//!
//! Owns: registering the app's name for its toasts, showing a toast for a key in place of the last one, taking one
//! down, and hearing that one was chosen. Called by `lib.rs` on its thread. Everything goes through the safe
//! wrappers of Microsoft's `windows` and `windows-registry` crates.
//!
//! An app without a package is known to the toast system by an application user model id. The id is registered for
//! the signed-in person (`HKCU\Software\Classes\AppUserModelId\<id>`, values `DisplayName` and `IconUri`), which is what puts
//! the app's name and icon on the toast; nothing else is written. A toast is heard only while the app runs, so the app takes its
//! toasts down as it closes, and at start takes down any an earlier run left.

use std::collections::HashMap;

use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier};
use windows::core::{HSTRING, IInspectable};

use crate::{App, Chosen, System, text};

/// The group every toast of the app is in; with its tag it names one toast.
const GROUP: &str = "rooms";

pub(crate) struct Toasts {
    id: HSTRING,
    notifier: ToastNotifier,
    chosen: Chosen,
    /// By key, the tag of its toast. A tag is short, as the system requires; a key need not be.
    tags: HashMap<String, u32>,
    last: u32,
    /// By key, the toast that is up, kept so that what listens for its being chosen lives as long as it shows.
    shown: HashMap<String, ToastNotification>,
    silent: bool,
}

fn said(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |error| format!("{what}: {error}")
}

impl Toasts {
    pub(crate) fn start(app: &App, chosen: Chosen) -> Result<Self, String> {
        let key = windows_registry::CURRENT_USER
            .create(format!(r"Software\Classes\AppUserModelId\{}", app.id))
            .map_err(|error| format!("the app's name for notifications could not be registered: {error}"))?;
        key.set_string("DisplayName", app.name.as_str())
            .map_err(|error| format!("the app's name for notifications could not be registered: {error}"))?;
        // The name stays without its picture when that cannot be said: a notification without one is still a notification.
        if let Some(icon) = &app.icon {
            let _ = key.set_string("IconUri", icon.to_string_lossy().as_ref());
        }
        let id = HSTRING::from(app.id.as_str());
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&id).map_err(said("Windows gave no notifier"))?;
        // Toasts left by an earlier run cannot be chosen any more (nothing listens for them): take them down.
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.ClearWithId(&id);
        }
        Ok(Self { id, notifier, chosen, tags: HashMap::new(), last: 0, shown: HashMap::new(), silent: false })
    }

    fn tag(&mut self, key: &str) -> HSTRING {
        let last = &mut self.last;
        let tag = *self.tags.entry(key.to_owned()).or_insert_with(|| {
            *last += 1;
            *last
        });
        HSTRING::from(tag.to_string())
    }
}

impl System for Toasts {
    fn silent(&mut self, on: bool) {
        self.silent = on;
    }

    fn show(&mut self, key: &str, title: &str, body: &str) -> Result<(), String> {
        let tag = self.tag(key);
        let failed = said("Windows did not show a notification");
        let xml = XmlDocument::new().map_err(&failed)?;
        xml.LoadXml(&HSTRING::from(text::toast_xml(title, body, self.silent))).map_err(&failed)?;
        let toast = ToastNotification::CreateToastNotification(&xml).map_err(&failed)?;
        // A toast with the same tag and group takes the place of the one that is up.
        toast.SetTag(&tag).map_err(&failed)?;
        toast.SetGroup(&HSTRING::from(GROUP)).map_err(&failed)?;
        let (chosen, told) = (self.chosen.clone(), key.to_owned());
        let heard = TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, _| {
            chosen(told.clone());
            Ok(())
        });
        toast.Activated(&heard).map_err(&failed)?;
        self.notifier.Show(&toast).map_err(&failed)?;
        self.shown.insert(key.to_owned(), toast);
        Ok(())
    }

    fn clear(&mut self, key: &str) {
        self.shown.remove(key);
        let Some(tag) = self.tags.get(key) else { return };
        let tag = HSTRING::from(tag.to_string());
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.RemoveGroupedTagWithId(&tag, &HSTRING::from(GROUP), &self.id);
        }
    }
}
