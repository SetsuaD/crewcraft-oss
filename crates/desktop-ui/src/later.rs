//! Sending a message later (task T487), and the messages that wait for that.
//!
//! Owns: the Send later button by the composer, the dialog that asks when, the line above the composer that says that
//! messages wait, and the dialog with all of them. The server keeps and sends them: the app says what it holds with
//! `Update::Waiting`. A time is written and read in the person's own time zone, which needs the window's clock.
//!
//! With them are the messages that services suggest to the person (task T553), who sends one as it is or changed, now or
//! later, or not at all: `Update::Suggestions`. Nothing is sent but by a button here.
//!
//! A message can be sent again and again until a last day (task T563). The times are worked out here, where the person's time
//! zone is known, so that "every Monday at 8" stays at 8 when the clocks change.
//!
//! What was written leaves the composer only once the server has it (`Update::KeptForLater`).

use chrono::{Datelike, Days, Months, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use crewcraft_client_core::later::{Act, Again, Draft, Every, MAX_AHEAD_MS, MAX_TIMES, Repeat, Stopped, Waiting};
use crewcraft_client_core::suggestions::Suggested;
use crewcraft_ui_model::{Command, MAX_DRAFT_CHARS};
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, Sense, TextEdit, Ui, vec2};

use crate::new_room::part;
use crate::quiet::{at_local, local};
use crate::{Action, Clock, PHONE_MAX_WIDTH, Return, TOUCH_TARGET, Window, focus_if, live_label, scrolled, shown_time};

const HOUR_MS: u64 = 60 * 60 * 1000;
/// "Tomorrow" and "Monday" are at this hour.
const MORNING: u32 = 8;
const AS_WRITTEN: &str = "%Y-%m-%d %H:%M";

/// `ms` as a person writes it and `read_time` reads it.
pub(crate) fn written(clock: Clock, ms: u64) -> String {
    let Some(at) = local(clock, ms) else { return String::new() };
    format!("{}-{:02}-{:02} {:02}:{:02}", at.year(), at.month(), at.day(), at.hour(), at.minute())
}

/// The time to come that `text` names, in the clock's time zone, or what is wrong with it.
pub fn read_time(clock: Clock, text: &str) -> Result<u64, String> {
    let shown = NaiveDateTime::parse_from_str(text.trim(), AS_WRITTEN).ok().and_then(|shown| at_local(clock, shown.and_utc()));
    let now = (clock.now_ms)();
    match shown {
        None => Err(format!("Write the date and the time like this: {}", written(clock, now + HOUR_MS))),
        Some(at) if at <= now => Err("That time has passed.".to_owned()),
        Some(at) if at - now > MAX_AHEAD_MS => Err("A message can wait for a year at most.".to_owned()),
        Some(at) => Ok(at),
    }
}

/// How often, by name.
pub fn every_words(every: Every) -> &'static str {
    match every {
        Every::Day => "Every day",
        Every::Weekday => "Every weekday",
        Every::Week => "Every week",
        Every::TwoWeeks => "Every 2 weeks",
        Every::Month => "Every month",
    }
}

/// What is left of a message that is sent again.
pub fn again_words(clock: Clock, again: &Again) -> String {
    let times = if again.times == 1 { "1 more time".to_owned() } else { format!("{} more times", again.times) };
    format!("{} after that: {times}, the last {}", every_words(again.every), shown_time(Some(clock), again.last_ms))
}

fn is_weekday(day: NaiveDate) -> bool {
    !matches!(day.weekday(), Weekday::Sat | Weekday::Sun)
}

/// The last day a message can be sent again.
pub fn latest_day(clock: Clock) -> String {
    written(clock, (clock.now_ms)() + MAX_AHEAD_MS).split(' ').next().unwrap_or_default().to_owned()
}

/// The times after `first_ms` until the end of the day that `last_day` names, at the same time of the day in the clock's
/// time zone; or what is wrong. One on the 31st is sent on the last day of a shorter month.
pub fn repeat(clock: Clock, first_ms: u64, every: Every, last_day: &str) -> Result<Repeat, String> {
    let times = times_after(clock, first_ms, every, last_day)?;
    if times.is_empty() {
        return Err("There is no second time by that last day. Choose a later one.".to_owned());
    }
    Ok(Repeat { every, times })
}

/// The day that `text` names as the last one.
pub(crate) fn read_day(clock: Clock, text: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").map_err(|_| format!("Write the last day like this: {}", latest_day(clock)))
}

/// The same as `repeat`, where there may be no second time.
pub(crate) fn times_after(clock: Clock, first_ms: u64, every: Every, last_day: &str) -> Result<Vec<u64>, String> {
    let last_day = read_day(clock, last_day)?;
    let first = local(clock, first_ms).ok_or("That time cannot be used.")?.naive_utc();
    if every == Every::Weekday && !is_weekday(first.date()) {
        return Err("The first time is on a weekend. Choose a weekday for it.".to_owned());
    }
    let day = |count: usize| {
        let count = u32::try_from(count).ok()?;
        let days = |days: u32| first.date().checked_add_days(Days::new(u64::from(days)));
        match every {
            Every::Day | Every::Weekday => days(count),
            Every::Week => days(count * 7),
            Every::TwoWeeks => days(count * 14),
            Every::Month => first.date().checked_add_months(Months::new(count)),
        }
    };
    let latest = (clock.now_ms)() + MAX_AHEAD_MS;
    let times = (1..=MAX_TIMES)
        .map_while(day)
        .take_while(|day| *day <= last_day)
        .filter(|day| every != Every::Weekday || is_weekday(*day))
        .map_while(|day| at_local(clock, day.and_time(first.time()).and_utc()))
        .take_while(|at_ms| *at_ms <= latest)
        .collect();
    Ok(times)
}

/// Why it was not sent.
pub fn stopped_words(why: Stopped) -> &'static str {
    match why {
        Stopped::Room => "It was not sent: you cannot write in that room any more.",
        Stopped::Files => "It was not sent: a file of it is gone, or in another message.",
        Stopped::Person => "It was not sent: you could not use this server at that time.",
    }
}

/// Times people often want, by name.
pub(crate) fn offered_times(clock: Clock) -> Vec<(&'static str, u64)> {
    let now = (clock.now_ms)();
    let morning = |days: u64| {
        let day = local(clock, now)?.date_naive().checked_add_days(Days::new(days))?;
        at_local(clock, day.and_time(NaiveTime::from_hms_opt(MORNING, 0, 0)?).and_utc())
    };
    let to_monday = local(clock, now).map_or(7, |at| 7 - u64::from(at.weekday().num_days_from_monday()));
    let mut times = vec![("In an hour", now + HOUR_MS)];
    times.extend(morning(1).map(|at| ("Tomorrow at 08:00", at)));
    // On a Sunday that is tomorrow.
    times.extend(morning(to_monday).filter(|_| to_monday > 1).map(|at| ("Monday at 08:00", at)));
    times
}

/// The message being written is to be sent later.
struct Form {
    room: String,
    when: String,
    /// It is sent again, until `last_day`.
    every: Option<Every>,
    last_day: String,
    /// How many times it was handed in to be sent.
    times: usize,
    sent: bool,
    says: String,
    focus: Option<Field>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    When,
    LastDay,
}

/// A waiting message that is being changed.
struct Changing {
    number: u64,
    /// A service suggested it: it can be sent at once too.
    suggested: bool,
    when: String,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Done,
    /// The time of the message that is being changed.
    When,
    /// The words of the suggestion that is being changed.
    Text,
    Change(u64),
    Delete(u64),
    /// The button that keeps the message after all.
    Keep(u64),
}

#[derive(Default)]
pub(crate) struct Later {
    pub(crate) offered: bool,
    /// The server sends one again and again.
    pub(crate) repeats: bool,
    /// The button was pressed.
    asked: bool,
    form: Option<Form>,
    waiting: Vec<Waiting>,
    suggested: Vec<Suggested>,
    open: bool,
    opener: Option<Id>,
    /// The buttons over the composer that open the dialog, while there are any, and whether one of them did.
    buttons: Vec<Id>,
    by_button: bool,
    changing: Option<Changing>,
    /// The message that is to be deleted, once the person says so again.
    deleting: Option<u64>,
    /// What the change that was sent does, until it is answered.
    sent: Option<&'static str>,
    says: String,
    focus_to: Option<Focus>,
}

impl Later {
    pub(crate) fn dialog_open(&self) -> bool {
        self.open || self.form.is_some()
    }

    /// The button beside what else can go with a message. `ready`: whether there is something to send.
    pub(crate) fn button_ui(&mut self, ui: &mut Ui, ready: bool, focus_to: &mut Option<Return>) {
        if !self.offered {
            return;
        }
        let button = ui.add_enabled(ready, Button::new("Send later"));
        focus_if(focus_to, Return::SendLater, &button);
        if button.clicked() {
            self.asked = true;
        }
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
    }

    /// Close what was open about a message that is in neither list any more, and say so.
    fn check_gone(&mut self) {
        let there = |number: u64| self.waiting.iter().any(|one| one.number == number) || self.suggested.iter().any(|one| one.number == number);
        let gone = self.changing.as_ref().is_some_and(|changing| !there(changing.number)) || self.deleting.is_some_and(|number| !there(number));
        if gone {
            self.says = "That message does not wait any more.".to_owned();
            (self.changing, self.deleting, self.focus_to) = (None, None, Some(Focus::Done));
        }
    }

    pub(crate) fn failed(&mut self, why: String) {
        self.sent = None;
        self.says = why;
    }
}

/// A box for the time, with the times people often want under it. Whether it has the focus is `focus`'s to say.
fn when_ui(ui: &mut Ui, clock: Clock, when: &mut String, focus: bool) {
    let label = ui.label("When, in your time zone");
    let edit = ui.add(crate::one_line(when).char_limit(40).desired_width(200.0)).labelled_by(label.id);
    if focus {
        edit.request_focus();
    }
    ui.horizontal_wrapped(|ui| {
        for (name, at) in offered_times(clock) {
            if ui.button(name).clicked() {
                *when = written(clock, at);
            }
        }
    });
}

/// Whether it is sent again, how often and until when. `alone`: without a file and a quote, which go with one message.
fn repeat_ui(ui: &mut Ui, clock: Clock, form: &mut Form, alone: bool) {
    ui.add_space(6.0);
    ui.label("Repeat");
    ui.add_enabled_ui(alone, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut form.every, None, "Once");
            for every in Every::ALL {
                ui.radio_value(&mut form.every, Some(every), every_words(every));
            }
        });
    });
    if !alone {
        ui.weak("A message with a file or a quote is sent once.");
    }
    let Some(every) = form.every else { return };
    let label = ui.label("Last day");
    let edit = ui.add(crate::one_line(&mut form.last_day).char_limit(40).desired_width(120.0)).labelled_by(label.id);
    if form.focus.take_if(|focus| *focus == Field::LastDay).is_some() {
        edit.request_focus();
    }
    // What is wrong is said when it is to be sent.
    let words = read_time(clock, &form.when).and_then(|first| repeat(clock, first, every, &form.last_day)).ok().and_then(|repeat| {
        let last = repeat.times.last()?;
        Some(format!("It is sent {} times, the last {}.", repeat.times.len() + 1, shown_time(Some(clock), *last)))
    });
    live_label(ui, "crewcraft-send-again", RichText::new(words.unwrap_or_default()));
}

impl Window {
    /// Whether messages can be sent later: a time needs a clock.
    pub(crate) fn sends_later(&self) -> bool {
        self.later.offered && self.clock.is_some()
    }

    pub(crate) fn waiting_told(&mut self, waiting: Vec<Waiting>) {
        let form = &mut self.later;
        let stopped = |list: &[Waiting]| list.iter().filter(|one| one.stopped.is_some()).count();
        let more_stopped = stopped(&waiting) > stopped(&form.waiting);
        form.waiting = waiting;
        if let Some(says) = form.sent.take() {
            form.says = says.to_owned();
            // The button that was pressed may be gone with its message.
            (form.changing, form.deleting, form.focus_to) = (None, None, Some(Focus::Done));
        } else {
            form.check_gone();
        }
        if more_stopped {
            self.announce("A message of yours could not be sent at its time.".to_owned());
        }
    }

    /// What services suggest now (task T553).
    pub(crate) fn suggestions_told(&mut self, suggested: Vec<Suggested>) {
        let form = &mut self.later;
        let new = suggested.iter().rfind(|one| form.suggested.iter().all(|had| had.number != one.number));
        let new = new.map(|one| format!("{} suggests a message for you to send.", service_name(&one.by)));
        form.suggested = suggested;
        // While a change is on its way its answer closes what is open.
        if form.sent.is_none() {
            form.check_gone();
        }
        if let Some(new) = new {
            self.announce(new);
        }
    }

    /// The server keeps the message, or why it does not.
    pub(crate) fn kept_for_later(&mut self, answer: Result<(), String>) {
        let Some(form) = self.later.form.as_mut().filter(|form| form.sent) else { return };
        match answer {
            Ok(()) => {
                let (room, when, times) = (form.room.clone(), form.when.trim().to_owned(), form.times);
                self.later.form = None;
                self.composer.set(&room, "");
                self.pending_files.remove(&room);
                self.quotes.writing.remove(&room);
                self.forget_mark(&room);
                self.back_to_draft(&room);
                self.focus_to = Some(Return::Composer);
                self.announce(if times > 1 {
                    format!("The message will be sent {times} times, first {when}.")
                } else {
                    format!("The message will be sent {when}.")
                });
            }
            Err(why) => (form.sent, form.says) = (false, why),
        }
    }

    /// Above the composer: that messages wait, wherever they are for. It opens the list.
    pub(crate) fn waiting_ui(&mut self, ui: &mut Ui) {
        let (all, stopped) = (self.later.waiting.len(), self.later.waiting.iter().filter(|one| one.stopped.is_some()).count());
        let suggested = self.later.suggested.len();
        self.later.buttons.clear();
        if suggested > 0 {
            self.opening_button(ui, "suggested", format!("Suggested to you: {suggested}"));
        }
        if all == 0 {
            return;
        }
        let label =
            if stopped == 0 { format!("Waiting to be sent: {all}") } else { format!("Waiting to be sent: {all}, could not be sent: {stopped}") };
        self.opening_button(ui, "waiting", label);
    }

    /// `which` keeps it the same button when the other one comes or goes.
    fn opening_button(&mut self, ui: &mut Ui, which: &str, label: String) {
        let button = part(ui, ("waits", which), |ui| ui.button(label));
        if button.clicked() {
            self.open_waiting(Some(button.id));
            self.later.by_button = true;
        }
        self.later.buttons.push(button.id);
    }

    pub(crate) fn open_waiting(&mut self, opener: Option<Id>) {
        let form = &mut self.later;
        (form.open, form.opener, form.changing, form.deleting, form.focus_to) = (true, opener, None, None, Some(Focus::Done));
        form.by_button = false;
        form.says.clear();
    }

    /// The dialogs, over whatever the window shows. Esc closes them, or what is open in one first.
    pub(crate) fn later_ui(&mut self, ui: &mut Ui) {
        let Some(clock) = self.clock else { return };
        if std::mem::take(&mut self.later.asked)
            && let Some(room) = self.rooms.selected().map(str::to_owned)
        {
            let when = offered_times(clock).get(1).map(|(_, at)| written(clock, *at)).unwrap_or_default();
            let last_day = latest_day(clock);
            let focus = Some(Field::When);
            self.later.form = Some(Form { room, when, every: None, last_day, times: 1, sent: false, says: String::new(), focus });
        }
        self.when_dialog(ui, clock);
        self.waiting_dialog(ui, clock);
    }

    fn when_dialog(&mut self, ui: &mut Ui, clock: Clock) {
        let repeats = self.later.repeats;
        let Some(form) = &mut self.later.form else { return };
        let alone = self.pending_files.get(&form.room).is_none_or(|files| files.is_empty()) && !self.quotes.writing.contains_key(&form.room);
        if !alone {
            form.every = None;
        }
        let (mut send, mut close) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-send-later");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(440.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
                ui.heading("Send this message later");
                ui.label("The server sends it at that time, also when CrewCraft is closed. Until then you can change it or take it back.");
                ui.add_space(8.0);
                let enter = ui.input(|input| input.key_pressed(Key::Enter));
                let focused = ui.memory(|memory| memory.focused());
                when_ui(ui, clock, &mut form.when, form.focus.take_if(|focus| *focus == Field::When).is_some());
                if repeats {
                    repeat_ui(ui, clock, form, alone);
                }
                // Enter in the box is the button; on a button it is that button's.
                let in_box = enter && focused.is_some() && ui.memory(|memory| memory.focused()).is_none();
                live_label(ui, "crewcraft-send-later-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
                ui.horizontal_wrapped(|ui| {
                    send = ui.add_enabled(!form.sent, Button::new("Send at that time")).clicked() || in_box;
                    close = ui.button("Cancel").clicked();
                });
            });
        });
        // Once it is sent the answer decides, so that what was written is neither lost nor sent twice.
        if form.sent {
            return;
        }
        if send {
            let room = form.room.clone();
            let draft = |at_ms: u64| {
                let files: Vec<[u8; 16]> = self.pending_files.get(&room).into_iter().flatten().map(|chip| chip.file).collect();
                let text = self.composer.draft(&room).trim().to_owned();
                if text.chars().count() > MAX_DRAFT_CHARS {
                    return Err(format!("Messages can be up to {MAX_DRAFT_CHARS} characters."));
                }
                Ok(Draft {
                    importance: self.marks.of(&room),
                    quoted: self.quotes.writing.get(&room).copied(),
                    room: room.clone(),
                    at_ms,
                    text,
                    files,
                })
            };
            let draft = match read_time(clock, &form.when).and_then(draft) {
                Ok(draft) => draft,
                Err(why) => return (form.says, form.focus) = (why, Some(Field::When)),
            };
            let command = match form.every.map(|every| repeat(clock, draft.at_ms, every, &form.last_day)) {
                None => Command::SendLater { draft },
                Some(Ok(repeat)) => Command::SendRepeatedly { draft, repeat },
                Some(Err(why)) => return (form.says, form.focus) = (why, Some(Field::LastDay)),
            };
            form.times = if let Command::SendRepeatedly { repeat, .. } = &command { 1 + repeat.times.len() } else { 1 };
            form.sent = true;
            form.says.clear();
            self.actions.push(Action::Room(command));
        } else if close || dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape)) {
            self.later.form = None;
            self.focus_to = Some(Return::SendLater);
        }
    }

    fn waiting_dialog(&mut self, ui: &mut Ui, clock: Clock) {
        if !self.later.open {
            return;
        }
        let names: Vec<String> = self.later.waiting.iter().map(|one| self.label(&one.room)).collect();
        let to: Vec<String> = self.later.suggested.iter().map(|one| self.label(&one.room)).collect();
        let Later { waiting, suggested, changing, deleting, says, focus_to, .. } = &mut self.later;
        let mut wanted = None;
        let mut close = false;
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-waiting");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(520.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.heading(if suggested.is_empty() { "Messages waiting to be sent" } else { "Messages suggested to you, and waiting" });
            live_label(ui, "crewcraft-waiting-says", RichText::new(&*says));
            let height = (screen.y - 170.0).max(80.0);
            let list = ScrollArea::vertical().id_salt("waiting").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
            list.show(ui, |ui| {
                for (one, name) in suggested.iter().zip(&to) {
                    part(ui, ("suggested", &one.number.to_string()), |ui| {
                        ui.add_space(6.0);
                        let at = shown_time(Some(clock), one.made_ms);
                        let heading = format!("{} (service) suggests, to {name}, {at}", service_name(&one.by));
                        ui.add(Label::new(RichText::new(heading).strong()).wrap());
                        let asked = match changing.as_mut().filter(|changing| changing.number == one.number) {
                            Some(changing) => change_ui(ui, clock, changing, focus_to),
                            None => suggested_ui(ui, one, name, *deleting == Some(one.number), focus_to),
                        };
                        wanted = asked.or(wanted.take());
                    });
                    ui.separator();
                }
                if waiting.is_empty() && suggested.is_empty() {
                    ui.label("No message waits to be sent.");
                }
                for (one, name) in waiting.iter().zip(&names) {
                    part(ui, ("waiting", &one.number.to_string()), |ui| {
                        let asked = match changing.as_mut().filter(|changing| changing.number == one.number) {
                            Some(changing) => change_ui(ui, clock, changing, focus_to),
                            None => one_ui(ui, clock, one, name, *deleting == Some(one.number), focus_to),
                        };
                        wanted = asked.or(wanted.take());
                    });
                }
            });
            let done = ui.button("Done");
            focus_if(focus_to, Focus::Done, &done);
            close = done.clicked();
        });
        let escape = dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        let form = &mut self.later;
        match wanted {
            Some(Wanted::Change(number)) => {
                if let Some(one) = form.suggested.iter().find(|one| one.number == number) {
                    let when = written(clock, (clock.now_ms)() + HOUR_MS);
                    form.changing = Some(Changing { number, suggested: true, when, text: one.text.clone() });
                    (form.deleting, form.focus_to) = (None, Some(Focus::Text));
                }
                if let Some(one) = form.waiting.iter().find(|one| one.number == number) {
                    // One whose time has passed needs another.
                    let at = if one.at_ms > (clock.now_ms)() { one.at_ms } else { (clock.now_ms)() + HOUR_MS };
                    form.changing = Some(Changing { number, suggested: false, when: written(clock, at), text: one.text.clone() });
                    (form.deleting, form.focus_to) = (None, Some(Focus::When));
                }
            }
            Some(Wanted::Ask(number)) => (form.changing, form.deleting, form.focus_to) = (None, Some(number), Some(Focus::Keep(number))),
            Some(Wanted::Keep(number)) => (form.deleting, form.focus_to) = (None, Some(Focus::Delete(number))),
            Some(Wanted::Leave(number)) => (form.changing, form.focus_to) = (None, Some(Focus::Change(number))),
            Some(Wanted::Wrong(why)) => (form.says, form.focus_to) = (why, Some(Focus::When)),
            // One at a time: its answer is what the dialog says next.
            Some(Wanted::Do(act, does)) if form.sent.is_none() => {
                form.says.clear();
                form.sent = Some(does);
                self.actions.push(Action::Room(Command::Waiting { act }));
            }
            Some(Wanted::Do(..)) | None => {}
        }
        let form = &mut self.later;
        if !escape && !close {
            return;
        }
        if escape && let Some(number) = form.deleting.take() {
            form.focus_to = Some(Focus::Delete(number));
        } else if escape && let Some(changing) = form.changing.take() {
            form.focus_to = Some(Focus::Change(changing.number));
        } else {
            form.open = false;
            let opener = form.opener.take();
            if form.by_button && opener.is_none_or(|opener| !form.buttons.contains(&opener)) {
                // It is gone with the last message of its kind.
                self.focus_to = Some(Return::Composer);
            } else {
                self.give_focus_back(opener);
            }
        }
    }
}

/// What the person pressed.
enum Wanted {
    Change(u64),
    Leave(u64),
    Ask(u64),
    Keep(u64),
    /// What was typed cannot be used, and why.
    Wrong(String),
    /// Ask the server for it, and what to say once it is done.
    Do(Act, &'static str),
}

/// One message, with what can be done with it. `asking`: whether it is to be deleted.
fn one_ui(ui: &mut Ui, clock: Clock, one: &Waiting, room: &str, asking: bool, focus_to: &mut Option<Focus>) -> Option<Wanted> {
    let mut wanted = None;
    let number = one.number;
    ui.add_space(6.0);
    let at = if one.at_ms == 0 { "now".to_owned() } else { shown_time(Some(clock), one.at_ms) };
    ui.add(Label::new(RichText::new(format!("{at}, to {room}")).strong()).wrap());
    if let Some(again) = &one.again {
        ui.add(Label::new(again_words(clock, again)).wrap());
    }
    if let Some(why) = one.stopped {
        ui.add(Label::new(RichText::new(stopped_words(why)).color(ui.visuals().warn_fg_color)).wrap());
    }
    // Tab reaches it, so that the list scrolls by keyboard.
    let text = if one.text.is_empty() { "No text" } else { &one.text };
    let said = ui.add(Label::new(text).wrap().sense(Sense::focusable_noninteractive()));
    if said.gained_focus() {
        said.scroll_to_me(None);
    }
    let importance = one.importance.map(|importance| format!("{importance:?}"));
    let quoting = one.quoting.then(|| "quotes a message".to_owned());
    let files = (one.files > 0).then(|| if one.files == 1 { "1 file".to_owned() } else { format!("{} files", one.files) });
    let with: Vec<String> = [importance, quoting, files].into_iter().flatten().collect();
    if !with.is_empty() {
        ui.weak(with.join(", "));
    }
    if asking {
        ui.label(if one.again.is_some() { "Delete this message? It is not sent again then." } else { "Delete this message? It is not sent then." });
    }
    ui.horizontal_wrapped(|ui| {
        // Its name says which message it is of.
        let button = |ui: &mut Ui, text: &str| {
            let button = ui.button(text);
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: message {number} to {room}")));
            button
        };
        if asking {
            let keep = button(ui, "Keep");
            focus_if(focus_to, Focus::Keep(number), &keep);
            if keep.clicked() {
                wanted = Some(Wanted::Keep(number));
            }
            if button(ui, "Delete").clicked() {
                wanted = Some(Wanted::Do(Act::Remove(number), "The message is deleted."));
            }
            return;
        }
        let change = button(ui, "Change");
        focus_if(focus_to, Focus::Change(number), &change);
        if change.clicked() {
            wanted = Some(Wanted::Change(number));
        }
        if button(ui, "Send now").clicked() {
            let does = if one.again.is_some() { "The message is being sent, in place of its next time." } else { "The message is being sent." };
            wanted = Some(Wanted::Do(Act::Change { number, at_ms: 0, text: one.text.clone() }, does));
        }
        let delete = button(ui, "Delete");
        focus_if(focus_to, Focus::Delete(number), &delete);
        if delete.clicked() {
            wanted = Some(Wanted::Ask(number));
        }
    });
    ui.add_space(6.0);
    wanted
}

/// What a person reads for the service at `address`.
fn service_name(address: &str) -> &str {
    address.strip_prefix("service:").unwrap_or(address)
}

/// One message that a service suggests, with what can be done with it. `asking`: whether it is to be deleted.
fn suggested_ui(ui: &mut Ui, one: &Suggested, room: &str, asking: bool, focus_to: &mut Option<Focus>) -> Option<Wanted> {
    let mut wanted = None;
    let number = one.number;
    if !one.answers.is_empty() {
        ui.add(Label::new(RichText::new(format!("Answers {}", one.answers)).weak()).wrap());
    }
    // Tab reaches it, so that the list scrolls by keyboard.
    let said = ui.add(Label::new(&one.text).wrap().sense(Sense::focusable_noninteractive()));
    if said.gained_focus() {
        said.scroll_to_me(None);
    }
    if !one.note.is_empty() {
        ui.add(Label::new(format!("Note to you, which is not sent: {}", one.note)).wrap());
    }
    ui.weak("If you send it, it is your message: the room is not told that a service wrote it.");
    if asking {
        ui.label("Delete this suggestion? It is not sent then.");
    }
    ui.horizontal_wrapped(|ui| {
        let button = |ui: &mut Ui, text: &str| {
            let button = ui.button(text);
            ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{text}: suggestion {number} to {room}")));
            button
        };
        if asking {
            let keep = button(ui, "Keep");
            focus_if(focus_to, Focus::Keep(number), &keep);
            if keep.clicked() {
                wanted = Some(Wanted::Keep(number));
            }
            if button(ui, "Delete").clicked() {
                wanted = Some(Wanted::Do(Act::Remove(number), "The suggestion is deleted."));
            }
            return;
        }
        if button(ui, "Send as you").clicked() {
            wanted = Some(Wanted::Do(Act::Change { number, at_ms: 0, text: one.text.clone() }, "The message is being sent."));
        }
        let change = button(ui, "Change or send later");
        focus_if(focus_to, Focus::Change(number), &change);
        if change.clicked() {
            wanted = Some(Wanted::Change(number));
        }
        let delete = button(ui, "Delete");
        focus_if(focus_to, Focus::Delete(number), &delete);
        if delete.clicked() {
            wanted = Some(Wanted::Ask(number));
        }
    });
    ui.add_space(6.0);
    wanted
}

/// The message while it is being changed.
fn change_ui(ui: &mut Ui, clock: Clock, changing: &mut Changing, focus_to: &mut Option<Focus>) -> Option<Wanted> {
    let mut wanted = None;
    ui.add_space(6.0);
    let focus = focus_to.take_if(|focus| *focus == Focus::When).is_some();
    when_ui(ui, clock, &mut changing.when, focus);
    let label = ui.label("What it says");
    let words = TextEdit::multiline(&mut changing.text).char_limit(MAX_DRAFT_CHARS).desired_rows(3).desired_width(f32::INFINITY);
    let words = ui.add(words).labelled_by(label.id);
    focus_if(focus_to, Focus::Text, &words);
    ui.horizontal_wrapped(|ui| {
        if changing.suggested && ui.button("Send as you now").clicked() {
            let text = changing.text.trim().to_owned();
            wanted = Some(Wanted::Do(Act::Change { number: changing.number, at_ms: 0, text }, "The message is being sent."));
        }
        let save = if changing.suggested { "Send as you at that time" } else { "Save the change" };
        if ui.button(save).clicked() {
            wanted = Some(match read_time(clock, &changing.when) {
                Ok(at_ms) => {
                    let text = changing.text.trim().to_owned();
                    Wanted::Do(Act::Change { number: changing.number, at_ms, text }, "The message is changed.")
                }
                Err(why) => Wanted::Wrong(why),
            });
        }
        if ui.button("Leave it as it was").clicked() {
            wanted = Some(Wanted::Leave(changing.number));
        }
    });
    ui.add_space(6.0);
    wanted
}
