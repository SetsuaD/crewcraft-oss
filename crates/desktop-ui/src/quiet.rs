//! Quiet hours, and pausing notifications for a while (T444, REQUIREMENTS 2.7).
//!
//! Owns: `QuietTimes` (what the person chose for this computer), when a quiet time ends, the file format it is kept in, and
//! the dialog that changes it with the button that opens it. Called by `lib.rs` (the button, the dialog) and by
//! `notifications.rs`, which asks for nothing during a quiet time. The app reads and writes the file (`quiet_file`); like
//! the rest of this crate nothing here does I/O or reads a clock.
//!
//! The times are this computer's, in its own time zone, and not the person's on every device: a phone in a pocket and a
//! computer at work are quiet at different hours.

use chrono::{DateTime, Days, NaiveTime, Timelike};
use crewcraft_client_core::notify::Quiet;
use crewcraft_strict_toml as toml;
use egui::{Button, Key, RichText, TextEdit, Ui};

use crate::{Clock, TOUCH_TARGET, Window, app_bar_button, live_label, scrolled, shown_time, touch_sized};

/// The largest file accepted.
pub const MAX_QUIET_BYTES: usize = 4 * 1024;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
/// "Until tomorrow" ends at this hour of the next day.
const MORNING: u32 = 8;

/// When this computer shows no notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietTimes {
    /// Whether there are quiet hours every day.
    pub on: bool,
    /// They start and end at these minutes after local midnight, below 1,440. A start after the end runs past midnight.
    pub from: u16,
    pub to: u16,
    /// Paused until this time in Unix milliseconds. 0, or a time that has passed: not paused.
    pub paused_until: u64,
}

impl Default for QuietTimes {
    /// No quiet hours; the ones offered are 22:00 to 07:00.
    fn default() -> Self {
        Self { on: false, from: 22 * 60, to: 7 * 60, paused_until: 0 }
    }
}

/// `ms` as the clock's time zone shows it, for its hour and its day.
pub(crate) fn local(clock: Clock, ms: u64) -> Option<DateTime<chrono::Utc>> {
    let shifted = ms.saturating_add_signed(i64::from((clock.offset_seconds)(ms)) * 1000);
    DateTime::from_timestamp_millis(i64::try_from(shifted).ok()?)
}

/// The time in Unix milliseconds at which the clock's time zone shows `shown`.
pub(crate) fn at_local(clock: Clock, shown: DateTime<chrono::Utc>) -> Option<u64> {
    let ms = u64::try_from(shown.timestamp_millis()).ok()?;
    // The zone's offset near then: a change of the clocks in between is counted.
    let near = ms.saturating_add_signed(-i64::from((clock.offset_seconds)(ms)) * 1000);
    Some(ms.saturating_add_signed(-i64::from((clock.offset_seconds)(near)) * 1000))
}

/// The next time after `after` at which a clock on the wall shows `minute`.
pub(crate) fn next(clock: Clock, after: u64, minute: u16) -> Option<u64> {
    let time = NaiveTime::from_hms_opt(u32::from(minute) / 60, u32::from(minute) % 60, 0)?;
    let today = local(clock, after)?.date_naive();
    (0..=2).find_map(|days| at_local(clock, today.checked_add_days(Days::new(days))?.and_time(time).and_utc()).filter(|at| *at > after))
}

impl QuietTimes {
    /// When the quiet time that `clock` is in ends; `None` when it is in none.
    pub fn ends(&self, clock: Clock) -> Option<u64> {
        let now = (clock.now_ms)();
        let hours = Quiet::new(self.from, self.to).filter(|_| self.on);
        let mut end = now;
        // A pause may end within quiet hours, and those may end within a longer pause: three turns see all of it.
        for _ in 0..3 {
            let within = |ms| hours.is_some_and(|hours| local(clock, ms).is_some_and(|at| hours.contains((at.hour() * 60 + at.minute()) as u16)));
            if self.paused_until > end {
                end = self.paused_until;
            } else if within(end)
                && let Some(later) = next(clock, end, self.to)
            {
                end = later;
            } else {
                break;
            }
        }
        (end > now).then_some(end)
    }

    /// The text of the file that keeps these times.
    pub fn to_file(&self) -> String {
        let on = if self.on { "yes" } else { "no" };
        let (from, to, until) = (time_text(self.from), time_text(self.to), self.paused_until);
        format!(
            "# When CrewCraft shows no notifications on this computer. Times are local, 00:00 to 23:59.\n[quiet-hours]\non = \"{on}\"\nfrom = \"{from}\"\nto = \"{to}\"\n\n# Paused until this time, in milliseconds since 1970 (UTC). 0: not paused.\n[paused]\nuntil = {until}\n"
        )
    }

    /// Read that file. A key that is missing has its default; anything unknown or out of range is refused with its line.
    pub fn from_file(text: &str) -> Result<Self, toml::Error> {
        let doc = toml::parse(text, MAX_QUIET_BYTES)?;
        doc.check_sections(&["quiet-hours", "paused"], &[])?;
        let bad = |line, key: &str, reason| toml::Error::BadValue { line, key: key.to_owned(), reason };
        let mut times = Self::default();
        if let Some(section) = doc.sections.get("quiet-hours") {
            section.check_keys("quiet-hours", &["on", "from", "to"])?;
            times.on = match section.opt_str("on")? {
                None | Some(("no", _)) => false,
                Some(("yes", _)) => true,
                Some((_, line)) => return Err(bad(line, "on", "\"yes\" or \"no\"")),
            };
            for (key, minute) in [("from", &mut times.from), ("to", &mut times.to)] {
                if let Some((text, line)) = section.opt_str(key)? {
                    *minute = parse_time(text).ok_or_else(|| bad(line, key, "a time like \"22:00\""))?;
                }
            }
        }
        if let Some(section) = doc.sections.get("paused") {
            section.check_keys("paused", &["until"])?;
            if let Some((until, line)) = section.opt_int("until")? {
                times.paused_until = u64::try_from(until).map_err(|_| bad(line, "until", "0 or more"))?;
            }
        }
        Ok(times)
    }
}

/// `minute` after midnight as `07:05`.
pub(crate) fn time_text(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// `7:05` or `07:05` as minutes after midnight.
pub fn parse_time(text: &str) -> Option<u16> {
    let (hour, minute) = text.trim().split_once(':')?;
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if !(1..=2).contains(&hour.len()) || minute.len() != 2 || !digits(hour) || !digits(minute) {
        return None;
    }
    let (hour, minute): (u16, u16) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

/// The dialog, and the times it changes.
#[derive(Default)]
pub(crate) struct QuietForm {
    /// Whether the app keeps the times: without that, nothing is offered.
    offered: bool,
    times: QuietTimes,
    /// The times changed and the app has not taken them yet.
    changed: bool,
    pub(crate) open: bool,
    /// What is written in the two boxes.
    from: String,
    to: String,
    focus_first: bool,
    focus_button: bool,
}

impl QuietForm {
    fn set(&mut self, times: QuietTimes) {
        self.changed |= times != self.times;
        self.times = times;
    }
}

impl Window {
    /// Keep quiet at `times`, which the app read from its file, and offer to change them.
    pub fn set_quiet_times(&mut self, times: QuietTimes) {
        self.quiet = QuietForm { offered: true, times, ..QuietForm::default() };
    }

    /// The times the person chose since the last call, for the app to keep.
    pub fn take_quiet_times(&mut self) -> Option<QuietTimes> {
        std::mem::take(&mut self.quiet.changed).then_some(self.quiet.times)
    }

    /// When the quiet time it is now ends, and how long that is from now, in milliseconds.
    pub(crate) fn quiet_until(&self) -> Option<(u64, u64)> {
        let clock = self.clock?;
        let end = self.quiet.times.ends(clock)?;
        Some((end, end.saturating_sub((clock.now_ms)())))
    }

    /// The button that opens the dialog, in the app bar or, `wide`, in the Account pane, where it also says until when it
    /// is quiet now.
    pub(crate) fn quiet_button(&mut self, ui: &mut Ui, wide: bool) {
        if !self.quiet.offered {
            return;
        }
        let label = match self.quiet_until() {
            Some((end, _)) if wide => format!("Quiet hours: on until {}", shown_time(self.clock, end)),
            None if wide => "Quiet hours".to_owned(),
            Some(_) => "Quiet: on".to_owned(),
            None => "Quiet".to_owned(),
        };
        let button = if wide {
            ui.add_sized([ui.available_width(), TOUCH_TARGET], Button::new(label))
        } else {
            app_bar_button(ui, 40.0, self.quiet.open, &label)
        };
        if std::mem::take(&mut self.quiet.focus_button) {
            button.request_focus();
        }
        if button.clicked() {
            self.open_quiet();
        }
    }

    pub(crate) fn open_quiet(&mut self) {
        let QuietTimes { from, to, .. } = self.quiet.times;
        (self.quiet.from, self.quiet.to) = (time_text(from), time_text(to));
        (self.quiet.open, self.quiet.focus_first) = (true, true);
    }

    pub(crate) fn quiet_offered(&self) -> bool {
        self.quiet.offered && self.clock.is_some()
    }

    pub(crate) fn quiet_paused(&self) -> bool {
        self.clock.is_some_and(|clock| self.quiet.times.paused_until > (clock.now_ms)())
    }

    /// Pause for an hour, or end the pause, and say so.
    pub(crate) fn pause_notifications(&mut self, pause: bool) {
        let Some(clock) = self.clock else { return };
        let paused_until = if pause { (clock.now_ms)().saturating_add(HOUR_MS) } else { 0 };
        self.quiet.set(QuietTimes { paused_until, ..self.quiet.times });
        self.announce(match self.quiet_until() {
            Some((end, _)) => format!("Quiet until {}.", shown_time(self.clock, end)),
            None => "Notifications are on.".to_owned(),
        });
    }

    /// The dialog, over whatever the window shows. Esc closes it.
    pub(crate) fn quiet_ui(&mut self, ui: &mut Ui) {
        let (true, Some(clock)) = (self.quiet.open, self.clock) else { return };
        let until = self.quiet_until();
        let form = &mut self.quiet;
        let mut times = form.times;
        let mut close = false;
        let dialog = egui::Modal::new(egui::Id::unique("crewcraft-quiet")).show(ui.ctx(), |ui| {
            ui.set_max_width((ui.ctx().content_rect().width() - 60.0).min(340.0));
            touch_sized(ui);
            scrolled(ui, |ui| {
            ui.heading("Quiet hours");
            let now = match until {
                Some((end, _)) => format!("Quiet until {}.", shown_time(Some(clock), end)),
                None => "Notifications are on.".to_owned(),
            };
            live_label(ui, "crewcraft-quiet-now", RichText::new(now).strong());
            ui.label("While it is quiet, this computer shows no notifications and does not ask for attention. Messages still arrive and are marked unread. An urgent message you have not read is told when the quiet time ends.");
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let now = (clock.now_ms)();
                let hour = ui.button("Pause for 1 hour");
                if std::mem::take(&mut form.focus_first) {
                    hour.request_focus();
                }
                if hour.clicked() {
                    times.paused_until = now.saturating_add(HOUR_MS);
                }
                if ui.button("Pause until tomorrow").clicked() {
                    let morning = local(clock, now)
                        .and_then(|at| at.date_naive().succ_opt()?.and_hms_opt(MORNING, 0, 0))
                        .and_then(|at| at_local(clock, at.and_utc()));
                    times.paused_until = morning.unwrap_or(now);
                }
                if ui.add_enabled(times.paused_until > now, Button::new("End the pause")).clicked() {
                    times.paused_until = 0;
                }
            });
            ui.add_space(8.0);
            ui.checkbox(&mut times.on, "Quiet hours every day");
            ui.horizontal(|ui| {
                for (label, text, minute) in [("From", &mut form.from, &mut times.from), ("To", &mut form.to, &mut times.to)] {
                    let label = ui.label(label);
                    ui.add(TextEdit::singleline(text).desired_width(60.0).char_limit(5)).labelled_by(label.id);
                    if let Some(written) = parse_time(text) {
                        *minute = written;
                    }
                }
            });
            let problem = if parse_time(&form.from).is_none() || parse_time(&form.to).is_none() {
                "Write a time like 22:00."
            } else if times.on && times.from == times.to {
                "Both times are the same, so no hours are quiet."
            } else {
                ""
            };
            live_label(ui, "crewcraft-quiet-problem", RichText::new(problem).color(ui.visuals().warn_fg_color));
            close = ui.button("Done").clicked();
            });
        });
        form.set(times);
        if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            form.open = false;
            form.focus_button = true;
        }
    }
}
