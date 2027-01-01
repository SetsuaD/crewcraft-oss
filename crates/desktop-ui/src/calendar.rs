//! The Calendar area (docs/MEETINGS.md slice T370b): the week's meetings in my rooms, a form to schedule or edit
//! one, Cancel with a confirmation, Join, Start now, and a meeting as a file for the person's own calendar (T532). Who came
//! to one is a page of its own (`attendance`, T557), and so are its notes (`meeting_notes`, T558)
//! who will present in it (`meeting_roles`, T566) who comes (`meeting_answers`, T570) and
//! where (`venues`, T648). What is about meetings that repeat is in `meeting_series` (T569),
//! and finding a time that suits everybody in `free_times` (T571).
//!
//! Owns: `Calendar` (the area's state) and the `Window` methods that draw and update it. Called by: `Window` (the app
//! bar's Calendar button, the phone's Calendar button, `Window::apply`). Calls: `crewcraft-ui-model` commands, which the
//! app's worker turns into meeting requests; it computes the week, by the same time zone as the window's `Clock`.
//!
//! Times are the person's own (T511); a window without a clock shows and takes UTC, and says so. A save the server refuses keeps everything typed
//! in the form. A conflict (someone saved the meeting first) shows a notice and disables Save until the person chooses
//! Reload, which shows the meeting as it is now; nothing is ever sent again on its own.

use crewcraft_proto::guest::MAX_GUEST_NAME;
use crewcraft_proto::meeting::{Audience, MAX_AGENDA, MAX_DURATION, MAX_TITLE, Meeting, MeetingState};
use crewcraft_proto::rules::Doing;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::guest::{GuestCommand, GuestMeetingDraft};
use egui::{Button, ComboBox, Key, RichText, ScrollArea, TextEdit, Ui};

use crewcraft_client_core::series::About;

use crate::free_times::{Finding, Found};
use crate::meeting_series::{Choice, Series, choice_part};
use crate::quiet::at_local;
use crate::{Action, Clock, Update, Window, dated_time};

/// The length a new meeting starts with, in minutes.
const DEFAULT_MINUTES: u16 = 30;
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
const GUEST_EXPIRY_DAYS: [u64; 4] = [1, 7, 14, 30];

/// The Calendar area's state.
#[derive(Default)]
pub(crate) struct Calendar {
    pub(crate) open: bool,
    /// The week shown, in weeks from this one.
    weeks: i64,
    week: Option<Week>,
    form: Option<Form>,
    /// The meeting whose Cancel waits for a confirmation.
    confirm_cancel: Option<u64>,
    /// The keyboard is on an answer to that question.
    answering: bool,
    /// Restore keyboard focus when leaving a lobby.
    pub(crate) focus_lobby: Option<u64>,
    /// Give keyboard focus to this control when it is next drawn: the Keep button of a confirmation that just opened,
    /// or the control that opened a form or confirmation that just closed.
    focus_to: Option<Return>,
    /// The control that opened the form, which focus returns to when the form closes.
    opener: Option<Return>,
    /// Give keyboard focus to the Calendar button that opens this area: it was closed from inside.
    pub(crate) focus_button: bool,
    /// The meetings that repeat (T569).
    pub(crate) series: Series,
    /// A time that suits everybody (T571).
    pub(crate) finding: Finding,
}

/// A control in the Calendar area that keyboard focus moves to (rule 1 of the Craft accessibility standard).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Return {
    Schedule,
    ScheduleGuest,
    Edit(u64),
    Cancel(u64),
    Keep(u64),
    Attendance(u64),
    Notes(u64),
    Roles(u64),
    Answers(u64),
    Venue(u64),
    Venues,
}

/// Focus `response` if it is the control `focus_to` names, once.
fn focus_if(focus_to: &mut Option<Return>, control: Return, response: &egui::Response) {
    if *focus_to == Some(control) {
        response.request_focus();
        *focus_to = None;
    }
}

/// A week as the worker last read it.
struct Week {
    from_ms: u64,
    now_ms: u64,
    meetings: Vec<Meeting>,
    more: bool,
}

/// The schedule or edit form. What is typed stays here until it is saved, discarded or reloaded.
struct Form {
    /// 0 for a new meeting.
    meeting: u64,
    version: u64,
    room: String,
    title: String,
    start: String,
    /// `start` as the form opened with it, and the time it stands for: in the hour that clocks show twice a year, what is
    /// written does not say which one.
    was: Option<(String, u64)>,
    minutes: String,
    agenda: String,
    guest: Option<GuestDraft>,
    repeat: Choice,
    /// The server said someone saved the meeting first: Save waits for Reload.
    conflict: bool,
    /// Reload was asked for: the next week the worker sends refills the form.
    reloading: bool,
    /// A save or start is on its way.
    saving: bool,
    error: Option<String>,
    focus: bool,
}

struct GuestDraft {
    host_name: String,
    expiry_days: u64,
}

impl Form {
    fn of(meeting: &Meeting, clock: Option<Clock>) -> Self {
        let start = start_text(clock, meeting.start_ms);
        Self {
            meeting: meeting.id,
            version: meeting.version,
            room: meeting.room.clone(),
            title: meeting.title.clone(),
            was: Some((start.clone(), meeting.start_ms)),
            start,
            minutes: meeting.duration.to_string(),
            agenda: meeting.agenda.clone(),
            guest: None,
            repeat: Choice::default(),
            conflict: false,
            reloading: false,
            saving: false,
            error: None,
            focus: true,
        }
    }
}

/// A meeting's fields as the form says them, checked.
struct Checked {
    room: String,
    start_ms: u64,
    duration: u16,
    title: String,
    agenda: String,
}

/// What the person did in the agenda or the form this frame.
enum Pick {
    Join(String, u64),
    Lobby(String, u64, String),
    File(Meeting),
    /// The meeting and those after it in its series.
    SeriesFile(Meeting),
    Attendance(Meeting),
    Notes(Meeting),
    Roles(Meeting),
    Answers(Meeting),
    Venue(Meeting),
    Edit(Meeting),
    AskCancel(u64),
    Cancel(String, u64, u64),
    /// Cancel the meeting, seen at this version, and those after it in its series.
    CancelAll(u64, u64),
    Keep,
    Save,
    StartNow,
    Reload,
    Discard,
}

fn expiry_label(days: u64) -> String {
    if days == 1 { "1 day".to_owned() } else { format!("{days} days") }
}

/// `ms` as the form's start field writes it: `YYYY-MM-DD HH:MM`, in the clock's time zone, or without a clock in UTC.
fn start_text(clock: Option<Clock>, ms: u64) -> String {
    dated_time(clock, ms).trim_end_matches(" UTC").to_owned()
}

/// The time a start field names, in the clock's time zone, or without a clock in UTC.
pub fn read_start(clock: Option<Clock>, text: &str) -> Option<u64> {
    let shown = parse_start(text)?;
    let Some(clock) = clock else { return Some(shown) };
    at_local(clock, chrono::DateTime::from_timestamp_millis(i64::try_from(shown).ok()?)?)
}

/// The UTC time a start field names: `YYYY-MM-DD HH:MM`, surrounding space ignored.
pub fn parse_start(text: &str) -> Option<u64> {
    let (date, time) = text.trim().split_once(' ')?;
    let mut date = date.split('-').map(str::parse::<u32>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (hour, minute) = time.trim().split_once(':')?;
    let at = chrono::NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)?.and_hms_opt(hour.parse().ok()?, minute.parse().ok()?, 0)?;
    if date.next().is_some() {
        return None;
    }
    u64::try_from(at.and_utc().timestamp_millis()).ok()
}

fn check(form: &Form, clock: Option<Clock>) -> Result<Checked, String> {
    let room = form.room.trim();
    let title = form.title.trim();
    let agenda = form.agenda.trim();
    if room.is_empty() {
        return Err("Choose the room the meeting is in.".to_owned());
    }
    if title.is_empty() || title.chars().count() > MAX_TITLE || title.chars().any(char::is_control) {
        return Err(format!("A meeting needs a title of 1 to {MAX_TITLE} characters on one line."));
    }
    let unchanged = form.was.as_ref().filter(|(text, _)| *text == form.start).map(|(_, ms)| *ms);
    let Some(start_ms) = unchanged.or_else(|| read_start(clock, &form.start)) else {
        return Err(format!("Write the start as YYYY-MM-DD HH:MM, in {}.", if clock.is_some() { "your own time" } else { "UTC" }));
    };
    let duration = match form.minutes.trim().parse::<u16>() {
        Ok(minutes) if (1..=MAX_DURATION).contains(&minutes) => minutes,
        _ => return Err(format!("A meeting lasts 1 to {MAX_DURATION} minutes.")),
    };
    if agenda.chars().count() > MAX_AGENDA {
        return Err(format!("The agenda can be up to {MAX_AGENDA} characters."));
    }
    Ok(Checked { room: room.to_owned(), start_ms, duration, title: title.to_owned(), agenda: agenda.to_owned() })
}

impl Window {
    /// Open the Calendar area and ask for its week.
    pub(crate) fn open_calendar(&mut self) {
        self.close_activity();
        self.files_view = None;
        self.saved_view = false;
        self.calendar.open = true;
        self.actions.push(Action::Room(Command::ListMeetings { weeks: self.calendar.weeks }));
    }

    /// Whether the Calendar area is open (T370b).
    pub fn calendar_open(&self) -> bool {
        self.calendar.open
    }

    pub(crate) fn close_calendar(&mut self) {
        self.close_guest_lobby();
        if self.calendar.clear_guest_form() {
            self.actions.push(Action::Room(Command::GuestLobby(GuestCommand::ClosePanel)));
        }
        self.close_attendance();
        self.leave_notes();
        self.close_meeting_roles();
        self.close_answers();
        (self.venues.page, self.venues.list) = (None, None);
        self.calendar.focus_lobby = None;
        self.calendar.focus_to = None;
        self.calendar.open = false;
    }

    /// A week, a saved meeting or a refusal from the worker.
    pub(crate) fn apply_calendar(&mut self, update: Update) {
        let clock = self.clock;
        match update {
            Update::Meetings { from_ms, to_ms, now_ms, meetings, more } => {
                if (from_ms..to_ms).contains(&now_ms) {
                    self.open_wanted_lobby(&meetings, now_ms);
                }
                let mut reloaded = None;
                if let Some(form) = self.calendar.form.as_mut().filter(|form| form.reloading) {
                    match meetings.iter().find(|meeting| meeting.id == form.meeting) {
                        Some(meeting) if meeting.state == MeetingState::Scheduled => {
                            *form = Form::of(meeting, clock);
                            reloaded = Some(meeting.id);
                        }
                        Some(_) => {
                            self.calendar.form = None;
                            self.notice = Some("That meeting has started or was cancelled, so it can no longer be changed.".to_owned());
                        }
                        None => {
                            self.calendar.form = None;
                            self.notice = Some("That meeting is not in this week any more.".to_owned());
                        }
                    }
                }
                if let Some(meeting) = reloaded {
                    self.ask_following(meeting);
                }
                let cancellable = |id: u64| meetings.iter().any(|meeting| meeting.id == id && meeting.state == MeetingState::Scheduled);
                if self.calendar.confirm_cancel.is_some_and(|id| !cancellable(id)) {
                    self.calendar.confirm_cancel = None;
                    self.notice = Some("That meeting has started or was cancelled already.".to_owned());
                    if std::mem::take(&mut self.calendar.answering) {
                        self.calendar.focus_to = Some(Return::Schedule);
                    }
                }
                self.calendar.week = Some(Week { from_ms, now_ms, meetings, more });
            }
            Update::MeetingSaved { meeting } => {
                if self.calendar.form.as_ref().is_some_and(|form| form.saving && (form.meeting == meeting.id || form.meeting == 0)) {
                    self.calendar.close_form();
                }
                self.announcement = Some(format!("Saved the meeting {}.", meeting.title));
                if let Some(week) = self.calendar.week.as_mut()
                    && let Some(known) = week.meetings.iter_mut().find(|known| known.id == meeting.id)
                {
                    *known = meeting;
                }
            }
            Update::MeetingRefused { meeting, conflict, reason } => self.calendar_refused(Some(meeting), conflict, reason),
            _ => {}
        }
    }

    /// A change was not made: of `meeting`, or of several at once.
    pub(crate) fn calendar_refused(&mut self, meeting: Option<u64>, conflict: bool, reason: String) {
        match self.calendar.form.as_mut().filter(|form| form.saving && meeting.is_none_or(|meeting| meeting == form.meeting)) {
            Some(form) => {
                form.saving = false;
                if conflict {
                    form.conflict = true;
                } else {
                    form.error = Some(reason.clone());
                }
            }
            None => self.calendar.confirm_cancel = None,
        }
        self.notice = Some(reason);
    }

    /// Open the form for `meeting` with `start_ms` as its start, as somebody proposed it (T647). Nothing changes until it is saved.
    pub(crate) fn move_meeting(&mut self, meeting: Meeting, start_ms: u64) {
        let id = meeting.id;
        self.calendar_pick(Pick::Edit(meeting));
        self.calendar.opener = Some(Return::Answers(id));
        if let Some(form) = self.calendar.form.as_mut() {
            form.start = start_text(self.clock, start_ms);
            form.was = Some((form.start.clone(), start_ms));
        }
    }

    /// The Calendar area: its header, then the form when one is open, else the week's agenda.
    pub(crate) fn calendar_ui(&mut self, ui: &mut Ui) {
        // Esc closes the innermost thing open: a lobby confirmation or the lobby, who came to a meeting, its notes, who
        // presents in it or comes to it, the form, the Cancel confirmation, and last the area itself. Focus goes back to the control that opened what closed. An open
        // drop-down list takes its own Esc.
        if ui.input(|input| input.key_pressed(Key::Escape)) && !egui::Popup::is_any_open(ui.ctx()) {
            if self.guest_lobby.panel.is_some() {
                self.guest_lobby_escape();
            } else if let Some(meeting) = self.close_attendance() {
                self.calendar.focus_to = Some(Return::Attendance(meeting));
            } else if let Some(meeting) = self.leave_notes() {
                self.calendar.focus_to = Some(Return::Notes(meeting));
            } else if let Some(meeting) = self.close_meeting_roles() {
                self.calendar.focus_to = Some(Return::Roles(meeting));
            } else if let Some(meeting) = self.close_answers() {
                self.calendar.focus_to = Some(Return::Answers(meeting));
            } else if let Some(meeting) = self.close_venues_for() {
                self.calendar.focus_to = Some(Return::Venue(meeting));
            } else if let Some(closed) = self.venues_escape() {
                if closed {
                    self.calendar.focus_to = Some(Return::Venues);
                }
            } else if self.calendar.form.is_some() {
                self.calendar_pick(Pick::Discard);
            } else if self.calendar.confirm_cancel.is_some() {
                self.calendar_pick(Pick::Keep);
            } else {
                self.close_calendar();
                self.calendar.focus_button = true;
                return;
            }
        }
        let mut weeks = None;
        egui::Panel::top("crewcraft-calendar-header").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Calendar");
                let venues = self.venues.page.is_some() || self.venues.list.is_some();
                let page = venues
                    || self.attendance.shown.is_some()
                    || self.notes.page.is_some()
                    || self.meeting_roles.page.is_some()
                    || self.answers.page.is_some();
                if self.guest_lobby.panel.is_none() && !page {
                    let previous = ui.button("Previous week");
                    crate::focus_if(&mut self.focus_to, crate::Return::Area, &previous);
                    if previous.clicked() {
                        weeks = Some(self.calendar.weeks - 1);
                    }
                    if ui.button("This week").clicked() {
                        weeks = Some(0);
                    }
                    if ui.button("Next week").clicked() {
                        weeks = Some(self.calendar.weeks + 1);
                    }
                    if self.calendar.form.is_none() && self.may(Doing::StartCalls) {
                        let schedule = ui.button("Schedule a meeting");
                        focus_if(&mut self.calendar.focus_to, Return::Schedule, &schedule);
                        if schedule.clicked() {
                            self.new_meeting_form(None);
                        }
                        // It is a meeting too, so it takes both.
                        if self.guest_lobby.available && self.may(Doing::InviteGuests) {
                            let guest = ui.add_enabled(!self.guest_lobby.creating, Button::new("Schedule guest meeting"));
                            focus_if(&mut self.calendar.focus_to, Return::ScheduleGuest, &guest);
                            if guest.clicked() {
                                self.new_meeting_form(Some(GuestDraft { host_name: String::new(), expiry_days: 1 }));
                            }
                        }
                        if self.venues.listed() {
                            let places = ui.button("Places to meet");
                            focus_if(&mut self.calendar.focus_to, Return::Venues, &places);
                            if places.clicked() {
                                self.open_venues();
                            }
                        }
                    }
                }
                if ui.button("Close calendar").clicked() {
                    self.close_calendar();
                    self.calendar.focus_button = true;
                }
            });
        });
        if !self.calendar.open {
            return;
        }
        if let Some(weeks) = weeks {
            self.calendar.weeks = weeks;
            self.calendar.confirm_cancel = None;
            self.actions.push(Action::Room(Command::ListMeetings { weeks }));
        }
        egui::CentralPanel::default_margins().show(ui, |ui| {
            ScrollArea::vertical().id_salt("calendar").auto_shrink(false).show(ui, |ui| {
                if self.guest_lobby.panel.is_some() {
                    self.guest_lobby_ui(ui);
                    return;
                }
                if self.attendance.shown.is_some() {
                    if let Some(meeting) = self.attendance_ui(ui) {
                        self.calendar.focus_to = Some(Return::Attendance(meeting));
                    }
                    return;
                }
                if self.notes.page.is_some() {
                    if let Some(meeting) = self.notes_ui(ui) {
                        self.calendar.focus_to = Some(Return::Notes(meeting));
                    }
                    return;
                }
                if self.meeting_roles.page.is_some() {
                    if let Some(meeting) = self.meeting_roles_ui(ui) {
                        self.calendar.focus_to = Some(Return::Roles(meeting));
                    }
                    return;
                }
                if self.answers.page.is_some() {
                    if let Some(meeting) = self.answers_ui(ui) {
                        self.calendar.focus_to = Some(Return::Answers(meeting));
                    }
                    return;
                }
                if self.venues.page.is_some() {
                    if let Some(meeting) = self.venues_for_ui(ui) {
                        self.calendar.focus_to = Some(Return::Venue(meeting));
                    }
                    return;
                }
                if self.venues.list.is_some() {
                    if self.venues_ui(ui) {
                        self.calendar.focus_to = Some(Return::Venues);
                    }
                    return;
                }
                let pick = if self.calendar.form.is_some() { self.meeting_form_ui(ui) } else { self.agenda_ui(ui) };
                if let Some(pick) = pick {
                    self.calendar_pick(pick);
                }
            });
        });
    }

    fn new_meeting_form(&mut self, guest: Option<GuestDraft>) {
        self.calendar.finding.clear();
        self.calendar.opener = Some(if guest.is_some() { Return::ScheduleGuest } else { Return::Schedule });
        // The next full hour here; some zones are half an hour off.
        let next_hour = |now: u64| {
            let past = self.clock.map_or(0, |clock| u64::from((clock.offset_seconds)(now).rem_euclid(3600).unsigned_abs()) * 1000);
            now + HOUR_MS - (now + past) % HOUR_MS
        };
        let start = self.calendar.week.as_ref().map(|week| start_text(self.clock, next_hour(week.now_ms))).unwrap_or_default();
        let room = self.rooms.selected().map(str::to_owned).or_else(|| self.rooms.rows().first().map(|row| row.name.clone())).unwrap_or_default();
        let room = self.label(&room);
        self.calendar.form = Some(Form {
            meeting: 0,
            version: 0,
            room,
            title: String::new(),
            start,
            was: None,
            minutes: DEFAULT_MINUTES.to_string(),
            agenda: String::new(),
            guest,
            repeat: Choice::default(),
            conflict: false,
            reloading: false,
            saving: false,
            error: None,
            focus: true,
        });
        self.calendar.confirm_cancel = None;
    }

    fn agenda_ui(&mut self, ui: &mut Ui) -> Option<Pick> {
        let Some(week) = &self.calendar.week else {
            ui.label("Loading the calendar...");
            return None;
        };
        let monday = dated_time(self.clock, week.from_ms);
        let zone = if self.clock.is_some() { "" } else { " (times are UTC)" };
        ui.label(format!("Week of {}{zone}", monday.split(' ').next().unwrap_or_default()));
        if week.meetings.is_empty() {
            ui.label("No meetings this week.");
        }
        if week.more {
            ui.label("This week has more meetings than the calendar can show at once.");
        }
        let mut pick = None;
        for meeting in &week.meetings {
            let cancelled = meeting.state == MeetingState::Cancelled;
            let title = if cancelled { format!("{} (cancelled)", meeting.title) } else { meeting.title.clone() };
            ui.add_space(6.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(&title).strong());
                let every = self.calendar.series.words(meeting.id);
                ui.label(format!(
                    "{}, {} min{every}, in {}",
                    dated_time(self.clock, meeting.start_ms),
                    meeting.duration,
                    self.rooms.label(&meeting.room)
                ));
                if let Some(venue) = self.venues.of(meeting.id) {
                    ui.label(format!("Place: {venue}"));
                }
                match meeting.state {
                    MeetingState::InProgress => {
                        ui.label("In progress");
                    }
                    MeetingState::Held => {
                        ui.label("Held");
                    }
                    MeetingState::Scheduled | MeetingState::Cancelled => {}
                }
                if !meeting.agenda.is_empty() {
                    ui.label(meeting.agenda.as_str());
                }
                let to_come = matches!(meeting.state, MeetingState::Scheduled | MeetingState::InProgress)
                    && meeting.start_ms.saturating_add(u64::from(meeting.duration) * 60_000) > week.now_ms;
                if let Some(line) = self.answers.line(meeting.id).filter(|_| to_come) {
                    ui.label(line);
                }
                if self.calendar.confirm_cancel == Some(meeting.id) {
                    ui.label(format!("Cancel {} for everyone in {}?", meeting.title, self.rooms.label(&meeting.room)));
                    ui.horizontal_wrapped(|ui| {
                        let yes = ui.button("Yes, cancel the meeting");
                        if yes.clicked() {
                            pick = Some(Pick::Cancel(meeting.room.clone(), meeting.id, meeting.version));
                        }
                        // The confirmation opens with focus on the safe answer.
                        let keep = ui.button("Keep the meeting");
                        focus_if(&mut self.calendar.focus_to, Return::Keep(meeting.id), &keep);
                        if keep.clicked() {
                            pick = Some(Pick::Keep);
                        }
                        // Last, because it comes only once the server has said how many there are.
                        let after = self.calendar.series.after(meeting.id);
                        let all = (after > 0).then(|| ui.button(format!("Cancel it and the {after} after it")));
                        if all.as_ref().is_some_and(egui::Response::clicked) {
                            pick = Some(Pick::CancelAll(meeting.id, meeting.version));
                        }
                        self.calendar.answering = yes.has_focus() || keep.has_focus() || all.is_some_and(|all| all.has_focus());
                    });
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    if !cancelled && ui.button(format!("Join {}", meeting.title)).clicked() {
                        pick = Some(Pick::Join(meeting.room.clone(), meeting.id));
                    }
                    if self.answers.offered && to_come {
                        let answers = ui.button(format!("Answers for {}", meeting.title));
                        focus_if(&mut self.calendar.focus_to, Return::Answers(meeting.id), &answers);
                        if answers.clicked() {
                            pick = Some(Pick::Answers(meeting.clone()));
                        }
                    }
                    if self.guest_lobby.available && !cancelled && meeting.audience == Audience::Guests {
                        let lobby = ui.button(format!("Lobby {}", meeting.title));
                        if self.calendar.focus_lobby == Some(meeting.id) {
                            lobby.request_focus();
                            self.calendar.focus_lobby = None;
                        }
                        if lobby.clicked() {
                            pick = Some(Pick::Lobby(meeting.room.clone(), meeting.id, meeting.title.clone()));
                        }
                    }
                    if matches!(meeting.state, MeetingState::Scheduled | MeetingState::InProgress)
                        && ui.button(format!("Save {} as a calendar file", meeting.title)).clicked()
                    {
                        pick = Some(Pick::File(meeting.clone()));
                    }
                    if meeting.state == MeetingState::Scheduled
                        && self.calendar.series.repeats(meeting.id)
                        && ui.button(format!("Save {} and those after it as a calendar file", meeting.title)).clicked()
                    {
                        pick = Some(Pick::SeriesFile(meeting.clone()));
                    }
                    if self.notes.offered && !cancelled {
                        let notes = ui.button(format!("Notes of {}", meeting.title));
                        focus_if(&mut self.calendar.focus_to, Return::Notes(meeting.id), &notes);
                        if notes.clicked() {
                            pick = Some(Pick::Notes(meeting.clone()));
                        }
                    }
                    if self.attendance.offered && matches!(meeting.state, MeetingState::InProgress | MeetingState::Held) {
                        let came = ui.button(format!("Who came to {}", meeting.title));
                        focus_if(&mut self.calendar.focus_to, Return::Attendance(meeting.id), &came);
                        if came.clicked() {
                            pick = Some(Pick::Attendance(meeting.clone()));
                        }
                    }
                    if self.venues.some() && to_come && meeting.state == MeetingState::Scheduled {
                        let place = ui.button(format!("Place for {}", meeting.title));
                        focus_if(&mut self.calendar.focus_to, Return::Venue(meeting.id), &place);
                        if place.clicked() {
                            pick = Some(Pick::Venue(meeting.clone()));
                        }
                    }
                    if self.meeting_roles.offered && meeting.state == MeetingState::Scheduled {
                        let roles = ui.button(format!("Presenters of {}", meeting.title));
                        focus_if(&mut self.calendar.focus_to, Return::Roles(meeting.id), &roles);
                        if roles.clicked() {
                            pick = Some(Pick::Roles(meeting.clone()));
                        }
                    }
                    if meeting.state == MeetingState::Scheduled {
                        let edit = ui.button(format!("Edit {}", meeting.title));
                        focus_if(&mut self.calendar.focus_to, Return::Edit(meeting.id), &edit);
                        if edit.clicked() {
                            pick = Some(Pick::Edit(meeting.clone()));
                        }
                        let cancel = ui.button(format!("Cancel {}", meeting.title));
                        focus_if(&mut self.calendar.focus_to, Return::Cancel(meeting.id), &cancel);
                        if cancel.clicked() {
                            pick = Some(Pick::AskCancel(meeting.id));
                        }
                    }
                });
            });
        }
        pick
    }

    fn meeting_form_ui(&mut self, ui: &mut Ui) -> Option<Pick> {
        let repeat = self.clock.filter(|_| self.meetings_repeat());
        let form = self.calendar.form.as_mut()?;
        let mut pick = None;
        ui.heading(if form.guest.is_some() {
            "Schedule guest meeting"
        } else if form.meeting == 0 {
            "Schedule a meeting"
        } else {
            "Edit the meeting"
        });
        let edit = form.guest.is_none() || !form.saving;
        // Enter in any one-line field saves, as Save does (T370b2); the agenda takes several lines.
        let mut fields = Vec::new();
        if form.meeting == 0 {
            let label = ui.label("Room");
            fields.push(ui.add(crate::one_line(&mut form.room).desired_width(320.0).interactive(edit)).labelled_by(label.id));
        } else {
            ui.label(format!("Room: {}", self.rooms.label(&form.room)));
        }
        let label = ui.label("Title");
        let title = ui.add(crate::one_line(&mut form.title).desired_width(320.0).interactive(edit)).labelled_by(label.id);
        if form.focus {
            title.request_focus();
            form.focus = false;
        }
        fields.push(title);
        let label = ui.label(if self.clock.is_some() { "Start (your time, YYYY-MM-DD HH:MM)" } else { "Start (UTC, YYYY-MM-DD HH:MM)" });
        fields.push(ui.add(crate::one_line(&mut form.start).desired_width(320.0).interactive(edit)).labelled_by(label.id));
        let label = ui.label("Length in minutes");
        fields.push(ui.add(crate::one_line(&mut form.minutes).desired_width(80.0).interactive(edit)).labelled_by(label.id));
        let mut found = Found::default();
        if let Some(clock) = self.clock.filter(|_| self.calendar.finding.offered) {
            let room = self.rooms.named(form.room.trim());
            let minutes = form.minutes.trim().parse().ok().filter(|minutes| (1..=MAX_DURATION).contains(minutes));
            let start_ms = read_start(self.clock, &form.start);
            choice_part(ui, "time", |ui| {
                ui.add_enabled_ui(edit && !room.is_empty(), |ui| {
                    found = self.calendar.finding.ui(ui, clock, (room, form.meeting), start_ms, minutes);
                });
            });
        }
        if let Some(start_ms) = found.start_ms {
            form.start = start_text(self.clock, start_ms);
        }
        let label = ui.label("Agenda");
        ui.add(TextEdit::multiline(&mut form.agenda).desired_rows(4).desired_width(f32::INFINITY).interactive(edit)).labelled_by(label.id);
        if let Some(guest) = &mut form.guest {
            let label = ui.label("Host name");
            fields.push(ui.add(crate::one_line(&mut guest.host_name).desired_width(320.0).interactive(edit)).labelled_by(label.id));
            let label = ui.label("Link expires after");
            ui.add_enabled_ui(edit, |ui| {
                ComboBox::from_id_salt("guest-link-expiry")
                    .selected_text(expiry_label(guest.expiry_days))
                    .show_ui(ui, |ui| {
                        crate::touch_sized(ui);
                        for days in GUEST_EXPIRY_DAYS {
                            ui.selectable_value(&mut guest.expiry_days, days, expiry_label(days));
                        }
                    })
                    .response
                    .labelled_by(label.id);
            });
        }
        let start_ms = read_start(self.clock, &form.start);
        let series = &self.calendar.series;
        choice_part(ui, "repeat", |ui| match (repeat, form.meeting) {
            (Some(clock), 0) if form.guest.is_none() => form.repeat.new_ui(ui, clock, start_ms),
            (Some(clock), 1..) if series.goes_on(form.meeting) => {
                form.repeat.change_ui(ui, clock, series, (form.meeting, form.version), start_ms);
            }
            _ => {}
        });
        let enter = fields.iter().any(|field| field.lost_focus()) && ui.input(|input| input.key_pressed(Key::Enter));
        if form.conflict {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Someone changed this meeting since you opened it, so nothing was saved. Your changes are still here. Reload shows the meeting as it is now, without your changes.",
            );
            if ui.add_enabled(!form.reloading, egui::Button::new("Reload")).clicked() {
                pick = Some(Pick::Reload);
            }
        }
        if let Some(error) = &form.error {
            ui.colored_label(ui.visuals().warn_fg_color, error.as_str());
        }
        let ready = !form.conflict && !form.saving && !form.reloading;
        if enter && ready {
            pick = Some(Pick::Save);
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(ready, egui::Button::new("Save")).clicked() {
                pick = Some(Pick::Save);
            }
            if form.meeting == 0 && form.guest.is_none() && ui.add_enabled(ready && !form.repeat.repeats(), egui::Button::new("Start now")).clicked()
            {
                pick = Some(Pick::StartNow);
            }
            if ui.button("Discard changes").clicked() {
                pick = Some(Pick::Discard);
            }
        });
        if let Some(ask) = found.ask {
            self.ask_free_times(ask);
        }
        pick
    }

    fn calendar_pick(&mut self, pick: Pick) {
        let start_now = matches!(pick, Pick::StartNow);
        match pick {
            Pick::Join(room, meeting) => self.actions.push(Action::Room(Command::JoinMeeting { room, meeting })),
            Pick::Lobby(room, meeting, title) => self.open_guest_lobby(room, meeting, title),
            Pick::File(meeting) => {
                let place = self.label(&meeting.room);
                self.actions.push(Action::Room(Command::MeetingFile { meeting, place, to: None }));
            }
            Pick::SeriesFile(meeting) => {
                let place = self.label(&meeting.room);
                self.actions.push(Action::Room(Command::SeriesFile { meeting, place, to: None }));
            }
            Pick::Attendance(meeting) => self.open_attendance(meeting),
            Pick::Notes(meeting) => self.open_notes(meeting),
            Pick::Roles(meeting) => self.open_meeting_roles(meeting),
            Pick::Answers(meeting) => self.open_answers(meeting),
            Pick::Venue(meeting) => self.open_venues_for(meeting),
            Pick::Edit(meeting) => {
                self.calendar.opener = Some(Return::Edit(meeting.id));
                self.calendar.form = Some(Form::of(&meeting, self.clock));
                self.calendar.finding.clear();
                self.calendar.confirm_cancel = None;
                self.ask_following(meeting.id);
            }
            Pick::AskCancel(meeting) => {
                self.calendar.confirm_cancel = Some(meeting);
                self.calendar.focus_to = Some(Return::Keep(meeting));
                self.ask_following(meeting);
            }
            Pick::Keep => {
                if let Some(meeting) = self.calendar.confirm_cancel.take() {
                    self.calendar.focus_to = Some(Return::Cancel(meeting));
                }
            }
            Pick::Cancel(room, meeting, version) => {
                self.calendar.confirm_cancel = None;
                self.calendar.focus_to = Some(Return::Schedule);
                self.actions.push(Action::Room(Command::CancelMeeting { room, meeting, version }));
            }
            Pick::CancelAll(meeting, version) => {
                self.calendar.confirm_cancel = None;
                self.calendar.focus_to = Some(Return::Schedule);
                self.actions.push(Action::Room(self.calendar.series.cancel(meeting, version)));
            }
            Pick::Discard => {
                if self.calendar.clear_guest_form() {
                    self.actions.push(Action::Room(Command::GuestLobby(GuestCommand::ClosePanel)));
                }
                self.calendar.close_form();
            }
            Pick::Reload => {
                if let Some(form) = self.calendar.form.as_mut() {
                    form.reloading = true;
                }
                self.actions.push(Action::Room(Command::ListMeetings { weeks: self.calendar.weeks }));
            }
            Pick::Save | Pick::StartNow => {
                let now_ms = self.calendar.week.as_ref().map(|week| week.now_ms);
                let Some(form) = self.calendar.form.as_mut() else { return };
                match check(form, self.clock) {
                    Err(error) => form.error = Some(error),
                    Ok(Checked { room, start_ms, duration, title, agenda }) => {
                        // The form shows a direct message by its person (T318).
                        let room = self.rooms.named(&room).to_owned();
                        if let Some(guest) = &form.guest {
                            let host_name = guest.host_name.trim();
                            if !(1..=MAX_GUEST_NAME).contains(&host_name.chars().count()) || host_name.chars().any(char::is_control) {
                                form.error = Some(format!("Enter a host name of 1 to {MAX_GUEST_NAME} characters."));
                                return;
                            }
                            let Some(expires_ms) = now_ms.and_then(|now| now.checked_add(guest.expiry_days * DAY_MS)) else {
                                form.error = Some("Reload the calendar to calculate the link expiry.".to_owned());
                                return;
                            };
                            if expires_ms < start_ms.saturating_add(u64::from(duration) * 60_000) {
                                form.error =
                                    Some("The guests' link expires before the meeting ends. Let it work for more days, up to 30.".to_owned());
                                return;
                            }
                            let draft = GuestMeetingDraft {
                                room,
                                start_ms,
                                duration,
                                title,
                                agenda,
                                host_name: host_name.to_owned(),
                                expires_ms,
                                lobby: true,
                                confirm_direct: false,
                            };
                            form.error = None;
                            form.saving = true;
                            self.guest_lobby.creating = true;
                            self.actions.push(Action::Room(Command::GuestLobby(GuestCommand::Create(draft))));
                            return;
                        }
                        let (meeting, version) = (form.meeting, form.version);
                        let repeat = std::mem::take(&mut form.repeat);
                        let about = About { duration, title, agenda };
                        let series = self.series_wanted(&repeat, (meeting, version), &room, start_ms, &about).filter(|_| !start_now);
                        let About { duration, title, agenda } = about;
                        let command = match series {
                            Some(command) => command,
                            None if start_now => Ok(Command::StartMeetingNow { room, title, duration, agenda }),
                            None => Ok(Command::SaveMeeting { room, meeting, version, start_ms, duration, title, agenda }),
                        };
                        let Some(form) = self.calendar.form.as_mut() else { return };
                        form.repeat = repeat;
                        match command {
                            Err(error) => form.error = Some(error),
                            Ok(command) => {
                                form.error = None;
                                form.saving = true;
                                self.actions.push(Action::Room(command));
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Calendar {
    /// Whether a meeting is being written or changed.
    pub(crate) fn writing(&self) -> bool {
        self.form.is_some()
    }

    /// Show this week. Its meetings are still to be asked for.
    pub(crate) fn this_week(&mut self) {
        self.weeks = 0;
        self.confirm_cancel = None;
    }

    /// What the form asked for is done.
    pub(crate) fn saved(&mut self) {
        if self.form.as_ref().is_some_and(|form| form.saving) {
            self.close_form();
        }
    }

    /// Close the form; focus goes back to the control that opened it, if the area is still showing.
    fn close_form(&mut self) {
        self.form = None;
        let opener = self.opener.take();
        if self.open {
            self.focus_to = opener;
        }
    }

    pub(crate) fn clear_guest_form(&mut self) -> bool {
        if self.form.as_ref().is_some_and(|form| form.guest.is_some()) {
            return self.form.take().is_some_and(|form| form.saving);
        }
        false
    }

    /// The guest meeting being made in `room`, which the form may show as `label`, was made: its title.
    pub(crate) fn finish_guest_creation(&mut self, room: &str, label: &str) -> Option<String> {
        let form = self.form.as_ref().filter(|form| form.guest.is_some() && form.saving && [room, label].contains(&form.room.trim()))?;
        let title = form.title.trim().to_owned();
        self.form = None;
        Some(title)
    }

    pub(crate) fn refuse_guest_creation(&mut self, reason: &str) -> bool {
        let Some(form) = self.form.as_mut().filter(|form| form.guest.is_some() && form.saving) else { return false };
        form.saving = false;
        form.error = Some(reason.to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_field_reads_back_what_it_writes_and_refuses_anything_else() {
        let at = 1_795_694_400_000;
        assert_eq!(parse_start(&start_text(None, at)), Some(at));
        assert_eq!(parse_start("  2026-11-26 12:00 "), Some(at));
        for bad in ["", "2026-11-26", "2026-13-01 10:00", "2026-11-26 25:00", "2026-11-26-1 10:00", "tomorrow 10:00"] {
            assert_eq!(parse_start(bad), None, "{bad:?}");
        }
    }
}
