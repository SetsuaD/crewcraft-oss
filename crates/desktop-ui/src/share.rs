//! Sharing a screen or a window with the call this app is in (task T460): the button's work, and the dialog that asks
//! which one where the system has no dialog of its own for that.
//!
//! Called by `lib.rs` (the dialog, `Update::Screens`), `call_bar.rs` (the button and what went wrong) and `go_to.rs`. The
//! app looks for what there is (`Action::FindScreens`); without `offer_screens` nothing here is offered.

use crewcraft_ui_model::{CallPicturesState, Command, DeviceTrouble, ScreenChoice, ScreenSource, ScreensOffered};
use egui::{Button, Id, Key, RichText, ScrollArea, Ui, vec2};

use crate::sound::listed_choice;
use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, list_height, live_label, scrolled};

pub(crate) struct ShareForm {
    /// Whether the app can share a screen on this system.
    offered: bool,
    /// The app looks for what there is.
    looking: bool,
    found: Result<Vec<ScreenSource>, String>,
    chosen: Option<String>,
    pub(crate) open: bool,
    opener: Option<Id>,
    focus_first: bool,
}

impl Default for ShareForm {
    fn default() -> Self {
        Self { offered: false, looking: false, found: Ok(Vec::new()), chosen: None, open: false, opener: None, focus_first: false }
    }
}

/// What a person has to know about the screen they share, or tried to.
/// `named` says what somebody in the call is called.
pub fn screen_problem(pictures: &CallPicturesState, named: &dyn Fn(&str) -> String) -> Option<String> {
    let waits = pictures.screen_waits.as_ref();
    pictures
        .screen
        .as_ref()
        .map(trouble)
        .or_else(|| waits.map(|who| format!("{} is sharing a screen already. Yours is seen when they stop.", named(who))))
}

fn trouble(trouble: &DeviceTrouble) -> String {
    match trouble {
        DeviceTrouble::Missing => "What you shared is not there any more, so nothing is shared.".to_owned(),
        DeviceTrouble::Denied => {
            "The system does not let this app see your screen, so nothing is shared. Its privacy settings can allow it.".to_owned()
        }
        DeviceTrouble::Other(why) => format!("Your screen cannot be shared ({why})."),
        DeviceTrouble::NoSoundSystem | DeviceTrouble::Asking | DeviceTrouble::Instead(_) => "Your screen cannot be shared.".to_owned(),
    }
}

impl Window {
    /// This app can share a screen on this system.
    pub fn offer_screens(&mut self) {
        self.share.offered = true;
    }

    /// Whether the screen is shared with the call this app is in; `None` where it cannot be.
    pub fn screen_on(&self) -> Option<bool> {
        (self.share.offered && self.call_muted().is_some()).then_some(self.pictures.state.screen_on)
    }

    /// Stop sharing, or ask what to share.
    pub(crate) fn toggle_screen(&mut self, opener: Option<Id>) {
        match self.screen_on() {
            Some(true) => self.actions.push(Action::Room(Command::CallScreen { share: None })),
            Some(false) if self.may_in_call(crewcraft_client_core::call_roles::SHARE) => {
                self.share.opener = opener;
                self.look_for_screens();
            }
            Some(false) | None => {}
        }
    }

    fn look_for_screens(&mut self) {
        self.share.looking = true;
        self.actions.push(Action::FindScreens);
    }

    pub(crate) fn screens_found(&mut self, found: Result<ScreensOffered, DeviceTrouble>) {
        // The call may be over by now.
        if !std::mem::take(&mut self.share.looking) || self.screen_on().is_none() {
            return;
        }
        self.share.found = match found {
            Ok(ScreensOffered::SystemPicks) => {
                self.actions.push(Action::Room(Command::CallScreen { share: Some(ScreenChoice::SystemPicks) }));
                return;
            }
            Ok(ScreensOffered::Listed(sources)) => Ok(sources),
            Err(why) => Err(trouble(&why)),
        };
        (self.share.chosen, self.share.focus_first, self.share.open) = (None, true, true);
        // The person may have asked in the call's own window.
        self.call_window.raise = self.call_popped_out() == Some(true);
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn share_ui(&mut self, ui: &mut Ui) {
        if !self.share.open {
            return;
        }
        let still = self.screen_on().is_some();
        let form = &mut self.share;
        let screen = ui.ctx().content_rect().size();
        let height = if screen.x < PHONE_MAX_WIDTH { TOUCH_TARGET } else { 0.0 };
        let (mut close, mut look, mut share) = (!still, false, false);
        let id = Id::unique("crewcraft-share");
        let area = egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, vec2(0.0, 40.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 48.0).min(440.0));
            scrolled(ui, |ui| {
                ui.heading("Share your screen");
                ui.label("Everybody in the call sees all of what you choose, also what opens on it later, until you stop.");
                let says = match &form.found {
                    Ok(sources) if sources.is_empty() => "There is nothing to share.",
                    Ok(_) => "",
                    Err(why) => why,
                };
                live_label(ui, "crewcraft-share-says", RichText::new(says).color(ui.visuals().warn_fg_color));
                let mut focus = std::mem::take(&mut form.focus_first);
                ScrollArea::vertical().max_height(list_height(ui, 260.0)).show(ui, |ui| {
                    for (title, window) in [("Screens", false), ("Windows", true)] {
                        let mut sources = form.found.iter().flatten().filter(|source| source.window == window).peekable();
                        if sources.peek().is_none() {
                            continue;
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new(title).strong());
                        for source in sources {
                            let is = form.chosen.as_ref() == Some(&source.id);
                            let choice = ui.push_id(&source.id, |ui| listed_choice(ui, is, &source.name)).inner;
                            if std::mem::take(&mut focus) {
                                choice.request_focus();
                            }
                            if choice.clicked() {
                                form.chosen = Some(source.id.clone());
                            }
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    share = ui.add_enabled(form.chosen.is_some(), Button::new("Share").min_size(vec2(0.0, height))).clicked();
                    look = ui.add_enabled(!form.looking, Button::new("Look again").min_size(vec2(0.0, height))).clicked();
                    let cancel = ui.add(Button::new("Cancel").min_size(vec2(0.0, height)));
                    if focus {
                        cancel.request_focus();
                    }
                    close |= cancel.clicked();
                });
            });
        });
        if share && let Some(id) = form.chosen.take() {
            self.actions.push(Action::Room(Command::CallScreen { share: Some(ScreenChoice::Listed(id)) }));
            close = true;
        }
        if look {
            self.look_for_screens();
        }
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            (self.share.open, self.share.looking) = (false, false);
            let opener = self.share.opener.take();
            self.give_focus_back(opener);
        }
    }
}
