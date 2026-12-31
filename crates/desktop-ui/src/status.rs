//! Who is there (T481, REQUIREMENTS 2.3): what the people around the person show, and the dialog for what they show
//! themself.
//!
//! Owns: `Status` (what the worker last said), the words and the mark for each state, the line under a direct message's
//! heading, and the dialog with the button that opens it. Called by `lib.rs`, and by the room list, Members and Calls for the
//! mark. `notifications.rs`, `ring.rs` and `guest_lobby.rs` ask `held_back` before they ask for attention: Do not disturb
//! holds that back on every device, quiet hours (`quiet.rs`) on this computer.
//!
//! The mark is another shape for each state, not only another colour, and the state is always said in words too.

use std::collections::BTreeMap;

use crewcraft_client_core::presence::{Choice, MAX_STATUS_CHARS, Presence, Shown, State};
use crewcraft_ui_model::Command;
use egui::{Align2, Button, Color32, Event, Id, Key, Label, Rect, RichText, ScrollArea, Sense, Shape, Stroke, TextEdit, TextWrapMode, Ui, vec2};

use crate::appearance::Appearance;
use crate::{Action, Clock, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, list_height, live_label, scrolled, shown_time};

/// The app is told of use at most this often, in seconds.
const USE_EVERY: f64 = 20.0;
const MARK: f32 = 14.0;

/// `state` in words.
pub fn state_words(state: State) -> &'static str {
    match state {
        State::Available => "Available",
        State::Busy => "Busy",
        State::DoNotDisturb => "Do not disturb",
        State::BeRightBack => "Be right back",
        State::Away => "Away",
        State::Offline => "Offline",
        State::InCall => "In a call",
        State::NotYet => "Not signed in yet",
    }
}

/// `choice` in words, as the person chooses it.
pub fn choice_words(choice: Choice) -> &'static str {
    match choice {
        Choice::Automatic => "Automatic",
        Choice::Available => "Available",
        Choice::Busy => "Busy",
        Choice::DoNotDisturb => "Do not disturb",
        Choice::BeRightBack => "Be right back",
        Choice::Away => "Appear away",
        Choice::Offline => "Appear offline",
    }
}

/// What it does, where its name does not say so.
fn explained(choice: Choice) -> &'static str {
    match choice {
        Choice::Automatic => "available, away after 5 minutes without use, in a call during one",
        Choice::DoNotDisturb => "no notifications and no ringing on any of your devices",
        Choice::Offline => "you still get everything",
        _ => "",
    }
}

/// What `shown` says in one line: the state and what the person wrote.
pub fn shown_words(shown: &Shown) -> String {
    let state = state_words(shown.state);
    if shown.text.is_empty() { state.to_owned() } else { format!("{state}: {}", shown.text) }
}

/// A theme's colours for the marks, in light and in dark: available, busy, away and offline.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MarkColors([[Color32; 4]; 2]);

impl Appearance {
    pub(crate) fn mark_colors(&self) -> Option<MarkColors> {
        let theme = self.theme.as_ref()?;
        let of = |variant| {
            ["presence-available", "presence-busy", "presence-away", "presence-offline"].map(|token| crate::appearance::color(theme, variant, token))
        };
        Some(MarkColors([of(crewcraft_theme::Variant::Light), of(crewcraft_theme::Variant::Dark)]))
    }
}

/// When a choice ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Ends {
    #[default]
    Never,
    /// As it was set before, at this time.
    At(u64),
    Minutes(u32),
    Tonight,
}

impl Ends {
    /// The minutes to ask the server for.
    fn minutes(self, clock: Option<Clock>) -> u32 {
        let until = |at: u64, clock: Clock| u32::try_from(at.saturating_sub((clock.now_ms)()).div_ceil(60_000)).unwrap_or(0).max(1);
        match (self, clock) {
            (Self::Minutes(minutes), _) => minutes,
            (Self::At(at), Some(clock)) => until(at, clock),
            (Self::Tonight, Some(clock)) => crate::quiet::next(clock, (clock.now_ms)(), 0).map_or(0, |midnight| until(midnight, clock)),
            _ => 0,
        }
    }
}

#[derive(Default)]
pub(crate) struct Status {
    pub(crate) offered: bool,
    /// `None` while nothing is known, such as without a connection: then nobody has a mark.
    pub(crate) now: Option<Presence>,
    people: BTreeMap<String, Shown>,
    pub(crate) colors: Option<MarkColors>,
    /// When the app was last told that the person uses it, in egui's seconds.
    told_use: Option<f64>,
    pub(crate) open: bool,
    opener: Option<Id>,
    choice: Choice,
    text: String,
    ends: Ends,
    /// Whether the person shows and sees read receipts, where the server has them (T485).
    receipts: Option<bool>,
    /// It was sent, and is not answered yet.
    sent: bool,
    says: String,
    focus: bool,
}

/// Whoever the server does not list.
static GONE: Shown = Shown { state: State::Offline, text: String::new(), until_ms: 0 };

impl Status {
    pub(crate) fn told(&mut self, now: Option<Presence>) {
        self.people = now.iter().flat_map(|now| &now.people).map(|(person, shown)| (person.to_lowercase(), shown.clone())).collect();
        self.now = now;
    }

    pub(crate) fn signed_out(&self) -> Self {
        Self { colors: self.colors, ..Self::default() }
    }

    /// What `person` shows, if that is known.
    /// Whether the server said something of `person`, who is there or was.
    pub(crate) fn tells_of(&self, person: &str) -> bool {
        self.people.contains_key(&person.to_lowercase())
    }

    pub(crate) fn of(&self, person: &str, me: &str) -> Option<&Shown> {
        let now = self.now.as_ref()?;
        if person.eq_ignore_ascii_case(me) {
            return Some(&now.own);
        }
        Some(self.people.get(&person.to_lowercase()).unwrap_or(&GONE))
    }

    /// Draw the mark of `state`, in a place `height` high. It says nothing to a screen reader: words beside it do.
    pub(crate) fn mark(&self, ui: &mut Ui, state: State, height: f32) {
        let (place, response) = ui.allocate_exact_size(vec2(MARK, height), Sense::hover());
        let area = Rect::from_center_size(place.center(), vec2(MARK, MARK));
        let dark = ui.visuals().dark_mode;
        let index = match state {
            State::Available => 0,
            State::Busy | State::DoNotDisturb | State::InCall => 1,
            State::BeRightBack | State::Away => 2,
            State::Offline | State::NotYet => 3,
        };
        let color = self.colors.map_or(ui.visuals().text_color(), |colors| colors.0[usize::from(dark)][index]);
        let (center, line) = (area.center(), Stroke::new(1.8, ui.visuals().panel_fill));
        let at = |x: f32, y: f32| center + vec2(x, y);
        let painter = ui.painter();
        match state {
            State::Offline => {
                painter.circle_stroke(center, 4.5, Stroke::new(2.0, color));
            }
            State::NotYet => {
                painter.line_segment([at(-4.5, 0.0), at(4.5, 0.0)], Stroke::new(2.0, color));
            }
            State::InCall => {
                painter.add(Shape::convex_polygon(vec![at(-6.5, 0.0), at(0.0, -6.5), at(6.5, 0.0), at(0.0, 6.5)], color, Stroke::NONE));
            }
            State::Busy => {
                painter.rect_filled(area.shrink(2.0), 2.0, color);
            }
            State::Available | State::DoNotDisturb | State::BeRightBack | State::Away => {
                painter.circle_filled(center, 5.5, color);
            }
        }
        match state {
            State::Available => {
                painter.line(vec![at(-2.7, 0.2), at(-0.7, 2.2), at(2.8, -1.8)], line);
            }
            State::DoNotDisturb => {
                painter.line_segment([at(-3.0, 0.0), at(3.0, 0.0)], line);
            }
            State::BeRightBack | State::Away => {
                painter.line(vec![at(0.0, -3.2), at(0.0, 0.4), at(2.4, 1.8)], line);
            }
            State::Busy | State::Offline | State::NotYet | State::InCall => {}
        }
        response.on_hover_text(state_words(state));
    }
}

/// `text` as a status line may be: one line, without characters that change how the rest is shown.
pub(crate) fn cleaned(text: &str) -> String {
    let shown: String = text.chars().filter(|character| !crewcraft_proto::room_details::hidden(*character)).collect();
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Window {
    /// Tell the app now and then that the person uses it.
    pub(crate) fn say_in_use(&mut self, ui: &Ui) {
        let used = |event: &Event| !matches!(event, Event::WindowFocused(_) | Event::PointerGone);
        let (now, used) = ui.input(|input| (input.time, input.events.iter().any(used)));
        if self.status.offered && used && self.status.told_use.is_none_or(|told| now - told >= USE_EVERY) {
            self.status.told_use = Some(now);
            self.actions.push(Action::Room(Command::InUse));
        }
    }

    /// What the other person of the direct message `room` shows, if it is one and that is known.
    pub(crate) fn shown_in(&self, room: &str) -> Option<&Shown> {
        let person = self.room_labels.get(room).filter(|label| label.contains('@'))?;
        self.status.of(person, &self.email)
    }

    /// Under the heading of a direct message: what the other person shows.
    pub(crate) fn status_line(&self, ui: &mut Ui, room: &str) {
        let Some(shown) = self.shown_in(room) else { return };
        ui.horizontal(|ui| {
            self.status.mark(ui, shown.state, MARK);
            let until = if shown.until_ms == 0 { String::new() } else { format!(" (until {})", shown_time(self.clock, shown.until_ms)) };
            ui.add(Label::new(format!("{}{until}", shown_words(shown))).truncate());
        });
    }

    /// Whether anything that would take the person's attention waits, and for how many milliseconds more at most.
    pub(crate) fn held_back(&self) -> Option<u64> {
        let quiet = self.quiet_until().map(|(_, left)| left);
        let now = self.clock.map_or(0, |clock| (clock.now_ms)());
        let disturb = self.status.now.as_ref().filter(|status| status.choice == Choice::DoNotDisturb).map(|status| status.own.until_ms);
        // A choice with an end that passed is none, whether or not the server was asked since.
        let disturb = disturb.filter(|until| *until == 0 || *until > now).map(|until| if until == 0 { u64::MAX } else { until - now });
        quiet.max(disturb)
    }

    /// Whether the person can choose a status now.
    pub(crate) fn status_known(&self) -> bool {
        self.status.offered && self.status.now.is_some()
    }

    /// The button that opens the dialog and says what others see: in the title bar, or `wide` in a phone's Account pane.
    /// What the button to the person's status says, once the status is known.
    pub(crate) fn status_button_text(&self) -> Option<String> {
        let own = self.status.now.as_ref().map(|now| &now.own).filter(|_| self.status.offered)?;
        let away = if self.away_now() { ", out of office" } else { "" };
        Some(format!("Status: {}{away}", state_words(own.state)))
    }

    pub(crate) fn status_button(&mut self, ui: &mut Ui, wide: bool) {
        let Some(text) = self.status_button_text() else { return };
        let button = Button::new(text);
        let button = if wide { ui.add_sized([ui.available_width(), TOUCH_TARGET], button) } else { ui.add(button) };
        if button.clicked() {
            self.open_status(Some(button.id));
        }
    }

    pub(crate) fn open_status(&mut self, opener: Option<Id>) {
        let Some(now) = &self.status.now else { return };
        let ends = if now.own.until_ms == 0 { Ends::Never } else { Ends::At(now.own.until_ms) };
        let (choice, text) = (now.choice, now.own.text.clone());
        let form = &mut self.status;
        (form.open, form.opener, form.focus, form.sent) = (true, opener, true, false);
        (form.choice, form.text, form.ends) = (choice, text, ends);
        form.receipts = self.receipts.read.as_ref().filter(|_| self.receipts.offered).map(|read| read.on);
        form.says.clear();
    }

    /// The server took the status, or why it did not.
    pub(crate) fn status_set(&mut self, answer: Result<(), String>) {
        if !std::mem::take(&mut self.status.sent) {
            return;
        }
        match answer {
            Ok(()) => {
                self.announce(format!("Your status is set: {}.", choice_words(self.status.choice)));
                self.close_status();
            }
            Err(why) => self.status.says = why,
        }
    }

    fn close_status(&mut self) {
        self.status.open = false;
        let opener = self.status.opener.take();
        self.give_focus_back(opener);
    }

    /// The dialog, over whatever the window shows. Esc closes it and changes nothing.
    pub(crate) fn status_ui(&mut self, ui: &mut Ui) {
        if !self.status.open {
            return;
        }
        let clock = self.clock;
        let had = self.status.now.as_ref().map_or(0, |now| now.own.until_ms);
        let (absences, hours) = (self.absence_known(), self.work_hours_known());
        let form = &mut self.status;
        let (mut save, mut close, mut away, mut work) = (false, false, false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-status");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
                ui.heading("Your status");
                ui.label("Everybody you share a room with sees it.");
                let height = list_height(ui, 190.0);
                let all = ScrollArea::vertical().id_salt("status").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
                all.show(ui, |ui| {
                    for choice in Choice::ALL {
                        let does = explained(choice);
                        let text = if does.is_empty() { choice_words(choice).to_owned() } else { format!("{}: {does}", choice_words(choice)) };
                        let radio = ui.radio(form.choice == choice, text);
                        if form.focus && form.choice == choice {
                            radio.request_focus();
                            form.focus = false;
                        }
                        if radio.gained_focus() {
                            radio.scroll_to_me(None);
                        }
                        if radio.clicked() {
                            form.choice = choice;
                        }
                    }
                    ui.add_space(8.0);
                    let label = ui.label("Status message");
                    let line = TextEdit::singleline(&mut form.text).char_limit(MAX_STATUS_CHARS).desired_width(f32::INFINITY);
                    let line = ui.add(line.hint_text("Such as: back at two")).labelled_by(label.id);
                    save |= line.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                    ui.add_space(8.0);
                    ui.label("Back to Automatic, without the message");
                    ui.horizontal_wrapped(|ui| {
                        let mut ends = vec![(Ends::Never, "When I change it".to_owned())];
                        if had != 0 && clock.is_some() {
                            ends.push((Ends::At(had), format!("At {}", shown_time(clock, had))));
                        }
                        ends.extend(
                            [(30, "In 30 minutes"), (60, "In 1 hour"), (240, "In 4 hours")]
                                .map(|(minutes, text)| (Ends::Minutes(minutes), text.to_owned())),
                        );
                        ends.extend(clock.map(|_| (Ends::Tonight, "At midnight".to_owned())));
                        for (when, text) in ends {
                            let radio = ui.radio(form.ends == when, text);
                            if radio.gained_focus() {
                                radio.scroll_to_me(None);
                            }
                            if radio.clicked() {
                                form.ends = when;
                            }
                        }
                    });
                    if let Some(on) = &mut form.receipts {
                        ui.add_space(8.0);
                        let text = "Read receipts: others see which messages I have read, and I see which of mine they have";
                        let choice = ui.checkbox(on, text);
                        if choice.gained_focus() {
                            choice.scroll_to_me(None);
                        }
                    }
                });
                live_label(ui, "crewcraft-status-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
                ui.horizontal_wrapped(|ui| {
                    save |= ui.add_enabled(!form.sent, Button::new("Save")).clicked();
                    close = ui.button("Cancel").clicked();
                    away = absences && ui.button("Out of office...").clicked();
                    work = hours && ui.button("Working hours...").clicked();
                });
            });
        });
        close |= dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        if away {
            self.status.open = false;
            let opener = self.status.opener.take();
            self.open_absence(opener);
        } else if work {
            self.status.open = false;
            let opener = self.status.opener.take();
            self.open_work_hours(opener);
        } else if close {
            self.close_status();
        } else if save && !form.sent {
            form.sent = true;
            form.says.clear();
            let minutes = form.ends.minutes(clock);
            let had = self.receipts.read.as_ref().map(|read| read.on);
            if let Some(on) = form.receipts.filter(|on| Some(*on) != had) {
                self.actions.push(Action::Room(Command::SetReceipts { on }));
            }
            self.actions.push(Action::Room(Command::SetStatus { choice: form.choice, text: cleaned(&form.text), minutes }));
        }
    }

    /// A row `height` high that begins with the mark of `state`, if there is one: `add` draws the rest beside it.
    pub(crate) fn with_mark<R>(&self, ui: &mut Ui, state: Option<State>, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
        let Some(state) = state else { return add(ui) };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
            self.status.mark(ui, state, height);
            add(ui)
        })
        .inner
    }
}
