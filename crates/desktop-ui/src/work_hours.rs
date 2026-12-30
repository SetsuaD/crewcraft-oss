//! When people work (task T559): what others are told outside somebody's working hours, before they write to them, and the
//! dialog in which the person gives their own.
//!
//! Owns: `Working`, when somebody works next, the words for hours, the notice above the message box, and the dialog. Called by
//! `lib.rs`, `status` (the button that opens the dialog), `members` and `go_to`. Calls: `Command::SetWorkHours`.
//!
//! Hours are days and times where the person is, with how far their clock is from UTC when their app last said so. They are
//! said in words with the time there; when somebody works next is said in the reader's own time.

use chrono::{DateTime, Datelike, Days, Utc};
use crewcraft_client_core::work_hours::{AllHours, Hours};
use crewcraft_ui_model::Command;
use egui::{Align2, Button, Id, Key, RichText, TextEdit, Ui, vec2};

use crate::quiet::{parse_time, time_text};
use crate::{Action, Clock, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, live_label, scrolled, shown_time};

const MINUTE_MS: u64 = 60_000;
const DAY_MINUTES: u16 = 24 * 60;
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
/// What the dialog offers a person who gave none: Monday to Friday, 08:00 to 17:00.
pub(crate) const USUAL: Hours = Hours { days: 0b1_1111, from: 8 * 60, to: 17 * 60, offset: 0 };
/// The most people whose hours are said at once.
const MOST_SAID: usize = 3;

#[derive(Default)]
pub(crate) struct Working {
    /// `None` while nothing is known, as from a server that does not keep them.
    now: Option<AllHours>,
    pub(crate) open: bool,
    opener: Option<Id>,
    days: u8,
    from: String,
    to: String,
    /// What was sent and is not answered yet: hours, or that there are none.
    sent: Option<Option<Hours>>,
    says: String,
    focus: bool,
}

impl Working {
    /// The app signed in to a server that keeps them or does not.
    pub(crate) fn offered(&mut self, offered: bool) {
        self.now.take_if(|_| !offered);
    }

    pub(crate) fn told(&mut self, all: AllHours) {
        self.now = Some(all);
    }

    /// When `person` works, if they said so; `me` is the person themself.
    pub(crate) fn of(&self, person: &str, me: &str) -> Option<&Hours> {
        let now = self.now.as_ref()?;
        if person.eq_ignore_ascii_case(me) {
            return now.own.as_ref();
        }
        now.people.iter().find(|(name, _)| name.eq_ignore_ascii_case(person)).map(|(_, hours)| hours)
    }
}

pub(crate) fn day_name(day: chrono::Weekday) -> &'static str {
    DAYS[day.num_days_from_monday() as usize]
}

/// `ms` as a clock `offset` minutes ahead of UTC shows it.
fn there(ms: u64, offset: i16) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(i64::try_from(ms.saturating_add_signed(i64::from(offset) * MINUTE_MS as i64)).ok()?)
}

/// When somebody who works at `hours` works again; `None` while they do.
pub fn works_next(hours: &Hours, now_ms: u64) -> Option<u64> {
    let today = there(now_ms, hours.offset)?.date_naive();
    let length = u64::from((hours.to + DAY_MINUTES - hours.from) % DAY_MINUTES) * MINUTE_MS;
    // A night that began yesterday may still go on.
    let first = today.checked_sub_days(Days::new(1))?;
    for day in (0..=8).filter_map(|days| first.checked_add_days(Days::new(days))) {
        if hours.days & 1 << day.weekday().num_days_from_monday() == 0 {
            continue;
        }
        let midnight = u64::try_from(day.and_time(chrono::NaiveTime::MIN).and_utc().timestamp_millis()).ok()?;
        let start = midnight.saturating_add_signed((i64::from(hours.from) - i64::from(hours.offset)) * MINUTE_MS as i64);
        if now_ms < start {
            return Some(start);
        }
        if now_ms < start + length {
            return None;
        }
    }
    None
}

/// `days` in words: `every day`, `Monday to Friday`, or the days one by one.
fn days_words(days: u8) -> String {
    let on: Vec<usize> = (0..DAYS.len()).filter(|day| days & 1 << day != 0).collect();
    match (on.first(), on.last()) {
        _ if on.len() == DAYS.len() => "every day".to_owned(),
        (Some(first), Some(last)) if on.len() > 2 && last - first == on.len() - 1 => format!("{} to {}", DAYS[*first], DAYS[*last]),
        _ => on.iter().map(|day| DAYS[*day]).collect::<Vec<_>>().join(", "),
    }
}

/// `hours` in words: `Monday to Friday, 08:00 to 17:00`, and the time there when that is another than here.
pub fn hours_words(clock: Option<Clock>, hours: &Hours) -> String {
    let words = format!("{}, {} to {}", days_words(hours.days), time_text(hours.from), time_text(hours.to));
    let elsewhere = clock.filter(|clock| offset_here(*clock) != hours.offset).and_then(|clock| there((clock.now_ms)(), hours.offset));
    elsewhere.map_or(words.clone(), |at| {
        use chrono::Timelike;
        format!("{words} (it is {} there)", time_text((at.hour() * 60 + at.minute()) as u16))
    })
}

/// How far `clock` is ahead of UTC now, in minutes.
pub fn offset_here(clock: Clock) -> i16 {
    i16::try_from((clock.offset_seconds)((clock.now_ms)()) / 60).unwrap_or(0)
}

/// What the dialog says, or what is wrong with it.
fn read(clock: Clock, days: u8, from: &str, to: &str) -> Result<Hours, String> {
    if days == 0 {
        return Err("Choose at least one day.".to_owned());
    }
    let time = |text: &str| parse_time(text).ok_or_else(|| "Write a time like this: 08:00".to_owned());
    let hours = Hours { days, from: time(from)?, to: time(to)?, offset: offset_here(clock) };
    if hours.from == hours.to {
        return Err("The end must be another time than the start.".to_owned());
    }
    Ok(hours)
}

impl Window {
    /// Above the message box: who, among those the message is for, is outside their working hours, and until when.
    pub(crate) fn resting_ui(&self, ui: &mut Ui, room: &str) {
        let (Some(clock), Some(all)) = (self.clock, &self.working.now) else { return };
        if all.people.is_empty() {
            return;
        }
        let now = (clock.now_ms)();
        let is_for = self.is_for(room);
        let away = |person: &str| self.status.absence_of(person, &self.email, now).is_some();
        let resting: Vec<_> = all
            .people
            .iter()
            .filter(|(person, _)| is_for(person) && !away(person))
            .filter_map(|(person, hours)| Some((person, works_next(hours, now)?)))
            .collect();
        if resting.is_empty() {
            return;
        }
        let line = |(person, next): &(&String, u64)| format!("{person} is outside their working hours until {}.", shown_time(self.clock, *next));
        let mut lines: Vec<String> = resting.iter().take(MOST_SAID).map(line).collect();
        if resting.len() > MOST_SAID {
            lines.push(format!("{} more are outside their working hours.", resting.len() - MOST_SAID));
        }
        live_label(ui, "crewcraft-resting", RichText::new(lines.join("\n")).small());
    }

    /// Whether the person can say when they work now.
    pub(crate) fn work_hours_known(&self) -> bool {
        self.clock.is_some() && self.working.now.is_some()
    }

    pub(crate) fn open_work_hours(&mut self, opener: Option<Id>) {
        let had = self.working.now.as_ref().and_then(|now| now.own).unwrap_or(USUAL);
        let form = &mut self.working;
        (form.open, form.opener, form.focus, form.sent) = (true, opener, true, None);
        (form.days, form.from, form.to) = (had.days, time_text(had.from), time_text(had.to));
        form.says.clear();
    }

    /// The server took them, or why it did not.
    pub(crate) fn work_hours_set(&mut self, answer: Result<(), String>) {
        let Some(sent) = self.working.sent.take() else { return };
        match answer {
            Ok(()) => {
                self.announce(match sent {
                    Some(hours) => format!("Your working hours are set: {}.", hours_words(self.clock, &hours)),
                    None => "Others do not see working hours of yours any more.".to_owned(),
                });
                self.close_work_hours();
            }
            Err(why) => self.working.says = why,
        }
    }

    fn close_work_hours(&mut self) {
        self.working.open = false;
        let opener = self.working.opener.take();
        self.give_focus_back(opener);
    }

    /// The dialog, over whatever the window shows. Esc closes it and changes nothing.
    pub(crate) fn work_hours_ui(&mut self, ui: &mut Ui) {
        let Some(clock) = self.clock.filter(|_| self.working.open) else { return };
        let form = &mut self.working;
        let had = form.now.as_ref().is_some_and(|now| now.own.is_some());
        let (mut save, mut end, mut close) = (false, false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-work-hours");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
            ui.heading("Your working hours");
            ui.label("Everybody you share a room with sees them. Whoever writes to you or mentions you outside them is told before they send. You still get everything.");
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for (day, name) in DAYS.into_iter().enumerate() {
                    let mut on = form.days & 1 << day != 0;
                    let choice = ui.checkbox(&mut on, name);
                    if std::mem::take(&mut form.focus) {
                        choice.request_focus();
                    }
                    if choice.changed() {
                        form.days ^= 1 << day;
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for (name, text) in [("From", &mut form.from), ("Until", &mut form.to)] {
                    let label = ui.label(name);
                    let edit = ui.add(TextEdit::singleline(text).char_limit(5).desired_width(70.0)).labelled_by(label.id);
                    save |= edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                }
            });
            ui.weak("Your own time. An end before the start is on the next day.");
            live_label(ui, "crewcraft-work-hours-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
            ui.horizontal_wrapped(|ui| {
                save |= ui.add_enabled(form.sent.is_none(), Button::new("Save")).clicked();
                end = had && ui.add_enabled(form.sent.is_none(), Button::new("Show none")).clicked();
                close = ui.button("Cancel").clicked();
            });
            });
        });
        close |= dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        if close {
            self.close_work_hours();
        } else if (save || end) && form.sent.is_none() {
            match if end { Ok(None) } else { read(clock, form.days, &form.from, &form.to).map(Some) } {
                Ok(hours) => {
                    form.sent = Some(hours);
                    form.says.clear();
                    self.actions.push(Action::Room(Command::SetWorkHours { hours }));
                }
                Err(why) => form.says = why,
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// 2026-11-23 is a Monday.
    fn at(day: u32, hour: u32, minute: u32) -> u64 {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 11, day).unwrap();
        u64::try_from(day.and_hms_opt(hour, minute, 0).unwrap().and_utc().timestamp_millis()).unwrap()
    }

    #[test]
    fn when_somebody_works_next() {
        for (hours, now, next) in [
            (USUAL, at(23, 7, 59), Some(at(23, 8, 0))),
            (USUAL, at(23, 8, 0), None),
            (USUAL, at(23, 16, 59), None),
            (USUAL, at(23, 17, 0), Some(at(24, 8, 0))),
            (USUAL, at(27, 17, 0), Some(at(30, 8, 0))),
            // Six hours behind UTC: they begin at 14:00 there.
            (Hours { offset: -360, ..USUAL }, at(23, 13, 0), Some(at(23, 14, 0))),
            (Hours { offset: -360, ..USUAL }, at(23, 22, 0), None),
            // Ahead of UTC their Monday begins on Sunday.
            (Hours { offset: 600, ..USUAL }, at(22, 22, 0), None),
            // On their Monday morning, still Sunday in UTC, after an hour that comes again in a week.
            (Hours { days: 1, from: 0, to: 60, offset: 600 }, at(22, 23, 0), Some(at(29, 14, 0))),
            // A night shift that begins on Sunday goes on until Monday morning, and comes again after a week.
            (Hours { days: 1 << 6, from: 22 * 60, to: 6 * 60, offset: 0 }, at(23, 5, 59), None),
            (Hours { days: 1 << 6, from: 22 * 60, to: 6 * 60, offset: 0 }, at(23, 6, 0), Some(at(29, 22, 0))),
        ] {
            assert_eq!(works_next(&hours, now), next, "{hours:?} at {now}");
        }
    }

    #[test]
    fn hours_in_words() {
        let clock = Clock { now_ms: || 1_795_392_000_000, offset_seconds: |_| -6 * 3600 };
        for (days, words) in
            [(0b1_1111, "Monday to Friday"), (0b111_1111, "every day"), (0b11, "Monday, Tuesday"), (0b1_0101, "Monday, Wednesday, Friday")]
        {
            assert_eq!(hours_words(Some(clock), &Hours { days, offset: -360, ..USUAL }), format!("{words}, 08:00 to 17:00"));
        }
        let away = hours_words(Some(clock), &Hours { offset: 60, ..USUAL });
        assert!(away.starts_with("Monday to Friday, 08:00 to 17:00 (it is ") && away.ends_with(" there)"), "{away}");
    }
}
