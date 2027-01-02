//! Who came to a meeting, and when (task T557): a page of the Calendar area, opened from a meeting that goes on or was held.
//!
//! Owns: `Attending` (whether the server tells it, and the meeting shown), the page, and the words for it, which the
//! command-line chat uses too: a line for each person and the file for a spreadsheet. Called by: `calendar` and `Window::apply`.
//! Calls: `Command::Attendance` and `Command::AttendanceFile`.

use crewcraft_client_core::attendance::{Attendance, Attended};
use crewcraft_proto::meeting::Meeting;
use crewcraft_ui_model::Command;
use egui::{Key, RichText, Ui, vec2};

use crate::{Action, Clock, Window, dated_time, live_label};

/// The most characters of a title in a file's name.
const MAX_TITLE_IN_NAME: usize = 50;

/// Who came to which meeting.
#[derive(Default)]
pub(crate) struct Attending {
    /// Whether the server tells who came.
    pub(crate) offered: bool,
    pub(crate) shown: Option<Shown>,
}

/// The meeting whose page is open.
pub(crate) struct Shown {
    meeting: Meeting,
    /// `None` until the server has answered.
    answer: Option<Result<Attendance, String>>,
    /// Give the first button the keyboard focus: the page just opened.
    focus: bool,
}

enum Pick {
    Close,
    Read,
    Save(Attendance),
}

/// `ms` without its date when that is the date of `day_ms`.
fn time_on(clock: Option<Clock>, day_ms: u64, ms: u64) -> String {
    let (shown, day) = (dated_time(clock, ms), dated_time(clock, day_ms));
    match (shown.split_once(' '), day.split_once(' ')) {
        (Some((date, time)), Some((same, _))) if date == same => time.to_owned(),
        _ => shown,
    }
}

fn length(ms: u64) -> String {
    match ms / 60_000 {
        0 => "under a minute".to_owned(),
        minutes @ 1..=59 => format!("{minutes} min"),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// When the meeting was and how many came: `2026-12-30 14:00 to 14:41, 3 people`.
pub fn attendance_words(clock: Option<Clock>, attendance: &Attendance) -> String {
    if attendance.people.is_empty() {
        return "Nobody has joined this meeting yet.".to_owned();
    }
    let from = dated_time(clock, attendance.started_ms);
    let people = match attendance.people.len() {
        1 => "1 person".to_owned(),
        people => format!("{}{people} people", if attendance.more { "more than " } else { "" }),
    };
    match attendance.ended_ms {
        Some(ended) => format!("{from} to {}, {people}", time_on(clock, attendance.started_ms, ended)),
        None => format!("Since {from}, still going, {people}"),
    }
}

/// One person: `came 14:02, left 14:41, there for 39 min`. The date is said when it is not the day the meeting began.
pub fn attended_words(clock: Option<Clock>, started_ms: u64, person: &Attended) -> String {
    let came = time_on(clock, started_ms, person.came_ms);
    let stayed = length(person.stayed_ms);
    match person.left_ms {
        Some(left) => format!("came {came}, left {}, there for {stayed}", time_on(clock, started_ms, left)),
        None => format!("came {came}, still there, for {stayed} so far"),
    }
}

/// Their address, or a guest's own name, marked as one.
pub fn attended_name(person: &Attended) -> String {
    if person.guest { format!("{} (guest)", person.name) } else { person.name.clone() }
}

/// The list as a file for a spreadsheet (RFC 4180): a row for each person, with whole minutes.
///
/// A guest chooses their own name. One that a spreadsheet would take for a formula starts with an apostrophe here, which
/// makes it plain text.
pub fn attendance_csv(clock: Option<Clock>, attendance: &Attendance) -> String {
    // Without this mark Excel reads names beyond ASCII wrongly.
    let mut out = String::from("\u{feff}Name,Guest,Came,Left,Minutes\r\n");
    for person in &attendance.people {
        let plain = if person.name.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
        let name = person.name.replace('"', "\"\"");
        let guest = if person.guest { "yes" } else { "no" };
        let left = person.left_ms.map(|left| dated_time(clock, left)).unwrap_or_default();
        let (came, minutes) = (dated_time(clock, person.came_ms), person.stayed_ms / 60_000);
        out.push_str(&format!("\"{plain}{name}\",{guest},{came},{left},{minutes}\r\n"));
    }
    out
}

/// A name for that file.
pub fn attendance_file_name(title: &str) -> String {
    let title: String = title.chars().take(MAX_TITLE_IN_NAME).collect();
    format!("Attendance {}.csv", title.trim())
}

impl Window {
    /// Ask who came to `meeting` and show it.
    pub(crate) fn open_attendance(&mut self, meeting: Meeting) {
        self.actions.push(Action::Room(Command::Attendance { meeting: meeting.id }));
        self.attendance.shown = Some(Shown { meeting, answer: None, focus: true });
    }

    /// The server's answer about `meeting`.
    pub(crate) fn attendance_told(&mut self, meeting: u64, answer: Result<Attendance, String>) {
        if let Some(shown) = self.attendance.shown.as_mut().filter(|shown| shown.meeting.id == meeting) {
            shown.answer = Some(answer);
        }
    }

    /// Close the page: the meeting it was about.
    pub(crate) fn close_attendance(&mut self) -> Option<u64> {
        self.attendance.shown.take().map(|shown| shown.meeting.id)
    }

    /// The page. The meeting's id when it was closed.
    pub(crate) fn attendance_ui(&mut self, ui: &mut Ui) -> Option<u64> {
        let clock = self.clock;
        let shown = self.attendance.shown.as_mut()?;
        let mut pick = None;
        ui.heading(format!("Who came to {}", shown.meeting.title));
        let says = match &shown.answer {
            None => "Reading who came…".to_owned(),
            Some(Err(why)) => why.clone(),
            Some(Ok(attendance)) => attendance_words(clock, attendance),
        };
        live_label(ui, "crewcraft-attendance-says", RichText::new(says));
        ui.horizontal_wrapped(|ui| {
            let back = ui.button("Back to the calendar");
            if std::mem::take(&mut shown.focus) {
                back.request_focus();
            }
            if back.clicked() {
                pick = Some(Pick::Close);
            }
            let known = shown.answer.as_ref().and_then(|answer| answer.as_ref().ok());
            // What is over does not change.
            if known.is_none_or(|attendance| attendance.ended_ms.is_none()) && ui.button("Read again").clicked() {
                pick = Some(Pick::Read);
            }
            if let Some(attendance) = known.filter(|attendance| !attendance.people.is_empty())
                && ui.button("Save as a file for a spreadsheet").clicked()
            {
                pick = Some(Pick::Save(attendance.clone()));
            }
        });
        // Nothing in the list takes the focus, so the page keys scroll it.
        let page = ui.clip_rect().height() * 0.8;
        let step = |key: Key, by: f32| ui.input(|input| input.num_presses(key)) as f32 * by;
        ui.scroll_with_delta(vec2(0.0, step(Key::PageUp, page) + step(Key::PageDown, -page)));
        if let Some(Ok(attendance)) = &shown.answer {
            for person in &attendance.people {
                ui.add_space(6.0);
                ui.strong(attended_name(person));
                ui.label(attended_words(clock, attendance.started_ms, person));
            }
            if attendance.more {
                ui.label("More people came than can be listed here.");
            }
        }
        let meeting = shown.meeting.id;
        match pick? {
            Pick::Close => return self.close_attendance(),
            Pick::Read => self.actions.push(Action::Room(Command::Attendance { meeting })),
            Pick::Save(attendance) => {
                let title = shown.meeting.title.clone();
                self.actions.push(Action::Room(Command::AttendanceFile { title, attendance, to: None }));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str, guest: bool, left_ms: Option<u64>) -> Attended {
        Attended { name: name.to_owned(), guest, came_ms: 60_000, left_ms, stayed_ms: 150_000 }
    }

    #[test]
    fn a_name_a_guest_chose_cannot_become_a_formula_or_another_column() {
        let people = vec![person("=1+1", true, None), person("Ann \"A\", Lee", true, Some(300_000)), person("ana@example.org", false, None)];
        let csv = attendance_csv(None, &Attendance { started_ms: 60_000, ended_ms: None, people, more: false });
        let rows: Vec<&str> = csv.split("\r\n").skip(1).collect();
        assert!(rows[0].starts_with("\"'=1+1\",yes,"), "{csv}");
        assert!(rows[1].starts_with("\"Ann \"\"A\"\", Lee\",yes,"), "{csv}");
        assert!(rows[2].starts_with("\"ana@example.org\",no,"), "{csv}");
        assert!(rows[1].ends_with(",2") && rows.iter().take(3).all(|row| row.ends_with(",2")), "{csv}");
    }
}
