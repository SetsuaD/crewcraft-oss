//! Light, dark or automatic colors, and the theme, chosen by the person (T470, REQUIREMENTS 2.19).
//!
//! Owns: the dialog, the button that opens it, and what the person chose. A choice shows at once and holds for this device
//! only. Called by `lib.rs`. What a theme looks like, and the file format the choice is kept in, are `appearance`'s; the app
//! reads and writes the file (`colors_file`).

use egui::{Button, Id, Key, Ui};

use crate::appearance::{Appearance, Choice, Mode};
use crate::{PHONE_MAX_WIDTH, TOUCH_TARGET, Window, app_bar_button};

#[derive(Default)]
pub(crate) struct Colors {
    /// What this device or its organization set, and the themes there are; `None` until the app offers a choice.
    given: Option<Appearance>,
    choice: Choice,
    /// The person chose something the app has not taken yet.
    changed: bool,
    pub(crate) open: bool,
    /// The control that opened the dialog.
    opener: Option<Id>,
    focus_first: bool,
}

impl Window {
    /// Let the person choose, starting from `given` with the `choice` they made before. The app installs that look itself.
    pub fn offer_colors(&mut self, given: Appearance, choice: Choice) {
        self.bubbles = given.chosen(&choice).bubble_colors();
        self.status.colors = given.chosen(&choice).mark_colors();
        self.colors = Colors { given: Some(given), choice, ..Colors::default() };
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
            ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("Colors"))
        } else {
            app_bar_button(ui, 40.0, self.colors.open, "Colors")
        };
        if button.clicked() {
            self.open_colors(Some(button.id));
        }
    }

    pub(crate) fn open_colors(&mut self, opener: Option<Id>) {
        (self.colors.open, self.colors.focus_first, self.colors.opener) = (true, true, opener);
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn colors_ui(&mut self, ui: &mut Ui) {
        let form = &mut self.colors;
        let (true, Some(given)) = (form.open, &form.given) else { return };
        let shown = given.chosen(&form.choice);
        let before = form.choice.clone();
        let mut close = false;
        let dialog = egui::Modal::new(Id::unique("crewcraft-colors")).show(ui.ctx(), |ui| {
            let screen = ui.ctx().content_rect().size();
            ui.set_width((screen.x - 60.0).min(340.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.heading("Colors");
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
                for theme in &given.themes {
                    let here = shown.theme.as_ref().is_some_and(|shown| shown.id == theme.id);
                    if ui.radio(here, &theme.name).clicked() {
                        form.choice.theme = Some(theme.id.clone());
                    }
                }
            }
            ui.add_space(8.0);
            close = ui.button("Done").clicked();
        });
        if form.choice != before {
            form.changed = true;
            let chosen = given.chosen(&form.choice);
            chosen.install(ui.ctx());
            self.bubbles = chosen.bubble_colors();
            self.status.colors = chosen.mark_colors();
        }
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.colors.open = false;
            let opener = self.colors.opener.take();
            self.give_focus_back(opener);
        }
    }
}
