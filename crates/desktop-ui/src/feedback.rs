//! Telling the people who make or run CrewCraft what does not work or what would be better (task T506).
//!
//! Owns: the Feedback button and its dialog, with what the person wrote until it is sent or they sign out. The button is
//! there once the app says that the server passes feedback on (`Update::FeedbackOffered`). A picture of the window is taken
//! before the dialog covers it, stays in this window, and is sent only when the person asks for that and sees it.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use crewcraft_client_core::feedback::{Feedback as Sent, Kind, MAX_DETAILS, MAX_TITLE, Severity};
use egui::{Align2, Button, ColorImage, Id, Image, Key, Label, RichText, ScrollArea, TextEdit, TextureHandle, Ui, vec2};

use crate::{Action, PHONE_MAX_WIDTH, PhonePane, TOUCH_TARGET, Window, app_bar_button, focus_if, list_height, live_label, scrolled};

/// A character is at most four bytes.
const TITLE_CHARS: usize = MAX_TITLE / 4;
const DETAILS_CHARS: usize = MAX_DETAILS / 4;
/// How high the picture is shown at most.
const PREVIEW_HEIGHT: f32 = 160.0;
/// In how many frames the window is still drawn without the dialog: the one that asks for its picture, and the one after.
const UNCOVERED: u8 = 2;
/// The page of a phone that has the button.
const ACCOUNT: &str = "Account";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Title,
    Details,
    Send,
    Done,
}

#[derive(Default)]
pub(crate) struct Feedback {
    /// Whether the server passes feedback on.
    pub(crate) offered: bool,
    pub(crate) open: bool,
    /// The frames in which the window is still drawn without the dialog, for its picture.
    uncovered: u8,
    /// The part of the app the person was in.
    place: &'static str,
    idea: bool,
    severity: Option<Severity>,
    title: String,
    details: String,
    /// Brings the picture of the window once it is taken.
    coming: Option<Receiver<Arc<ColorImage>>>,
    /// The window as it was, and what shows it here.
    picture: Option<(Arc<ColorImage>, Option<TextureHandle>)>,
    with_picture: bool,
    /// It was sent, and is not answered yet.
    sent: bool,
    /// It arrived; the number it was given there.
    arrived: Option<String>,
    says: String,
    focus_to: Option<Focus>,
    opener: Option<Id>,
}

impl Window {
    /// The button that opens the dialog, in the app bar or, `wide`, in a phone's Account pane.
    pub(crate) fn feedback_button(&mut self, ui: &mut Ui, wide: bool) {
        if !self.feedback.offered {
            return;
        }
        let button = if wide {
            ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new("Feedback"))
        } else {
            app_bar_button(ui, 40.0, self.feedback.open, "Feedback")
        };
        if button.clicked() {
            self.open_feedback(Some(button.id));
        }
    }

    pub(crate) fn open_feedback(&mut self, opener: Option<Id>) {
        let place = self.area_shown();
        let form = &mut self.feedback;
        (form.open, form.uncovered, form.place, form.opener) = (true, UNCOVERED, place, opener);
        (form.arrived, form.focus_to) = (None, Some(Focus::Title));
        (form.picture, form.coming, form.with_picture) = (None, None, false);
        form.says.clear();
    }

    /// The part of the app that shows. Never a name of a room or a person.
    fn area_shown(&self) -> &'static str {
        if self.activity_filter.is_some() {
            "Activity"
        } else if self.calendar.open {
            "Calendar"
        } else if self.saved_view {
            "Saved"
        } else if self.files_view.is_some() {
            "Files"
        } else if self.calls_page.open {
            "Calls"
        } else if self.phone_pane == PhonePane::Account {
            ACCOUNT
        } else {
            "Chat"
        }
    }

    /// What became of the feedback: the number it was given, or why it did not arrive.
    pub(crate) fn feedback_answered(&mut self, answer: Result<String, String>) {
        let form = &mut self.feedback;
        if !std::mem::take(&mut form.sent) {
            return;
        }
        match answer {
            Ok(number) => {
                let offered = form.offered;
                let (open, opener) = (form.open, form.opener.take());
                *form = Feedback { offered, open, opener, arrived: Some(number), focus_to: Some(Focus::Done), ..Feedback::default() };
                if !open {
                    self.announce("Your feedback was sent. Thank you.".to_owned());
                }
            }
            Err(why) if form.open => (form.says, form.focus_to) = (why, Some(Focus::Send)),
            Err(why) => self.notice = Some(format!("Your feedback was not sent. {why}")),
        }
    }

    /// The dialog, over whatever the window shows. Esc closes it; what was written is there when it is opened again.
    pub(crate) fn feedback_ui(&mut self, ui: &mut Ui) {
        let form = &mut self.feedback;
        if !form.open {
            return;
        }
        if let Some(picture) = form.coming.as_ref().and_then(|coming| coming.try_recv().ok()) {
            (form.picture, form.coming) = (Some((picture, None)), None);
        }
        if form.uncovered > 0 {
            // The next frame is the one it shows. On a phone the button is on the Account page, which is not what it is about.
            if form.uncovered == UNCOVERED && form.place != ACCOUNT {
                let (send, coming) = channel();
                let ctx = ui.ctx().clone();
                ui.ctx().request_screenshot(move |picture| {
                    // Nobody waits for it when the dialog was closed or asked for another one.
                    if send.send(picture).is_ok() {
                        ctx.request_repaint();
                    }
                });
                form.coming = Some(coming);
            }
            form.uncovered -= 1;
            ui.ctx().request_repaint();
            return;
        }
        let (mut send, mut close) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let phone = screen.x < PHONE_MAX_WIDTH;
        let id = Id::unique("crewcraft-feedback");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(480.0));
            if phone {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
                ui.heading("Send feedback");
                if let Some(number) = &form.arrived {
                    let number = if number.is_empty() { String::new() } else { format!(" Its number is {number}.") };
                    live_label(ui, "crewcraft-feedback-says", RichText::new(format!("Your feedback was sent. Thank you.{number}")));
                    let done = ui.button("Done");
                    focus_if(&mut form.focus_to, Focus::Done, &done);
                    close = done.clicked();
                    return;
                }
                let height = list_height(ui, 170.0);
                ScrollArea::vertical().id_salt("feedback").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    form.fields(ui);
                });
                live_label(ui, "crewcraft-feedback-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
                ui.horizontal_wrapped(|ui| {
                    let button = ui.add_enabled(!form.sent, Button::new("Send it"));
                    focus_if(&mut form.focus_to, Focus::Send, &button);
                    send = button.clicked();
                    close = ui.button("Cancel").clicked();
                });
            });
        });
        if send && let Some((feedback, picture)) = form.take_sent() {
            self.actions.push(Action::SendFeedback { feedback, picture });
        } else if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            (form.open, form.arrived, form.picture) = (false, None, None);
            let opener = form.opener.take();
            self.give_focus_back(opener);
        }
    }
}

impl Feedback {
    fn fields(&mut self, ui: &mut Ui) {
        ui.add(
            Label::new(
                "It goes to the people who look after CrewCraft for this server, with your name, the version of the app and the system it runs on.",
            )
            .wrap(),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.idea, false, "Something does not work");
            ui.radio_value(&mut self.idea, true, "I have an idea");
        });
        if !self.idea {
            ui.add_space(4.0);
            ui.label("How much does it get in the way?");
            let severity = self.severity.get_or_insert(Severity::Annoying);
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(severity, Severity::Little, "A little");
                ui.radio_value(severity, Severity::Annoying, "It is annoying");
                ui.radio_value(severity, Severity::StopsMe, "I cannot do my work");
                ui.radio_value(severity, Severity::StopsAll, "Nobody can use it");
            });
        }
        ui.add_space(8.0);
        let label = ui.label("In a few words");
        let title = ui.add(TextEdit::singleline(&mut self.title).char_limit(TITLE_CHARS).desired_width(f32::INFINITY));
        focus_if(&mut self.focus_to, Focus::Title, &title.labelled_by(label.id));
        ui.add_space(4.0);
        let label = ui.label(if self.idea { "What would you like, and why?" } else { "What happened, and what did you expect?" });
        let details = TextEdit::multiline(&mut self.details).char_limit(DETAILS_CHARS).desired_rows(4).desired_width(f32::INFINITY);
        focus_if(&mut self.focus_to, Focus::Details, &ui.add(details).labelled_by(label.id));
        let Some((picture, texture)) = &mut self.picture else { return };
        ui.add_space(4.0);
        ui.checkbox(&mut self.with_picture, "Send a picture of the window with it");
        if !self.with_picture {
            return;
        }
        ui.add(Label::new("This is the window as it was. Whoever reads your feedback sees everything in the picture, messages too.").wrap());
        let texture =
            texture.get_or_insert_with(|| ui.ctx().load_texture("crewcraft-feedback", ColorImage::clone(picture), egui::TextureOptions::LINEAR));
        let size = texture.resolution_vec2();
        let scale = (ui.available_width() / size.x).min(PREVIEW_HEIGHT / size.y).min(1.0);
        ui.add(Image::new((texture.id(), size * scale)).alt_text("Picture of the window"));
    }

    /// What goes to the server, or `None` when something is missing, which the dialog then says.
    fn take_sent(&mut self) -> Option<(Sent, Option<Arc<ColorImage>>)> {
        let (title, details) = (self.title.trim().to_owned(), self.details.trim().to_owned());
        for (written, says, focus) in [
            (&title, "Say in a few words what it is about.", Focus::Title),
            (&details, "Say a little more about it, so that somebody can do something with it.", Focus::Details),
        ] {
            if written.is_empty() {
                (self.says, self.focus_to) = (says.to_owned(), Some(focus));
                return None;
            }
        }
        self.sent = true;
        self.says = "Sending...".to_owned();
        let kind = if self.idea { Kind::Idea } else { Kind::Problem(self.severity.unwrap_or(Severity::Annoying)) };
        let place = self.place.to_owned();
        let picture = self.picture.as_ref().filter(|_| self.with_picture).map(|(picture, _)| Arc::clone(picture));
        // The app knows its version and system, and makes the picture a file.
        Some((Sent { kind, title, details, place, version: String::new(), platform: String::new(), picture: Vec::new() }, picture))
    }
}
