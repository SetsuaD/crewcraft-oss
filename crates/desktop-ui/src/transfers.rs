//! The files being sent or saved, how far each has come, and a way to stop it (task T528).
//!
//! Owns: the rows above the conversation. Called by: `lib.rs`, on every page. Calls: nothing.

use crewcraft_ui_model::{Command, Transfer};
use egui::{Button, Label, Role, Ui, WidgetInfo, vec2};

use crate::{Action, PHONE_MAX_WIDTH, TOUCH_TARGET, Window};

/// How many files have a row of their own, on a computer and on a phone. The others wait for these anyway.
const ROWS: usize = 3;
const PHONE_ROWS: usize = 1;
/// Kept free for the button beside a long name.
const BUTTON_WIDTH: f32 = 72.0;

impl Window {
    pub(crate) fn transfers_ui(&mut self, ui: &mut Ui) {
        if self.transfers.is_empty() {
            return;
        }
        let (height, rows) = if ui.available_width() < PHONE_MAX_WIDTH { (TOUCH_TARGET, PHONE_ROWS) } else { (0.0, ROWS) };
        let mut stopped = None;
        egui::Panel::top("crewcraft-transfers").show(ui, |ui| {
            for transfer in self.transfers.iter().take(rows) {
                // Its own id: the rows above it come and go, and must not take the focus off its button.
                let scope = egui::UiBuilder::new().scope_id(egui::Id::unique(("crewcraft-transfer", transfer.id)));
                ui.scope_builder(scope, |ui| {
                    ui.horizontal(|ui| {
                        ui.scope(|ui| {
                            ui.set_max_width(ui.available_width() - BUTTON_WIDTH);
                            ui.add(Label::new(words(transfer)).truncate());
                        });
                        let button = ui.add(Button::new("Cancel").min_size(vec2(0.0, height)));
                        button.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Cancel, {}", transfer.name)));
                        if button.clicked() {
                            stopped = Some((transfer.id, transfer.name.clone()));
                        }
                    });
                });
            }
            match self.transfers.len().saturating_sub(rows) {
                0 => {}
                1 => drop(ui.label("1 more file")),
                more => drop(ui.label(format!("{more} more files"))),
            }
        });
        if let Some((transfer, name)) = stopped {
            self.actions.push(Action::Room(Command::StopTransfer { transfer }));
            self.transfers.retain(|other| other.id != transfer);
            self.announce(format!("Cancelled {name}"));
            self.focus_after_bar();
        }
    }
}

/// The number first: a long name may be cut off.
fn words(transfer: &Transfer) -> String {
    match transfer.percent {
        Some(percent) => format!("{percent}% {}: {}", if transfer.saving { "saved" } else { "sent" }, transfer.name),
        None => format!("Waiting: {}", transfer.name),
    }
}
