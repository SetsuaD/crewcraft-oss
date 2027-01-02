//! The call in a window of its own (task T562, REQUIREMENTS 2.20): the pictures as large as that window, and below them
//! what a person needs in a call, while the other window goes on with the rooms.
//!
//! Called by `lib.rs` in every frame, by `call_bar.rs` for the button, by `call_stage.rs`, which draws no pictures in the
//! first window meanwhile, and by `go_to.rs` for the keys. The app says with `offer_call_window` that it can open one: a
//! phone cannot.
//!
//! The window is drawn with the first one (an immediate viewport of egui), so it lives as long as that and the call do.

use std::sync::Arc;

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_ui_model::Command;
use egui::{Button, CentralPanel, IconData, Label, Panel, RichText, ScrollArea, Ui, ViewportBuilder, ViewportCommand, ViewportId, WindowLevel, vec2};

use crate::new_room::part;
use crate::{Action, Window, live_label};

const SIZE: [f32; 2] = [800.0, 560.0];
const LEAST: [f32; 2] = [420.0, 300.0];
/// The most of its height the reactions and what leads the call may take from the pictures.
const ACTS: f32 = 0.25;

/// What the app's system can do with a second window.
#[derive(Debug, Clone, Default)]
pub struct CallWindowOffer {
    pub icon: Option<Arc<IconData>>,
    /// Whether it can stay above the windows of other apps.
    pub stays_on_top: bool,
}

#[derive(Default)]
pub(crate) struct CallWindow {
    pub(crate) offer: Option<CallWindowOffer>,
    /// The call that is in the window.
    out: Option<u64>,
    on_top: bool,
    /// The window just opened: focus goes to its first control.
    focus_first: bool,
    /// It just closed: focus goes to the button that opens it.
    focus_button: bool,
    /// The first window has something to ask, or to show again.
    pub(crate) raise: bool,
}

/// A part does not wrap: end the row when a button with `text` does not fit in it any more.
pub(crate) fn end_row_for(ui: &mut Ui, text: &str) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let width = ui.painter().layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE).size().x + 2.0 * ui.spacing().button_padding.x;
    if ui.layout().main_wrap() && ui.available_size_before_wrap().x < width {
        ui.end_row();
    }
}

impl Window {
    /// The app can open a second window.
    pub fn offer_call_window(&mut self, offer: CallWindowOffer) {
        self.call_window.offer = Some(offer);
    }

    /// Whether the call has a window of its own; `None` in no call, and where it cannot have one.
    pub fn call_popped_out(&self) -> Option<bool> {
        let (_, call) = self.in_call.as_ref().filter(|_| self.call_window.offer.is_some())?;
        Some(self.call_window.out == Some(*call))
    }

    pub(crate) fn toggle_call_window(&mut self) {
        match self.call_popped_out() {
            Some(true) => {
                self.call_window.out = None;
                (self.call_window.focus_button, self.call_window.raise) = (true, true);
            }
            Some(false) => {
                self.call_window.out = self.in_call.as_ref().map(|(_, call)| *call);
                self.call_window.focus_first = true;
            }
            None => {}
        }
    }

    pub(crate) fn call_window_ui(&mut self, ui: &Ui) {
        let context = ui.ctx();
        if std::mem::take(&mut self.call_window.raise) {
            context.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
            context.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
        }
        let Some((room, call)) = self.in_call.clone().filter(|_| self.call_popped_out() == Some(true)) else { return };
        let level = if self.call_window.on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal };
        let mut window = ViewportBuilder::default()
            .with_title(format!("Call in {} - CrewCraft", self.rooms.label(&room)))
            .with_app_id("crewcraft")
            .with_inner_size(SIZE)
            .with_min_inner_size(LEAST)
            .with_window_level(level);
        if let Some(icon) = self.call_window.offer.as_ref().and_then(|offer| offer.icon.clone()) {
            window = window.with_icon(icon);
        }
        context.show_viewport_immediate(ViewportId::from_hash_of("crewcraft-call"), window, |ui, class| {
            self.call_keys(ui);
            let acts = ui.available_height() * ACTS;
            let place = ui.unique_id();
            Panel::bottom("crewcraft-call-window-bar").show(ui, |ui| {
                crate::reading::read_last(ui, place);
                self.call_window_bar(ui, &room, call, acts);
            });
            CentralPanel::default_margins().show(ui, |ui| self.call_window_stage(ui));
            // Closing it ends nothing: the call goes back to the first window.
            let closed = class != egui::ViewportClass::EmbeddedWindow && ui.input(|input| input.viewport().close_requested());
            if closed && self.call_popped_out() == Some(true) {
                self.toggle_call_window();
            }
        });
    }

    fn call_window_bar(&mut self, ui: &mut Ui, room: &str, call: u64, acts: f32) {
        ui.add_space(4.0);
        part(ui, ("call-window", "buttons"), |ui| {
            ui.horizontal_wrapped(|ui| {
                let first = ui.next_auto_id();
                self.device_buttons(ui, 0.0, true);
                self.act_buttons(ui, 0.0);
                self.hold_button(ui, 0.0, true);
                if std::mem::take(&mut self.call_window.focus_first) {
                    ui.memory_mut(|memory| memory.request_focus(first));
                }
            });
        });
        // A row of its own: a part does not wrap.
        part(ui, ("call-window", "window"), |ui| {
            ui.horizontal(|ui| {
                if ui.button("Leave call").clicked() {
                    self.actions.push(Action::Room(Command::CallLeave { room: room.to_owned(), call }));
                }
                self.call_window_button(ui, 0.0, true);
                if self.call_window.offer.as_ref().is_some_and(|offer| offer.stays_on_top) {
                    ui.checkbox(&mut self.call_window.on_top, "Keep on top");
                }
            });
        });
        // Whoever leads the call has a button here for each person in it.
        ScrollArea::vertical()
            .id_salt("crewcraft-call-window-acts")
            .max_height(acts)
            .auto_shrink([false, true])
            .show(ui, |ui| self.act_rows(ui, 0.0));
        ui.add(Label::new(self.call_text(room)).truncate());
        let people = self.open_calls.get(room).filter(|open| open.call == call).map(|open| self.in_the_call(room, open)).unwrap_or_default();
        ui.add(Label::new(people).truncate());
        self.call_problems(ui);
        // The first window says it too. A screen reader reads what the window in front says.
        if let Some(said) = self.call_said.as_ref().filter(|said| self.announcement.as_ref() == Some(said)) {
            live_label(ui, "crewcraft-call-window-said", RichText::new(said));
        }
    }

    fn in_the_call(&self, room: &str, open: &OpenCall) -> String {
        let named = |who: &String| if who.eq_ignore_ascii_case(&self.email) { "you".to_owned() } else { who.clone() };
        let guests = self.call_guests.get(room).into_iter().flat_map(|guests| guests.values().cloned());
        format!("In the call: {}.", open.participants.iter().map(named).chain(guests).collect::<Vec<_>>().join(", "))
    }

    fn call_window_stage(&mut self, ui: &mut Ui) {
        self.take_pictures(ui.ctx());
        let (tiles, large) = self.stage_tiles();
        if tiles.is_empty() {
            ui.centered_and_justified(|ui| ui.label("Nobody shows a camera or a screen."));
        } else {
            let size = ui.available_size();
            self.tiles_ui(ui, tiles, large, size, false);
        }
    }

    /// The button that opens the window, and closes it from either: `there` in the window itself.
    pub(crate) fn call_window_button(&mut self, ui: &mut Ui, height: f32, there: bool) {
        let Some(out) = self.call_popped_out() else { return };
        let text = if out { "Bring the call back" } else { "Pop out the call" };
        end_row_for(ui, text);
        // The buttons before it come and go with the window: it keeps an id of its own.
        let button = part(ui, ("call-window", if there { "back" } else { "out" }), |ui| ui.add(Button::new(text).min_size(vec2(0.0, height))));
        if !there && std::mem::take(&mut self.call_window.focus_button) {
            button.request_focus();
        }
        if button.clicked() {
            self.toggle_call_window();
        }
    }
}
