//! Reporting a message to the server's moderators, and what a moderator does with what was reported (task T486).
//!
//! Owns: the dialog that asks what is wrong with a message, and, for a moderator, the button and the dialog with the open
//! reports. The app says that the person is a moderator by sending the reports (`Update::Reports`), whenever they changed.
//! What the system shows when one comes is in `notifications.rs` (T517).

use crewcraft_client_core::reports::{Handle, MAX_REASON, Report, Reports as Listed};
use crewcraft_ui_model::Command;
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, Sense, TextEdit, Ui, vec2};

use crate::new_room::part;
use crate::{Action, PHONE_MAX_WIDTH, Screen, TOUCH_TARGET, Window, app_bar_button, focus_if, live_label, scrolled, shown_time};

/// A character is at most four bytes.
const MAX_REASON_CHARS: usize = MAX_REASON / 4;

/// The message the person reports.
struct Reporting {
    room: String,
    target: u64,
    reason: String,
    /// It was sent, and is not answered yet.
    sent: bool,
    says: String,
    focus: bool,
    opener: Option<Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Done,
    /// The Delete button of the report with this number.
    Delete(u64),
    /// The button that leaves its message alone after all.
    Keep(u64),
}

#[derive(Default)]
pub(crate) struct Reports {
    /// Whether messages can be reported.
    pub(crate) offered: bool,
    reporting: Option<Reporting>,
    /// What people reported. Nothing for whoever is no moderator.
    listed: Option<Listed>,
    /// The number of the newest report there was so far.
    newest: u64,
    open: bool,
    opener: Option<Id>,
    /// The button that opens them, where it was drawn last.
    button: Option<Id>,
    /// The report whose message is to be deleted, once the moderator says so again.
    deleting: Option<u64>,
    /// What the change that was sent does, until it is answered.
    sent: Option<&'static str>,
    says: String,
    focus_to: Option<Focus>,
}

impl Reports {
    pub(crate) fn dialog_open(&self) -> bool {
        self.open || self.reporting.is_some()
    }

    /// Whether the moderator has the reports in front of them.
    pub(crate) fn list_open(&self) -> bool {
        self.open
    }

    pub(crate) fn failed(&mut self, why: String) {
        self.sent = None;
        self.says = why;
    }
}

impl Window {
    /// Whether the person is a moderator.
    pub(crate) fn reports_listed(&self) -> bool {
        self.reports.listed.is_some()
    }

    pub(crate) fn reports_told(&mut self, listed: Option<Listed>) {
        let newest = listed.iter().flat_map(|listed| &listed.listed).map(|report| report.number).max().unwrap_or(0);
        let form = &mut self.reports;
        // What was there when they signed in is on the button.
        let came = newest > form.newest && form.listed.is_some();
        let from_others = |report: &Report| report.number > form.newest && !report.reporter.eq_ignore_ascii_case(&self.email);
        let news = came && listed.iter().flat_map(|listed| &listed.listed).any(from_others);
        form.newest = form.newest.max(newest);
        if listed.is_none() {
            form.open = false;
        }
        let none = listed.as_ref().is_none_or(|listed| listed.open == 0);
        form.listed = listed;
        if let Some(says) = form.sent.take() {
            form.says = says.to_owned();
            // The button that was pressed is gone with its report.
            (form.deleting, form.focus_to) = (None, Some(Focus::Done));
        } else if came {
            self.announce("A message was reported to the moderators.".to_owned());
        }
        if none {
            self.no_reports();
        } else if news {
            self.tell_report();
        }
    }

    /// The moderator chose the notification of a report (T517). `false` when they are none any more, or signed out.
    /// What they were doing in another dialog stays: then the button in the app bar says that there are reports.
    pub(crate) fn open_reports_notified(&mut self) -> bool {
        if self.screen() != Screen::Chat || !self.reports_listed() {
            return false;
        }
        if !self.dialog_open() && !self.go_to_open() {
            self.open_reports(self.reports.button);
        }
        true
    }

    /// The button that opens the reports: in the app bar, or `wide` in a phone's Account pane.
    pub(crate) fn reports_button(&mut self, ui: &mut Ui, wide: bool) {
        let Some(listed) = &self.reports.listed else { return };
        let label = if listed.open == 0 { "Reports".to_owned() } else { format!("Reports: {}", listed.open) };
        let button = if wide {
            ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new(label))
        } else {
            app_bar_button(ui, 40.0, self.reports.open, &label)
        };
        self.reports.button = Some(button.id);
        if button.clicked() {
            self.open_reports(Some(button.id));
        }
    }

    pub(crate) fn open_reports(&mut self, opener: Option<Id>) {
        let form = &mut self.reports;
        (form.open, form.opener, form.deleting, form.focus_to) = (true, opener, None, Some(Focus::Done));
        form.says.clear();
    }

    pub(crate) fn open_report(&mut self, room: &str, target: u64, opener: Id) {
        let (room, opener) = (room.to_owned(), Some(opener));
        self.reports.reporting = Some(Reporting { room, target, reason: String::new(), sent: false, says: String::new(), focus: true, opener });
    }

    /// The server took the report, or why it did not.
    pub(crate) fn reported(&mut self, answer: Result<(), String>) {
        let Some(form) = self.reports.reporting.as_mut().filter(|form| form.sent) else { return };
        match answer {
            Ok(()) => {
                let opener = form.opener.take();
                self.reports.reporting = None;
                self.give_focus_back(opener);
                self.announce("The message is reported to the moderators.".to_owned());
            }
            Err(why) => (form.sent, form.says) = (false, why),
        }
    }

    /// The dialogs, over whatever the window shows. Esc closes them, or the question in one first.
    pub(crate) fn reports_ui(&mut self, ui: &mut Ui) {
        self.report_ui(ui);
        self.listed_ui(ui);
    }

    fn report_ui(&mut self, ui: &mut Ui) {
        let Some(form) = &mut self.reports.reporting else { return };
        let (mut send, mut close) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-report");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
                ui.heading("Report this message");
                ui.label(
                "The moderators of this server get a copy of the message, your name, and what you write here. Whoever wrote the message is not told.",
            );
                ui.add_space(8.0);
                let label = ui.label("What is wrong with it? (optional)");
                let reason = TextEdit::multiline(&mut form.reason).char_limit(MAX_REASON_CHARS).desired_rows(3).desired_width(f32::INFINITY);
                let reason = ui.add(reason).labelled_by(label.id);
                if std::mem::take(&mut form.focus) {
                    reason.request_focus();
                }
                live_label(ui, "crewcraft-report-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
                ui.horizontal_wrapped(|ui| {
                    send = ui.add_enabled(!form.sent, Button::new("Send report")).clicked();
                    close = ui.button("Cancel").clicked();
                });
            });
        });
        if send {
            form.sent = true;
            form.says.clear();
            let (room, target, reason) = (form.room.clone(), form.target, form.reason.trim().to_owned());
            self.actions.push(Action::Room(Command::Report { room, target, reason }));
        } else if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            let opener = form.opener.take();
            self.reports.reporting = None;
            self.give_focus_back(opener);
        }
    }

    fn listed_ui(&mut self, ui: &mut Ui) {
        let clock = self.clock;
        let looks_into = self.looks_into();
        let Reports { open: true, listed: Some(listed), deleting, says, focus_to, .. } = &mut self.reports else { return };
        let mut wanted = None;
        let (mut close, mut look) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-reports");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(520.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.heading("Reported messages");
            live_label(ui, "crewcraft-reports-says", RichText::new(&*says));
            let height = (screen.y - 170.0).max(80.0);
            let list = ScrollArea::vertical().id_salt("reports").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
            list.show(ui, |ui| {
                if listed.listed.is_empty() {
                    ui.label("There are no open reports.");
                }
                for report in &listed.listed {
                    part(ui, ("report", &report.number.to_string()), |ui| {
                        wanted =
                            one_ui(ui, report, *deleting == Some(report.number), focus_to, shown_time(clock, report.reported_ms)).or(wanted.take());
                    });
                }
                let more = usize::try_from(listed.open).unwrap_or(usize::MAX).saturating_sub(listed.listed.len());
                if more > 0 {
                    ui.label(format!("{more} more come after these."));
                }
            });
            ui.horizontal(|ui| {
                let done = ui.button("Done");
                focus_if(focus_to, Focus::Done, &done);
                close = done.clicked();
                look = looks_into && ui.button("Look into any room").clicked();
            });
        });
        let escape = dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        let form = &mut self.reports;
        match wanted {
            Some(Wanted::Ask(number)) => (form.deleting, form.focus_to) = (Some(number), Some(Focus::Keep(number))),
            Some(Wanted::Keep(number)) => (form.deleting, form.focus_to) = (None, Some(Focus::Delete(number))),
            // One at a time: its answer is what the dialog says next.
            Some(Wanted::Do(handle, number)) if form.sent.is_none() => {
                form.says.clear();
                form.sent = Some(if handle == Handle::Delete { "The message is deleted." } else { "The report is closed." });
                self.actions.push(Action::Room(Command::HandleReport { handle, number }));
            }
            Some(Wanted::Do(..)) | None => {}
        }
        let form = &mut self.reports;
        if look {
            form.open = false;
            let opener = form.opener.take();
            self.open_look_into(opener);
            return;
        }
        if escape && let Some(number) = form.deleting.take() {
            form.focus_to = Some(Focus::Delete(number));
        } else if close || escape {
            form.open = false;
            let opener = form.opener.take();
            self.give_focus_back(opener);
        }
    }
}

/// What the moderator pressed.
enum Wanted {
    Ask(u64),
    Keep(u64),
    Do(Handle, u64),
}

/// One report, with what can be done about it. `asking`: whether its message is to be deleted.
fn one_ui(ui: &mut Ui, report: &Report, asking: bool, focus_to: &mut Option<Focus>, at: String) -> Option<Wanted> {
    let Report { number, room, deletable, author, reporter, text, reason, .. } = report;
    let mut wanted = None;
    let place = if room.is_empty() { "a direct message".to_owned() } else { room.clone() };
    ui.add_space(6.0);
    ui.add(Label::new(RichText::new(format!("{author} in {place}")).strong()).wrap());
    // Tab reaches it, so that the list scrolls by keyboard.
    let said = ui.add(Label::new(text).wrap().sense(Sense::focusable_noninteractive()));
    if said.gained_focus() {
        said.scroll_to_me(None);
    }
    let why = if reason.is_empty() { ".".to_owned() } else { format!(": {reason}") };
    ui.add(Label::new(RichText::new(format!("Reported by {reporter}, {at}{why}")).weak()).wrap());
    if !deletable {
        ui.add(Label::new("The message is deleted already, or is in an archive that cannot be changed.").wrap());
    }
    if asking {
        ui.label("Delete this message for everyone?");
    }
    ui.horizontal_wrapped(|ui| {
        // Its name says which report it is of.
        let button = |ui: &mut Ui, text: &str| {
            let button = ui.button(text);
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: {author}, report {number}")));
            button
        };
        if asking {
            let keep = button(ui, "Keep");
            focus_if(focus_to, Focus::Keep(*number), &keep);
            if keep.clicked() {
                wanted = Some(Wanted::Keep(*number));
            }
            if button(ui, "Delete").clicked() {
                wanted = Some(Wanted::Do(Handle::Delete, *number));
            }
            return;
        }
        if button(ui, "Close the report").clicked() {
            wanted = Some(Wanted::Do(Handle::Close, *number));
        }
        if *deletable {
            let delete = button(ui, "Delete the message");
            focus_if(focus_to, Focus::Delete(*number), &delete);
            if delete.clicked() {
                wanted = Some(Wanted::Ask(*number));
            }
        }
    });
    ui.add_space(6.0);
    wanted
}
