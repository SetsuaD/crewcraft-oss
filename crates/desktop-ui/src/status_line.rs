//! The status line of the chat: the last problem or hint, the last thing that changed away from focus (T586), and what
//! can be done with the file saved last (`saved_file.rs`).
//!
//! Owns: where the two show and how long they stay. Called by: `Window::ui`, before the chat. Who says something sets
//! `Window::notice` or calls `Window::announce`. Both are live regions, so a screen reader speaks them when they appear
//! or change, wherever focus is.
//!
//! In the wide layout they are a box in the lower left corner, over the room list's end: something said there moves
//! nothing the person is about to click. A phone has no room to spare, so there they are a row at the top.

use egui::{Align2, Area, Button, Frame, Id, Order, RichText, Ui, vec2};

use crate::{TOUCH_TARGET, Window, live_label, phone_layout};

/// How long an announcement stays, in seconds. A problem stays until the person dismisses it.
const STAYS: f64 = 10.0;
/// The box is about as wide as the tabs and the room list together.
const WIDTH: f32 = 290.0;

/// How long the announcement on the screen has been there to read.
#[derive(Default)]
pub(crate) struct Shown {
    text: String,
    seconds: f64,
    drawn_at: f64,
}

impl Window {
    pub(crate) fn status_line_ui(&mut self, ui: &mut Ui) {
        let phone = phone_layout(ui);
        // A narrow window has a row for the file (`saved_file_ui`).
        let file = !phone && self.saved_file_shows();
        if self.notice.is_none() && self.announcement.is_none() && !file {
            self.said.text.clear();
            return;
        }
        let pointed_at = if phone {
            egui::Panel::top("crewcraft-notice").show(ui, |ui| self.status_texts_ui(ui, phone)).response.contains_pointer()
        } else {
            // Above dialogs too: what goes wrong in one is said here.
            let area = Area::new(Id::unique("crewcraft-status-line")).order(Order::Tooltip).anchor(Align2::LEFT_BOTTOM, vec2(8.0, -8.0));
            let area = area.show(ui.ctx(), |ui| {
                Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(WIDTH);
                    self.status_texts_ui(ui, phone);
                    if file {
                        self.saved_file_buttons_ui(ui, 0.0);
                    }
                });
            });
            area.response.contains_pointer()
        };
        self.announcement_ends(ui, pointed_at);
    }

    fn status_texts_ui(&mut self, ui: &mut Ui, phone: bool) {
        if let Some(announcement) = &self.announcement {
            live_label(ui, "crewcraft-announcement", RichText::new(announcement));
        }
        let Some(notice) = &self.notice else { return };
        let height = if phone { TOUCH_TARGET } else { 0.0 };
        live_label(ui, "crewcraft-notice-text", RichText::new(notice).color(ui.visuals().warn_fg_color));
        let dismiss = ui.push_id("crewcraft-notice-dismiss", |ui| ui.add(Button::new("Dismiss").min_size(vec2(0.0, height))).clicked());
        if dismiss.inner {
            self.notice = None;
            self.focus_after_bar();
        }
    }

    /// The announcement goes after a while. Only time in which the person can read it counts: the window has the
    /// keyboard and is drawn. It stays while the pointer is on it.
    fn announcement_ends(&mut self, ui: &Ui, pointed_at: bool) {
        let Some(text) = &self.announcement else { return self.said.text.clear() };
        let (now, focused) = ui.input(|input| (input.time, input.focused));
        if *text != self.said.text {
            self.said = Shown { text: text.clone(), seconds: 0.0, drawn_at: now };
        }
        let since = now - self.said.drawn_at;
        self.said.drawn_at = now;
        if !focused || pointed_at {
            return;
        }
        // While it shows, a frame comes at least once a second. A longer time was spent out of sight.
        self.said.seconds += since.min(1.0);
        if self.said.seconds >= STAYS {
            self.announcement = None;
        }
        ui.ctx().request_repaint_after_secs((STAYS - self.said.seconds).clamp(0.0, 1.0) as f32);
    }
}
