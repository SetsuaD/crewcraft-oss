//! The file the person saved last, on a computer (task T514): a part of the status line that opens it, shows it in
//! its folder, or goes away. In the wide layout that is the box in the corner, on a phone's width a row at the top. Opening another room puts it away too; both stay in the Ctrl+K box.
//!
//! The app remembers where the file is and decides what may be opened. The window only asks for "the file saved last", so
//! nothing it draws can name another path.

use egui::{Button, Label, Role, Ui, WidgetInfo, vec2};

use crate::{Action, TOUCH_TARGET, Window, phone_layout};

pub(crate) struct Saved {
    name: String,
    /// Whether the app opens a file of this kind.
    opens: bool,
    /// Whether it shows.
    shown: bool,
}

impl Window {
    /// The app saved a file in a folder of this computer.
    pub(crate) fn file_saved(&mut self, name: String, opens: bool) {
        self.saved_file = Some(Saved { name, opens, shown: true });
    }

    /// The row goes; the file can still be opened from the Ctrl+K box.
    pub(crate) fn put_saved_file_away(&mut self) {
        if let Some(saved) = &mut self.saved_file {
            saved.shown = false;
        }
    }

    /// Whether there is a file to show in its folder, and whether it can be opened too.
    pub(crate) fn saved_file_offers(&self) -> Option<bool> {
        self.saved_file.as_ref().map(|saved| saved.opens)
    }

    pub(crate) fn saved_file_shows(&self) -> bool {
        self.saved_file.as_ref().is_some_and(|saved| saved.shown)
    }

    /// The row at the top of a narrow window.
    pub(crate) fn saved_file_ui(&mut self, ui: &mut Ui) {
        if self.saved_file_shows() && phone_layout(ui) {
            egui::Panel::top("crewcraft-saved-file").show(ui, |ui| self.saved_file_buttons_ui(ui, TOUCH_TARGET));
        }
    }

    pub(crate) fn saved_file_buttons_ui(&mut self, ui: &mut Ui, height: f32) {
        let Some(saved) = self.saved_file.as_ref().filter(|saved| saved.shown) else { return };
        let (mut open, mut folder, mut close) = (false, false, false);
        // A scope of its own id: what shows above it comes and goes, and must not take the focus off its buttons.
        let scope = egui::UiBuilder::new().scope_id(egui::Id::unique("crewcraft-saved-file-buttons"));
        ui.scope_builder(scope, |ui| {
            ui.add(Label::new(&saved.name).truncate());
            if !saved.opens {
                ui.label("CrewCraft does not open this kind of file itself.");
            }
            ui.horizontal_wrapped(|ui| {
                let button = |ui: &mut Ui, text: &str, name: String| {
                    let button = ui.add(Button::new(text).min_size(vec2(0.0, height)));
                    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
                    button.clicked()
                };
                if saved.opens {
                    open = button(ui, "Open", format!("Open {}", saved.name));
                }
                folder = button(ui, "Show in folder", format!("Show in folder, {}", saved.name));
                close = button(ui, "Close", format!("Close, {}", saved.name));
            });
        });
        if open {
            self.actions.push(Action::OpenSaved);
        }
        if folder {
            self.actions.push(Action::ShowSaved);
        }
        if close {
            self.put_saved_file_away();
            self.focus_after_bar();
        }
    }
}
