//! The file the person saved last, on a computer (task T514): a row under the status line that opens it, shows it in its
//! folder, or goes away. Opening another room puts it away too; both stay in the Ctrl+K box.
//!
//! The app remembers where the file is and decides what may be opened. The window only asks for "the file saved last", so
//! nothing it draws can name another path.

use egui::{Button, Role, Ui, WidgetInfo, vec2};

use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window};

pub(crate) struct Saved {
    name: String,
    /// Whether the app opens a file of this kind.
    opens: bool,
    /// Whether the row shows.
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

    pub(crate) fn saved_file_ui(&mut self, ui: &mut Ui) {
        let Some(saved) = self.saved_file.as_ref().filter(|saved| saved.shown) else { return };
        let height = if ui.available_width() < PHONE_MAX_WIDTH { TOUCH_TARGET } else { 0.0 };
        let (mut open, mut folder, mut close) = (false, false, false);
        // A scope of its own id: what shows above the row comes and goes, and must not take the focus off its buttons.
        let scope = egui::UiBuilder::new().scope_id(egui::Id::unique("crewcraft-saved-file-buttons"));
        egui::Panel::top("crewcraft-saved-file").show(ui, |ui| {
            ui.scope_builder(scope, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(&saved.name);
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
                    if !saved.opens {
                        ui.label("CrewCraft does not open this kind of file itself.");
                    }
                });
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
