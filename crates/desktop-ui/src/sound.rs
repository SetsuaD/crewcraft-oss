//! The dialog that chooses the microphone, the speaker and, where the app has a camera, the camera for calls on this
//! computer (tasks T452 and T462), whether a call that rings has a tone (T476), and whether the app is silent (T490).
//!
//! Called by `lib.rs` (the dialog, `Update::SoundDevices`), `call_bar.rs` (its button) and `go_to.rs`. The app keeps the
//! choice and looks for the devices (`Action::FindSoundDevices`, `Action::UseSoundDevices`); without `set_sound_choice`
//! nothing here is offered.

use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevice, SoundDevices};
use egui::{Button, Id, Key, Response, RichText, ScrollArea, Ui, vec2};

use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, list_height, live_label, scrolled};

#[derive(Default)]
pub(crate) struct SoundForm {
    /// What is chosen, once the app has said that there is a choice.
    choice: Option<DeviceChoice>,
    /// What the last look found; `None` while the app looks.
    found: Option<Result<SoundDevices, DeviceTrouble>>,
    pub(crate) open: bool,
    opener: Option<Id>,
    focus_first: bool,
}

/// One choice in a list that scrolls: it comes into view when the keyboard reaches it.
pub(crate) fn listed_choice(ui: &mut Ui, chosen: bool, name: &str) -> Response {
    let choice = ui.radio(chosen, name);
    if choice.gained_focus() {
        choice.scroll_to_me(None);
    }
    choice
}

/// One list of devices to choose from; the system's own choice comes first.
fn choose(ui: &mut Ui, title: &str, what: &str, listed: &[SoundDevice], chosen: &mut Option<SoundDevice>, focus: bool) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong());
    let system = listed_choice(ui, chosen.is_none(), &format!("The system's {what}"));
    if focus {
        system.request_focus();
    }
    if system.clicked() {
        *chosen = None;
    }
    // The chosen one stays in the list while it is unplugged.
    let away = chosen.clone().filter(|device| !listed.iter().any(|listed| listed.id == device.id));
    for (device, there) in listed.iter().map(|device| (device, true)).chain(away.iter().map(|device| (device, false))) {
        let name = if there { device.name.clone() } else { format!("{} (not there now)", device.name) };
        let selected = chosen.as_ref().is_some_and(|chosen| chosen.id == device.id);
        if ui.push_id((what, &device.id), |ui| listed_choice(ui, selected, &name)).inner.clicked() {
            *chosen = Some(device.clone());
        }
    }
}

impl Window {
    /// Offer to choose the devices for calls; `choice` is what is used now.
    pub fn set_sound_choice(&mut self, choice: DeviceChoice) {
        self.sound.choice = Some(choice);
    }

    pub(crate) fn sound_offered(&self) -> bool {
        self.sound.choice.is_some()
    }

    /// Whether a call that rings has a tone here; `None` where the app plays none.
    pub(crate) fn tone_on(&self) -> Option<bool> {
        self.sound.choice.as_ref().map(|choice| !choice.no_tone)
    }

    pub(crate) fn toggle_tone(&mut self) {
        let Some(choice) = &mut self.sound.choice else { return };
        choice.no_tone = !choice.no_tone;
        let (choice, says) = (choice.clone(), if choice.no_tone { "off" } else { "on" });
        self.actions.push(Action::UseSoundDevices(choice));
        self.announce(format!("The tone for calls is {says}."));
    }

    /// Whether the person muted the app's sounds here; `None` where the app has no such choice.
    pub fn sounds_muted(&self) -> Option<bool> {
        self.sound.choice.as_ref().map(|choice| choice.silent)
    }

    pub fn toggle_sounds(&mut self) {
        let Some(choice) = &mut self.sound.choice else { return };
        choice.silent = !choice.silent;
        let (choice, says) = (choice.clone(), if choice.silent { "off" } else { "on" });
        self.actions.push(Action::UseSoundDevices(choice));
        self.announce(format!("The sounds of CrewCraft are {says}."));
    }

    pub(crate) fn sound_found(&mut self, found: Result<SoundDevices, DeviceTrouble>) {
        self.sound.found = Some(found);
    }

    pub(crate) fn open_sound(&mut self, opener: Option<Id>) {
        let choice = self.sound.choice.take();
        self.sound = SoundForm { choice, open: true, opener, focus_first: true, ..SoundForm::default() };
        self.actions.push(Action::FindSoundDevices);
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn sound_ui(&mut self, ui: &mut Ui) {
        let (form, cameras) = (&mut self.sound, self.pictures.has_camera);
        let (true, Some(before)) = (form.open, form.choice.clone()) else { return };
        let mut choice = before.clone();
        let screen = ui.ctx().content_rect().size();
        let height = if screen.x < PHONE_MAX_WIDTH { TOUCH_TARGET } else { 0.0 };
        let (mut close, mut look) = (false, false);
        // Hung from the top, so that it stays in its place when the devices arrive.
        let id = Id::unique("crewcraft-sound");
        let area = egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, vec2(0.0, 40.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 48.0).min(380.0));
            crate::touch_sized(ui);
            scrolled(ui, |ui| {
                ui.heading(if cameras { "Microphone, speaker and camera" } else { "Microphone and speaker" });
                ui.label("For calls on this computer. A change counts at once, also in the call you are in.");
                let none = SoundDevices::default();
                let (devices, says) = match &form.found {
                    None => (&none, "Looking for devices...".to_owned()),
                    Some(Ok(devices)) if *devices == none => (devices, "No devices were found.".to_owned()),
                    Some(Ok(devices)) => (devices, String::new()),
                    Some(Err(DeviceTrouble::NoSoundSystem)) => (&none, "The sound of this computer cannot be reached.".to_owned()),
                    Some(Err(DeviceTrouble::Denied)) => (&none, "The system does not let this app see its devices.".to_owned()),
                    Some(Err(DeviceTrouble::Other(why))) => (&none, format!("The devices could not be listed ({why}).")),
                    Some(Err(_)) => (&none, "No devices were found.".to_owned()),
                };
                live_label(ui, "crewcraft-sound-says", RichText::new(says).color(ui.visuals().warn_fg_color));
                ScrollArea::vertical().max_height(list_height(ui, 320.0)).show(ui, |ui| {
                    choose(ui, "Microphone", "microphone", &devices.microphones, &mut choice.microphone, std::mem::take(&mut form.focus_first));
                    choose(ui, "Speaker", "speaker", &devices.speakers, &mut choice.speaker, false);
                    if cameras {
                        choose(ui, "Camera", "camera", &devices.cameras, &mut choice.camera, false);
                    }
                });
                ui.add_space(6.0);
                let mut tone = !choice.no_tone;
                ui.add_enabled(!choice.silent, egui::Checkbox::new(&mut tone, "Play a tone when someone calls"));
                choice.no_tone = !tone;
                ui.checkbox(&mut choice.silent, "Mute all sounds, except in a call");
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    look = ui.add_enabled(form.found.is_some(), Button::new("Look again").min_size(vec2(0.0, height))).clicked();
                    close = ui.add(Button::new("Done").min_size(vec2(0.0, height))).clicked();
                });
            });
        });
        if look {
            form.found = None;
            self.actions.push(Action::FindSoundDevices);
        }
        if choice != before {
            form.choice = Some(choice.clone());
            self.actions.push(Action::UseSoundDevices(choice));
        }
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            form.open = false;
            let opener = form.opener.take();
            self.give_focus_back(opener);
        }
    }
}
