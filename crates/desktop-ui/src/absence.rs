//! Out of office (task T513): what others are told about a person who is, before they write to them, and the dialog in which
//! the person says when they are away.
//!
//! Owns: `Absences`, the notice above the message box, the words beside a name, and the dialog. Who is out of office comes
//! with the presence (`status.rs`); the server ends an absence at its time. It changes no status and holds nothing back.
//! Times are written and read in the person's own time zone, so without the window's clock nothing can be set.

use crewcraft_client_core::presence::{Absence, MAX_ABSENCE_CHARS, MAX_ABSENCE_MS};
use crewcraft_ui_model::Command;
use egui::{Align2, Button, Id, Key, RichText, TextEdit, Ui, vec2};

use crate::later::{offered_times, written};
use crate::status::{Status, cleaned};
use crate::{Action, Clock, PHONE_MAX_WIDTH, TOUCH_TARGET, Window, dated_time, live_label, read_start, scrolled};

/// The most people whose absence is said at once.
const MOST_SAID: usize = 3;

#[derive(Default)]
pub(crate) struct Absences {
    pub(crate) offered: bool,
    pub(crate) open: bool,
    opener: Option<Id>,
    from: String,
    until: String,
    text: String,
    /// What was sent and is not answered yet: an absence, or its end.
    sent: Option<Option<Absence>>,
    says: String,
    focus: bool,
}

/// Until when somebody is out of office, as it stands beside their name.
pub fn away_words(clock: Option<Clock>, absence: &Absence) -> String {
    format!("Out of office until {}", dated_time(clock, absence.until_ms))
}

/// What the fields say, or what is wrong with them.
fn read(clock: Clock, from: &str, until: &str, text: &str) -> Result<Absence, String> {
    let now = (clock.now_ms)();
    let like = || format!("Write the date and the time like this: {}", written(clock, now));
    let from_ms = read_start(Some(clock), from).ok_or_else(like)?;
    let until_ms = read_start(Some(clock), until).ok_or_else(like)?;
    if until_ms <= now {
        return Err("The end has passed.".to_owned());
    }
    if until_ms <= from_ms {
        return Err("The end must be after the start.".to_owned());
    }
    if until_ms - now > MAX_ABSENCE_MS {
        return Err("The end can be a year ahead at most.".to_owned());
    }
    Ok(Absence { from_ms, until_ms, text: cleaned(text) })
}

impl Status {
    /// The absence of `person`, if they are out of office now.
    pub(crate) fn absence_of(&self, person: &str, me: &str, now_ms: u64) -> Option<&Absence> {
        let now = self.now.as_ref()?;
        if person.eq_ignore_ascii_case(me) {
            return now.absence.as_ref().filter(|absence| absence.from_ms <= now_ms);
        }
        now.absent.iter().find(|(name, _)| name.eq_ignore_ascii_case(person)).map(|(_, absence)| absence)
    }
}

impl Window {
    fn now_ms(&self) -> u64 {
        self.clock.map_or(0, |clock| (clock.now_ms)())
    }

    /// Who among those that a message in `room` is for is out of office: the other person of a direct message, or whom the
    /// text being written mentions.
    fn away_for(&self, room: &str) -> Vec<&(String, Absence)> {
        let absent = self.status.now.as_ref().map_or(&[][..], |now| now.absent.as_slice());
        if absent.is_empty() {
            return Vec::new();
        }
        let is_for = self.is_for(room);
        absent.iter().filter(|(person, _)| is_for(person)).collect()
    }

    /// Whether a message in `room` is for a person: the other person of a direct message, or whom the text being written
    /// mentions.
    pub(crate) fn is_for(&self, room: &str) -> impl Fn(&str) -> bool {
        let other = self.room_labels.get(room).filter(|label| label.contains('@')).cloned();
        let named: Vec<String> = match other {
            Some(_) => Vec::new(),
            None => crewcraft_proto::mention::mentions(&self.draft).into_iter().map(|(_, name)| name).collect(),
        };
        move |person: &str| match &other {
            Some(other) => person.eq_ignore_ascii_case(other),
            None => {
                let local = person.split('@').next().unwrap_or(person);
                named.iter().any(|name| person.eq_ignore_ascii_case(name) || local.eq_ignore_ascii_case(name))
            }
        }
    }

    /// Whether the other person of the direct message `room` is out of office.
    pub(crate) fn other_away(&self, room: &str) -> bool {
        self.room_labels.get(room).is_some_and(|label| label.contains('@')) && !self.away_for(room).is_empty()
    }

    /// Above the message box: who will not read this soon, until when, and what they say about it.
    pub(crate) fn away_ui(&self, ui: &mut Ui, room: &str) {
        let away = self.away_for(room);
        if away.is_empty() {
            return;
        }
        let mut lines: Vec<String> = away
            .iter()
            .take(MOST_SAID)
            .map(|(person, absence)| {
                let until = dated_time(self.clock, absence.until_ms);
                let says = if absence.text.is_empty() { String::new() } else { format!(" {}", absence.text) };
                format!("{person} is out of office until {until}.{says}")
            })
            .collect();
        if away.len() > MOST_SAID {
            lines.push(format!("{} more are out of office.", away.len() - MOST_SAID));
        }
        live_label(ui, "crewcraft-away", RichText::new(lines.join("\n")).small());
    }

    /// Whether the person can say that they are out of office now.
    pub(crate) fn absence_known(&self) -> bool {
        self.absences.offered && self.clock.is_some() && self.status_known()
    }

    /// Whether the person themself is out of office now.
    pub(crate) fn away_now(&self) -> bool {
        self.status.absence_of(&self.email, &self.email, self.now_ms()).is_some()
    }

    pub(crate) fn open_absence(&mut self, opener: Option<Id>) {
        let Some(clock) = self.clock else { return };
        let had = self.status.now.as_ref().and_then(|now| now.absence.clone());
        let form = &mut self.absences;
        (form.open, form.opener, form.focus, form.sent) = (true, opener, true, None);
        form.says.clear();
        let until = || offered_times(clock).last().map(|(_, at)| *at).unwrap_or_default();
        (form.from, form.until, form.text) = match had {
            Some(had) => (written(clock, had.from_ms), written(clock, had.until_ms), had.text),
            None => (written(clock, (clock.now_ms)()), written(clock, until()), String::new()),
        };
    }

    /// The server took it, or why it did not.
    pub(crate) fn absence_set(&mut self, answer: Result<(), String>) {
        let Some(sent) = self.absences.sent.take() else { return };
        match answer {
            Ok(()) => {
                self.announce(match sent {
                    Some(absence) if absence.from_ms > self.now_ms() => {
                        format!(
                            "You will be out of office from {} until {}.",
                            dated_time(self.clock, absence.from_ms),
                            dated_time(self.clock, absence.until_ms)
                        )
                    }
                    Some(absence) => format!("You are out of office until {}.", dated_time(self.clock, absence.until_ms)),
                    None => "You are not out of office any more.".to_owned(),
                });
                self.close_absence();
            }
            Err(why) => self.absences.says = why,
        }
    }

    fn close_absence(&mut self) {
        self.absences.open = false;
        let opener = self.absences.opener.take();
        self.give_focus_back(opener);
    }

    /// The dialog, over whatever the window shows. Esc closes it and changes nothing.
    pub(crate) fn absence_ui(&mut self, ui: &mut Ui) {
        let Some(clock) = self.clock.filter(|_| self.absences.open) else { return };
        let had = self.status.now.as_ref().is_some_and(|now| now.absence.is_some());
        let form = &mut self.absences;
        let (mut save, mut end, mut close) = (false, false, false);
        let screen = ui.ctx().content_rect().size();
        let id = Id::unique("crewcraft-absence");
        let area = egui::Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, 24.0));
        let dialog = egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
            ui.set_width((screen.x - 60.0).min(460.0));
            if screen.x < PHONE_MAX_WIDTH {
                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
            }
            scrolled(ui, |ui| {
                ui.heading("Out of office");
                ui.label("Whoever writes to you or mentions you is told, before they send it. You still get everything.");
                ui.add_space(8.0);
                let mut entered = false;
                let mut field = |ui: &mut Ui, name: &str, text: &mut String, most: usize, width: f32| {
                    let label = ui.label(name);
                    let edit = ui.add(TextEdit::singleline(text).char_limit(most).desired_width(width)).labelled_by(label.id);
                    entered |= edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                    edit
                };
                let from = field(ui, "From, in your time zone", &mut form.from, 40, 200.0);
                if std::mem::take(&mut form.focus) {
                    from.request_focus();
                }
                field(ui, "Until, in your time zone", &mut form.until, 40, 200.0);
                ui.horizontal_wrapped(|ui| {
                    for (name, at) in offered_times(clock).into_iter().skip(1) {
                        if ui.button(name).clicked() {
                            form.until = written(clock, at);
                        }
                    }
                });
                field(ui, "What to tell them, such as who helps meanwhile", &mut form.text, MAX_ABSENCE_CHARS, f32::INFINITY);
                save |= entered;
                live_label(ui, "crewcraft-absence-says", RichText::new(&form.says).color(ui.visuals().warn_fg_color));
                ui.horizontal_wrapped(|ui| {
                    save |= ui.add_enabled(form.sent.is_none(), Button::new("Save")).clicked();
                    end = had && ui.add_enabled(form.sent.is_none(), Button::new("I am back")).clicked();
                    close = ui.button("Cancel").clicked();
                });
            });
        });
        close |= dialog.should_close() || ui.input(|input| input.key_pressed(Key::Escape));
        if close {
            self.close_absence();
        } else if (save || end) && form.sent.is_none() {
            match if end { Ok(None) } else { read(clock, &form.from, &form.until, &form.text).map(Some) } {
                Ok(absence) => {
                    form.sent = Some(absence.clone());
                    form.says.clear();
                    self.actions.push(Action::Room(Command::SetAbsence { absence }));
                }
                Err(why) => form.says = why,
            }
        }
    }
}
