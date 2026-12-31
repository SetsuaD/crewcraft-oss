//! What the window does when the server has a newer version of the app (tasks T413b, T599; docs/REQUIREMENTS.md 2.21).
//!
//! Owns: the full-screen gate, which takes the chat's place while the server no longer accepts this version, and the
//! line above the chat when a newer version exists that nobody has to have yet. Called by `lib.rs`: `apply` with the
//! worker's `Update::AppVersion` and `Update::AppPackage`, and `ui`. Calls nothing outside the window; its actions are
//! `Action::GetApp`, for a version the person gets from a web page, and `Action::InstallApp`, for one the app got itself.
//! While it still gets it, there is nothing to do and no line says so.
//!
//! The gate never interrupts a call, or files on their way: until they are over, a line above the chat says what comes. What
//! they had typed and not sent stays in the window, and the gate offers to copy it, because installing the new version ends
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

/// What the app has of the newer version, when it can install it itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPackage {
    /// It is on its way, this many percent of it.
    Coming(u8),
    Ready,
}

/// The window's part of it.
#[derive(Default)]
pub(crate) struct AppUpdate {
    newer: Option<NewerApp>,
    package: Option<AppPackage>,
    /// The person asked for the package to be installed, and nothing came of it yet.
    installing: bool,
    /// Why the app that started still is the older one, until the person signed in and can read it.
    pub(crate) not_updated: Option<String>,
    /// They were told what they lose by it.
    warned: bool,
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
        self.installing = false;
    }
}

impl Window {
    /// The server's answer about this app's version.
    pub(crate) fn newer_app(&mut self, newer: Option<NewerApp>) {
        let version = |newer: &Option<NewerApp>| newer.as_ref().map(|newer| newer.newest.clone());
        if version(&self.app_update.newer) != version(&newer) {
            (self.app_update.package, self.app_update.installing, self.app_update.warned) = (None, false, false);
        }
        if self.app_update.newer != newer {
            self.app_update.opened = false;
            self.app_update.copied = false;
            self.app_update.newer = newer;
        }
    }

    /// What there is of that version on this computer.
    pub(crate) fn app_package(&mut self, package: Option<AppPackage>) {
        self.app_update.package = package;
        self.app_update.installing = false;
    }

    /// Whether the window shows that the app must be updated in place of the chat.
    /// Not in the middle of a call or of a voice message, nor while files are sent or saved.
    pub fn must_update(&self) -> bool {
        self.screen() == Screen::Chat && !self.busy() && self.app_update.newer.as_ref().is_some_and(|newer| newer.required)
    }

    fn talks(&self) -> bool {
        self.in_call.is_some() || self.recording()
    }

    fn busy(&self) -> bool {
        self.talks() || !self.transfers.is_empty()
    }

    fn package_comes(&self) -> bool {
        matches!(self.app_update.package, Some(AppPackage::Coming(_)))
    }

    /// The version to update to, while there is a newer one to get or to install.
    pub fn newer_version(&self) -> Option<&str> {
        self.app_update.newer.as_ref().filter(|_| !self.package_comes()).map(|newer| newer.newest.as_str())
    }

    /// Install the newer version if it is ready, or open the page to get it, when the server names one.
    pub fn update_app(&mut self) {
        if self.app_update.package.is_some() {
            return self.install_app();
        }
        if let Some(link) = self.app_update.newer.as_ref().map(|newer| newer.link.clone()).filter(|link| !link.is_empty()) {
            self.get_app(link);
        }
    }

    /// The gate, in place of the chat.
    pub(crate) fn must_update_ui(&mut self, ui: &mut Ui) {
        let Some(newer) = self.app_update.newer.clone() else { return };
        screen_heading(ui, "Update CrewCraft");
        ui.label(format!("This is version {}, and your server no longer accepts it. Install version {} to go on.", newer.current, newer.newest));
        if let Some(package) = self.app_update.package {
            match package {
                AppPackage::Coming(percent) => {
                    ui.label(format!("It is on its way from your server: {percent}%."));
                }
                AppPackage::Ready => self.install_ui(ui),
            }
        } else if newer.link.is_empty() {
            ui.label("Ask your administrator for the new version.");
        } else if ui.button("Update").clicked() {
            self.get_app(newer.link);
        }
        if self.app_update.opened {
            live_label(ui, "crewcraft-update-opened", RichText::new("The page to get it opens. Install it, then start CrewCraft again."));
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
        let put_off = |newer: &NewerApp| self.package_comes() || self.app_update.later.as_ref() == Some(&newer.newest);
        self.app_update.newer.as_ref().is_some_and(|newer| newer.required || !put_off(newer))
    }

    /// The line above the chat: a newer version exists, or the gate waits for the end of a call or of files.
    pub(crate) fn newer_app_ui(&mut self, ui: &mut Ui) {
        let Some(newer) = self.app_update.newer.clone() else { return };
        ui.horizontal_wrapped(|ui| {
            if newer.required {
                let first = if self.talks() { "You can finish your call first." } else { "Your files get through first." };
                live_label(ui, "crewcraft-newer-app", RichText::new(format!("CrewCraft must be updated. {first}")));
                return;
            }
            let ready = self.app_update.package == Some(AppPackage::Ready);
            let what = if ready { "is ready" } else { "is available" };
            live_label(ui, "crewcraft-newer-app", RichText::new(format!("CrewCraft {} {what}. This is version {}.", newer.newest, newer.current)));
            if ready {
                self.install_ui(ui);
            } else if !newer.link.is_empty() && ui.button("Update").clicked() {
                self.get_app(newer.link);
            }
            if !self.app_update.installing && ui.button("Later").clicked() {
                self.app_update.later = Some(newer.newest);
            }
        });
        if self.app_update.warned && !self.app_update.installing {
            let warning = "What you wrote in a thread or changed in a message was not sent, and is lost if you go on.";
            live_label(ui, "crewcraft-update-loses", RichText::new(warning));
            if ui.button("Copy it").clicked() {
                ui.ctx().copy_text(self.text_of_no_room().join("\n\n"));
            }
        }
    }

    /// The button that installs the version that is ready, or what is to be waited for.
    fn install_ui(&mut self, ui: &mut Ui) {
        if self.app_update.installing {
            live_label(ui, "crewcraft-update-installs", RichText::new("CrewCraft closes, is updated and starts again."));
        } else if self.busy() {
            ui.label("You can update when your call is over and your files are through.");
        } else if ui.button("Restart and update").clicked() {
            self.install_app();
        }
    }

    /// Install it, unless that would end a call or files on their way. The first time, only say what would be lost.
    fn install_app(&mut self) {
        let update = &self.app_update;
        if update.package != Some(AppPackage::Ready) || update.installing || self.busy() {
            return;
        }
        if !self.must_update() && !self.app_update.warned && !self.text_of_no_room().is_empty() {
            (self.app_update.warned, self.app_update.later) = (true, None);
            return;
        }
        self.app_update.installing = true;
        self.notice = None;
        self.actions.push(Action::InstallApp);
    }

    fn get_app(&mut self, link: String) {
        self.app_update.opened = true;
        self.notice = None;
        self.actions.push(Action::GetApp { link });
    }

    /// Everything the person typed and did not send, room by room.
    fn unsent_text(&self) -> String {
        let mut texts: Vec<_> = self.composer.unsent().into_iter().map(|(_, text)| text).collect();
        texts.extend(self.text_of_no_room());
        texts.join("\n\n")
    }

    /// Of that, what is not kept for the next start: changes to messages, and answers in threads.
    fn text_of_no_room(&self) -> Vec<&str> {
        let mut texts: Vec<&str> = Vec::new();
        if self.editing.is_some() && !self.draft.trim().is_empty() {
            texts.push(&self.draft);
        }
        if !self.thread_draft.trim().is_empty() {
            texts.push(&self.thread_draft);
        }
        if let Some(edit) = self.thread_edit.as_ref().filter(|edit| !edit.waiting.trim().is_empty()) {
            texts.push(&edit.waiting);
        }
        texts
    }
}
