//! What the window does when the server has a newer version of the app (task T413b, docs/REQUIREMENTS.md 2.21).
//!
//! Owns: the full-screen gate, which takes the chat's place while the server no longer accepts this version, and the
//! line above the chat when a newer version exists that nobody has to have yet. Called by `lib.rs`: `apply` with the
//! worker's `Update::AppVersion`, and `ui`. Calls nothing outside the window; its one action is `Action::GetApp`.
//!
//! The gate never interrupts a call: until the person leaves it, a line above the chat says what comes. What they had
//! typed and not sent stays in the window, and the gate offers to copy it, because installing the new version ends
//! this one. Signed out, the sign-in screen is shown as always: signing in is how the app learns that the server
//! accepts it again.

use egui::{RichText, Ui};

use crate::{Action, Screen, Window, live_label, screen_heading};

/// A newer version of the app than the one that is running, as the server says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewerApp {
    /// The version that is running.
    pub current: String,
    pub newest: String,
    /// The server no longer accepts the version that is running.
    pub required: bool,
    /// Where to get the newest version, or empty when the server names no place.
    pub link: String,
}

/// The window's part of it.
#[derive(Default)]
pub(crate) struct AppUpdate {
    newer: Option<NewerApp>,
    /// The person asked for the page and it was not reported to have failed.
    opened: bool,
    /// The text that was not sent is on the clipboard.
    copied: bool,
    /// The newest version the person put off with Later.
    later: Option<String>,
}

impl AppUpdate {
    /// The page could not be opened: do not go on saying that it was.
    pub(crate) fn failed(&mut self) {
        self.opened = false;
    }
}

impl Window {
    /// The server's answer about this app's version.
    pub(crate) fn newer_app(&mut self, newer: Option<NewerApp>) {
        if self.app_update.newer != newer {
            self.app_update.opened = false;
            self.app_update.copied = false;
            self.app_update.newer = newer;
        }
    }

    /// Whether the window shows that the app must be updated in place of the chat.
    /// Not in the middle of a call or of a voice message.
    pub fn must_update(&self) -> bool {
        let busy = self.in_call.is_some() || self.recording();
        self.screen() == Screen::Chat && !busy && self.app_update.newer.as_ref().is_some_and(|newer| newer.required)
    }

    /// The version to update to, while there is a newer one.
    pub fn newer_version(&self) -> Option<&str> {
        self.app_update.newer.as_ref().map(|newer| newer.newest.as_str())
    }

    /// Open the page to get the newer version, when the server names one.
    pub fn update_app(&mut self) {
        if let Some(link) = self.app_update.newer.as_ref().map(|newer| newer.link.clone()).filter(|link| !link.is_empty()) {
            self.get_app(link);
        }
    }

    /// The gate, in place of the chat.
    pub(crate) fn must_update_ui(&mut self, ui: &mut Ui) {
        let Some(newer) = self.app_update.newer.clone() else { return };
        screen_heading(ui, "Update CrewCraft");
        ui.label(format!("This is version {}, and your server no longer accepts it. Install version {} to go on.", newer.current, newer.newest));
        if newer.link.is_empty() {
            ui.label("Ask your administrator for the new version.");
        } else if ui.button("Update").clicked() {
            self.get_app(newer.link);
        }
        if self.app_update.opened {
            live_label(
                ui,
                "crewcraft-update-opened",
                RichText::new("The page to get it opens in your browser. Install it, then start CrewCraft again."),
            );
        }
        let unsent = self.unsent_text();
        if !unsent.is_empty() {
            ui.separator();
            ui.label("You typed something that was not sent. Copy it before you update.");
            if ui.button("Copy unsent text").clicked() {
                ui.ctx().copy_text(unsent);
                self.app_update.copied = true;
            }
            if self.app_update.copied {
                live_label(ui, "crewcraft-update-copied", RichText::new("Copied."));
            }
        }
    }

    /// Whether `newer_app_ui` has something to show.
    pub(crate) fn tells_of_newer_app(&self) -> bool {
        self.app_update.newer.as_ref().is_some_and(|newer| newer.required || self.app_update.later.as_ref() != Some(&newer.newest))
    }

    /// The line above the chat: a newer version exists, or the gate waits for the end of a call.
    pub(crate) fn newer_app_ui(&mut self, ui: &mut Ui) {
        let Some(newer) = self.app_update.newer.clone() else { return };
        ui.horizontal_wrapped(|ui| {
            if newer.required {
                live_label(ui, "crewcraft-newer-app", RichText::new("CrewCraft must be updated. You can finish your call first."));
                return;
            }
            live_label(
                ui,
                "crewcraft-newer-app",
                RichText::new(format!("CrewCraft {} is available. This is version {}.", newer.newest, newer.current)),
            );
            if !newer.link.is_empty() && ui.button("Update").clicked() {
                self.get_app(newer.link);
            }
            if ui.button("Later").clicked() {
                self.app_update.later = Some(newer.newest);
            }
        });
    }

    fn get_app(&mut self, link: String) {
        self.app_update.opened = true;
        self.notice = None;
        self.actions.push(Action::GetApp { link });
    }

    /// Everything the person typed and did not send, room by room.
    fn unsent_text(&self) -> String {
        let mut texts: Vec<_> = self.composer.unsent().into_iter().map(|(_, text)| text).collect();
        if self.editing.is_some() && !self.draft.trim().is_empty() {
            texts.push(&self.draft);
        }
        if !self.thread_draft.trim().is_empty() {
            texts.push(&self.thread_draft);
        }
        if let Some(edit) = self.thread_edit.as_ref().filter(|edit| !edit.waiting.trim().is_empty()) {
            texts.push(&edit.waiting);
        }
        texts.join("\n\n")
    }
}
