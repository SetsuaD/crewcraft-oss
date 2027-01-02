//! Light, dark or automatic colors, the theme (T470, REQUIREMENTS 2.19) and the size of everything (T575), chosen by the
//! person.
//!
//! Owns: the dialog, the button that opens it, the keys for the size, and what the person chose. A choice shows at once
//! and holds for this device only. Called by `lib.rs`. What a theme looks like, and the file format the choice is kept
//! in, are `appearance`'s; the app reads and writes the file (`colors_file`).

use crewcraft_theme::Theme;
use egui::{Button, Event, Id, Key, RichText, Ui};

use crate::appearance::{Appearance, Choice, Device, Mode, SIZES, USUAL_SIZE};
use crate::{PHONE_MAX_WIDTH, TOUCH_TARGET, Window, app_bar_button, live_label, scrolled};

#[derive(Default)]
pub(crate) struct Colors {
    /// What the organization set for this device, and the themes there are; `None` until the app offers a choice.
    given: Option<Appearance>,
    choice: Choice,
    device: Device,
    /// The person chose something the app has not taken yet.
    changed: bool,
    pub(crate) open: bool,
    /// The control that opened the dialog.
    opener: Option<Id>,
    focus_first: bool,
    /// A theme that an administrator tries before the server gets it (T654), and in which colors. This window shows it.
    tried: Option<(Theme, Mode)>,
}

impl Colors {
    /// How large everything is drawn, in percent: what the person chose, or what this device is set to.
    fn size(&self) -> u16 {
        self.look().map_or(USUAL_SIZE, |look| look.size)
    }

    /// What is drawn: what the organization set, on this device, with what the person chose.
    fn look(&self) -> Option<Appearance> {
        let look = self.given.as_ref()?.on(self.device).chosen(&self.choice);
        let tried = self.tried.clone();
        Some(tried.map(|(theme, mode)| Appearance { theme: Some(theme), mode, ..look.clone() }).unwrap_or(look))
    }

    /// The size in words, also that it goes no further and that it is the device's.
    fn size_said(&self) -> String {
        let size = self.size();
        let end = match size {
            _ if size == SIZES[SIZES.len() - 1] => ", the largest",
            _ if size == SIZES[0] => ", the smallest",
            _ => "",
        };
        let device = if self.device.text_size.is_some() && self.choice.size.is_none() { ", as this device is set" } else { "" };
        format!("Size of text and buttons: {size} %{end}{device}.")
    }
}

/// What a person does to the size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sizing {
    Larger,
    Smaller,
    Usual,
}

impl Sizing {
    /// The choice it makes while everything is drawn `now` large and `chosen` is the choice: the next one of `SIZES`, the
    /// same choice at the end of them, or none.
    fn of(self, now: u16, chosen: Option<u16>) -> Option<u16> {
        match self {
            Self::Larger => SIZES.into_iter().find(|size| *size > now).or(chosen),
            Self::Smaller => SIZES.into_iter().rev().find(|size| *size < now).or(chosen),
            Self::Usual => None,
        }
    }

    /// The key pressed with Ctrl, or Command on a Mac. Plus is on another key, or needs Shift, on many keyboards.
    fn by(key: Key) -> Option<Self> {
        match key {
            Key::Plus | Key::Equals => Some(Self::Larger),
            Key::Minus => Some(Self::Smaller),
            Key::Num0 => Some(Self::Usual),
            _ => None,
        }
    }
}

/// The theme nobody chose.
const AUTO_THEME: &str = "Auto: high contrast when this device is set to it";

impl Window {
    /// Let the person choose, starting from `given` with the `choice` they made before. The app installs that look itself.
    pub fn offer_colors(&mut self, given: Appearance, choice: Choice) {
        self.bubbles = given.chosen(&choice).bubble_colors();
        self.status.colors = given.chosen(&choice).mark_colors();
        self.colors = Colors { given: Some(given), choice, ..Colors::default() };
    }

    /// Another look than before is what the organization wants (T653): its name, theme and colors. What the person chose stays.
    pub fn give_look(&mut self, ctx: &egui::Context, given: Appearance) {
        self.set_title(given.title());
        self.colors.given = Some(given);
        self.install_look(ctx);
    }

    /// Draw everything as this device is set to show programs, except what the person chose here (T583, T584).
    pub fn set_device(&mut self, ctx: &egui::Context, device: Device) {
        self.colors.device = device;
        self.install_look(ctx);
    }

    fn install_look(&mut self, ctx: &egui::Context) {
        let Some(look) = self.colors.look() else { return };
        look.install(ctx);
        self.bubbles = look.bubble_colors();
        self.status.colors = look.mark_colors();
    }

    /// Show the theme that an administrator tries, and nothing of it once they do not.
    pub(crate) fn show_tried(&mut self, ctx: &egui::Context) {
        let tried = self.server_look.tried();
        if tried != self.colors.tried.as_ref().map(|(theme, mode)| (theme, *mode)) {
            self.colors.tried = tried.map(|(theme, mode)| (theme.clone(), mode));
            self.install_look(ctx);
        }
    }

    /// Whether this device asks programs to move less (T584).
    pub(crate) fn less_motion(&self) -> bool {
        self.colors.device.less_motion
    }

    /// What the person chose since the last call, for the app to keep.
    pub fn take_colors(&mut self) -> Option<Choice> {
        std::mem::take(&mut self.colors.changed).then(|| self.colors.choice.clone())
    }

    pub(crate) fn colors_offered(&self) -> bool {
        self.colors.given.is_some()
    }

    /// The button that opens the dialog, in the app bar or, `wide`, in a phone's Account pane.
    pub(crate) fn colors_button(&mut self, ui: &mut Ui, wide: bool) {
        if !self.colors_offered() {
            return;
        }
        let button = if wide {
            ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("Display"))
        } else {
            app_bar_button(ui, 40.0, self.colors.open, "Display")
        };
        if button.clicked() {
            self.open_colors(Some(button.id));
        }
    }

    pub(crate) fn open_colors(&mut self, opener: Option<Id>) {
        (self.colors.open, self.colors.focus_first, self.colors.opener) = (true, true, opener);
    }

    /// Act on the keys for the size, wherever the focus is and whatever is open. They are taken, so that no box writes them.
    /// Not with Alt: AltGr, which many keyboards send as Ctrl with Alt, writes other characters with these keys.
    pub(crate) fn size_keys(&mut self, ui: &Ui) {
        let mut pressed = None;
        ui.input_mut(|input| {
            input.events.retain(|event| match event {
                Event::Key { key, pressed: true, modifiers, .. } if modifiers.command && !modifiers.alt => match Sizing::by(*key) {
                    Some(sizing) => {
                        pressed = Some(sizing);
                        false
                    }
                    None => true,
                },
                _ => true,
            });
        });
        if let Some(sizing) = pressed {
            self.change_size(ui.ctx(), sizing);
        }
    }

    pub(crate) fn change_size(&mut self, ctx: &egui::Context, sizing: Sizing) {
        let choice = sizing.of(self.colors.size(), self.colors.choice.size);
        if choice != self.colors.choice.size {
            self.colors.choice.size = choice;
            self.colors.changed = true;
            ctx.set_zoom_factor(f32::from(self.colors.size()) / 100.0);
        }
        // The dialog says it itself.
        if !self.colors.open {
            self.announce(self.colors.size_said());
        }
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn colors_ui(&mut self, ui: &mut Ui) {
        let form = &mut self.colors;
        let (true, Some(given)) = (form.open, &form.given) else { return };
        let shown = given.on(form.device).chosen(&form.choice);
        let contrast_of_device = form.device.high_contrast && !given.themes.iter().any(|theme| Some(&theme.id) == form.choice.theme.as_ref());
        let before = form.choice.clone();
        let size_said = form.size_said();
        let mut close = false;
        let mut sizing = None;
        let dialog = egui::Modal::new(Id::unique("crewcraft-colors")).show(ui.ctx(), |ui| {
            let screen = ui.ctx().content_rect().size();
            ui.set_width((screen.x - 60.0).min(340.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
                ui.heading("Display");
                ui.label("Your choice holds for this device.");
                ui.add_space(8.0);
                for (mode, label) in [(Mode::Light, "Light"), (Mode::System, "Auto: light or dark as this device is set"), (Mode::Dark, "Dark")] {
                    let here = shown.mode == mode;
                    let radio = ui.radio(here, label);
                    if here && std::mem::take(&mut form.focus_first) {
                        radio.request_focus();
                    }
                    if radio.clicked() {
                        form.choice.mode = Some(mode);
                    }
                }
                if given.themes.len() > 1 {
                    ui.add_space(8.0);
                    ui.strong("Theme");
                    let own = given.themes.iter().any(|theme| Some(&theme.id) == form.choice.theme.as_ref());
                    if ui.radio(!own, AUTO_THEME).clicked() {
                        form.choice.theme = None;
                    }
                    for theme in &given.themes {
                        let here = form.choice.theme.as_ref() == Some(&theme.id);
                        if ui.radio(here, &theme.name).clicked() {
                            form.choice.theme = Some(theme.id.clone());
                        }
                    }
                    if contrast_of_device {
                        ui.label("High contrast, as this device is set.");
                    }
                }
                ui.add_space(8.0);
                live_label(ui, "crewcraft-size", RichText::new(&size_said));
                ui.horizontal_wrapped(|ui| {
                    for (label, what) in [("Smaller", Sizing::Smaller), ("Larger", Sizing::Larger), ("Usual size", Sizing::Usual)] {
                        if ui.button(label).clicked() {
                            sizing = Some(what);
                        }
                    }
                });
                ui.add_space(8.0);
                close = ui.button("Done").clicked();
            });
        });
        let looks = |choice: &Choice| (choice.mode, choice.theme.clone());
        if looks(&form.choice) != looks(&before) {
            form.changed = true;
            self.install_look(ui.ctx());
        }
        if let Some(sizing) = sizing {
            self.change_size(ui.ctx(), sizing);
        }
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.colors.open = false;
            let opener = self.colors.opener.take();
            self.give_focus_back(opener);
        }
    }
}
