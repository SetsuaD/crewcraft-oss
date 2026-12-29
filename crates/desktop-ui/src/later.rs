//! Sending a message later (task T487), and the messages that wait for that.
//!
//! Owns: the Send later button by the composer, the dialog that asks when, the line above the composer that says that
//! messages wait, and the dialog with all of them. The server keeps and sends them: the app says what it holds with
//! `Update::Waiting`. A time is written and read in the person's own time zone, which needs the window's clock.
//!
//! What was written leaves the composer only once the server has it (`Update::KeptForLater`).

use chrono::{Datelike, Days, NaiveDateTime, NaiveTime, Timelike};
use crewcraft_client_core::later::{Act, Draft, MAX_AHEAD_MS, Stopped, Waiting};
use crewcraft_ui_model::{Command, MAX_DRAFT_CHARS};
use egui::{Align2, Button, Id, Key, Label, RichText, ScrollArea, Sense, TextEdit, Ui, vec2};

use crate::new_room::part;
use crate::quiet::{at_local, local};
use crate::{Action, Clock, PHONE_MAX_WIDTH, Return, TOUCH_TARGET, Window, focus_if, live_label, shown_time};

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
    sent: bool,
    says: String,
    focus: bool,
}

/// A waiting message that is being changed.
struct Changing {
    number: u64,
    when: String,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Done,
    /// The time of the message that is being changed.
    When,
    Change(u64),
    Delete(u64),
    /// The button that keeps the message after all.
    Keep(u64),
}

#[derive(Default)]
pub(crate) struct Later {
    pub(crate) offered: bool,
    /// The button was pressed.
    asked: bool,
    form: Option<Form>,
    waiting: Vec<Waiting>,
    open: bool,
    opener: Option<Id>,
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

    pub(crate) fn failed(&mut self, why: String) {
        self.sent = None;
        self.says = why;
    }
}

/// A box for the time, with the times people often want under it. Whether it has the focus is `focus`'s to say.
fn when_ui(ui: &mut Ui, clock: Clock, when: &mut String, focus: bool) {
    let label = ui.label("When, in your time zone");
    let edit = ui.add(TextEdit::singleline(when).char_limit(40).desired_width(200.0)).labelled_by(label.id);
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
            let there = |number: u64| form.waiting.iter().any(|one| one.number == number);
            let gone = form.changing.as_ref().is_some_and(|changing| !there(changing.number)) || form.deleting.is_some_and(|number| !there(number));
            if gone {
                form.says = "That message does not wait any more.".to_owned();
                (form.changing, form.deleting, form.focus_to) = (None, None, Some(Focus::Done));
            }
        }
        if more_stopped {
            self.announce("A message of yours could not be sent at its time.".to_owned());
        }
    }

    /// The server keeps the message, or why it does not.
    pub(crate) fn kept_for_later(&mut self, answer: Result<(), String>) {
        let Some(form) = self.later.form.as_mut().filter(|form| form.sent) else { return };
        match answer {
            Ok(()) => {
                let (room, when) = (form.room.clone(), form.when.trim().to_owned());
                self.later.form = None;
                self.composer.set(&room, "");
                self.pending_files.remove(&room);
                self.quotes.writing.remove(&room);
                self.forget_mark(&room);
                self.back_to_draft(&room);
                self.focus_to = Some(Return::Composer);
                self.announce(format!("The message will be sent {when}."));
            }
            Err(why) => (form.sent, form.says) = (false, why),
        }
    }

    /// Above the composer: that messages wait, wherever they are for. It opens the list.
    pub(crate) fn waiting_ui(&mut self, ui: &mut Ui) {
        let (all, stopped) = (self.later.waiting.len(), self.later.waiting.iter().filter(|one| one.stopped.is_some()).count());
        if all == 0 {
            return;
        }
        let label =
            if stopped == 0 { format!("Waiting to be sent: {all}") } else { format!("Waiting to be sent: {all}, could not be sent: {stopped}") };
        let button = ui.button(label);
        if button.clicked() {
            self.open_waiting(Some(button.id));
        }
    }

    pub(crate) fn open_waiting(&mut self, opener: Option<Id>) {
        let form = &mut self.later;
        (form.open, form.opener, form.changing, form.deleting, form.focus_to) = (true, opener, None, None, Some(Focus::Done));
        form.says.clear();
    }

    /// The dialogs, over whatever the window shows. Esc closes them, or what is open in one first.
    pub(crate) fn later_ui(&mut self, ui: &mut Ui) {
        let Some(clock) = self.clock else { return };
        if std::mem::take(&mut self.later.asked)
            && let Some(room) = self.rooms.selected().map(str::to_owned)
        {
            let when = offered_times(clock).get(1).map(|(_, at)| written(clock, *at)).unwrap_or_default();
            self.later.form = Some(Form { room, when, sent: false, says: String::new(), focus: true });
        }
        self.when_dialog(ui, clock);
        self.waiting_dialog(ui, clock);
    }

    fn when_dialog(&mut self, ui: &mut Ui, clock: Clock) {
        let Some(form) = &mut self.later.form else { return };
        let (mut send, mut close) = (false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-send-later");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(440.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            ui.heading("Send this message later");
            ui.label("The server sends it at that time, also when CrewCraft is closed. Until then you can change it or take it back.");
            ui.add_space(8.0);
            let enter = ui.input(|input| input.key_pressed(Key::Enter));
            let focused = ui.memory(|memory| memory.focused());
            when_ui(ui, clock, &mut form.when, std::mem::take(&mut form.focus));
            // Enter in the box is the button; on a button it is that button's.
            let in_box = enter && focused.is_some() && ui.memory(|memory| memory.focused()).is_none();
            live_label(ui, "crewcraft-send-later-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
            ui.horizontal(|ui| {
                send = ui.add_enabled(!form.sent, Button::new("Send at that time")).clicked() || in_box;
                close = ui.button("Cancel").clicked();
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
            match read_time(clock, &form.when).and_then(draft) {
                Ok(draft) => {
                    form.sent = true;
                    form.says.clear();
                    self.actions.push(Action::Room(Command::SendLater { draft }));
                }
                Err(why) => (form.says, form.focus) = (why, true),
            }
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
        let Later { waiting, changing, deleting, says, focus_to, .. } = &mut self.later;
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
            ui.heading("Messages waiting to be sent");
            live_label(ui, "crewcraft-waiting-says", RichText::new(&*says));
            let height = (screen.y - 170.0).max(80.0);
            let list = ScrollArea::vertical().id_salt("waiting").max_height(height).min_scrolled_height(height).auto_shrink([false, true]);
            list.show(ui, |ui| {
                if waiting.is_empty() {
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
                if let Some(one) = form.waiting.iter().find(|one| one.number == number) {
                    // One whose time has passed needs another.
                    let at = if one.at_ms > (clock.now_ms)() { one.at_ms } else { (clock.now_ms)() + HOUR_MS };
                    form.changing = Some(Changing { number, when: written(clock, at), text: one.text.clone() });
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
            if form.waiting.is_empty() {
                // The button over the composer is gone with the last of them.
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
        ui.label("Delete this message? It is not sent then.");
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
            wanted = Some(Wanted::Do(Act::Change { number, at_ms: 0, text: one.text.clone() }, "The message is being sent."));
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
    ui.add(TextEdit::multiline(&mut changing.text).char_limit(MAX_DRAFT_CHARS).desired_rows(3).desired_width(f32::INFINITY)).labelled_by(label.id);
    ui.horizontal(|ui| {
        if ui.button("Save the change").clicked() {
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
