//! Meetings that repeat, in the Calendar (task T569): how often a new one is and until when, and whether a change or a
//! cancellation is of one meeting or also of those after it. Those can also go on differently from then on (T646).
//!
//! Owns: `Series` (which of the week's meetings repeat, and what follows the one being changed), `Choice` (what a form says
//! about it), `moved` and `planned`. Called by: `calendar`, which has the form and the week, and `Window::apply`; `moved` and
//! `planned` also by the command line. Calls: `later::repeat`, which works out the times here, where the person's time zone is known, so that
//! "every Monday at 8" stays at 8 when the clocks change.
//!
//! What was chosen goes out as `Command::Series` and comes back in `Update::Series`, with what the server said.

use std::collections::BTreeMap;

use crewcraft_client_core::later::Every;
use crewcraft_client_core::series::{About, Moved, Occurrence, SeriesAct};
use crewcraft_ui_model::Command;
use egui::{RichText, Ui};

use crate::later::{every_words, latest_day, read_day, repeat, times_after, written};
use crate::new_room::part;
use crate::quiet::{at_local, local};
use crate::{Action, Clock, Window, live_label, shown_time};

/// What the calendar knows about meetings that repeat.
#[derive(Default)]
pub(crate) struct Series {
    offered: bool,
    /// A series can go on differently from one of its meetings on (T646).
    plans: bool,
    /// How often there is one, for each meeting of the week that repeats.
    every: BTreeMap<u64, Every>,
    /// The meeting that is being changed or cancelled, and those of its series from it on.
    following: Option<(u64, Vec<Occurrence>)>,
}

impl Series {
    /// `, every week` for a meeting that repeats.
    pub(crate) fn words(&self, meeting: u64) -> String {
        self.every.get(&meeting).map(|every| format!(", {}", every_words(*every).to_lowercase())).unwrap_or_default()
    }

    /// How many meetings come after `meeting` in its series, once the server has said so.
    pub(crate) fn after(&self, meeting: u64) -> usize {
        self.from(meeting).len().saturating_sub(1)
    }

    /// The meetings after `meeting` in its series, once the server has said so.
    pub(crate) fn those_after(&self, meeting: u64) -> Vec<u64> {
        self.from(meeting).iter().map(|one| one.meeting).filter(|one| *one != meeting).collect()
    }

    /// Whether the form of `meeting` can also be about those after it, or about more of them.
    pub(crate) fn goes_on(&self, meeting: u64) -> bool {
        self.after(meeting) > 0 || (self.plans && !self.from(meeting).is_empty())
    }

    /// Whether `meeting` of this week repeats.
    pub(crate) fn repeats(&self, meeting: u64) -> bool {
        self.every.contains_key(&meeting)
    }

    /// How often there is one from `meeting` on, and the day of the last one.
    fn rhythm(&self, clock: Clock, meeting: u64) -> Option<(Every, String)> {
        let all = self.from(meeting);
        let every = all.iter().find(|one| one.meeting == meeting)?.every;
        let last = written(clock, all.iter().map(|one| one.start_ms).max()?);
        Some((every, last.split(' ').next()?.to_owned()))
    }

    fn from(&self, meeting: u64) -> &[Occurrence] {
        let of = self.following.as_ref().filter(|(of, all)| *of == meeting && all.iter().any(|one| one.meeting == meeting));
        of.map_or(&[], |(_, all)| all)
    }

    /// Cancel `meeting`, last seen at `version`, and those after it.
    pub(crate) fn cancel(&self, meeting: u64, version: u64) -> Command {
        let seen = |one: &Occurrence| (one.meeting, if one.meeting == meeting { version } else { one.version });
        Command::Series { act: SeriesAct::Cancel { meetings: self.from(meeting).iter().map(seen).collect() } }
    }
}

/// What the form says about repeating.
#[derive(Default)]
pub(crate) struct Choice {
    /// How often there is one, until `last_day`: for a new meeting, and for a change of several once it says so.
    every: Option<Every>,
    last_day: String,
    /// For a change: those after the meeting are changed too.
    all: bool,
}

impl Choice {
    pub(crate) fn repeats(&self) -> bool {
        self.every.is_some()
    }

    /// The radio buttons for a new meeting that begins at `start_ms`, if what is written is a time.
    pub(crate) fn new_ui(&mut self, ui: &mut Ui, clock: Clock, start_ms: Option<u64>) {
        self.rhythm_ui(ui, true);
        let Some(every) = self.every else { return };
        if self.last_day.is_empty() {
            self.last_day = latest_day(clock);
        }
        self.last_day_ui(ui);
        // What is wrong is said when it is to be saved.
        let words = start_ms.and_then(|first| repeat(clock, first, every, &self.last_day).ok()).and_then(|repeat| {
            let last = shown_time(Some(clock), *repeat.times.last()?);
            Some(format!("These are {} meetings, the last {last}.", repeat.times.len() + 1))
        });
        live_label(ui, "crewcraft-meeting-repeats", RichText::new(words.unwrap_or_default()));
    }

    fn rhythm_ui(&mut self, ui: &mut Ui, once: bool) {
        ui.label("Repeat");
        ui.horizontal_wrapped(|ui| {
            if once {
                ui.radio_value(&mut self.every, None, "Once");
            }
            for every in Every::ALL {
                ui.radio_value(&mut self.every, Some(every), every_words(every));
            }
        });
    }

    fn last_day_ui(&mut self, ui: &mut Ui) {
        let label = ui.label("Last day");
        ui.add(crate::one_line(&mut self.last_day).char_limit(40).desired_width(120.0)).labelled_by(label.id);
    }

    /// Whether those after `meeting`, which the form has at `version` and lets begin at `start_ms`, are changed too, and how
    /// they go on.
    pub(crate) fn change_ui(&mut self, ui: &mut Ui, clock: Clock, series: &Series, named: (u64, u64), start_ms: Option<u64>) {
        let after = series.after(named.0);
        ui.label("This meeting repeats. Change");
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.all, false, "Only this one");
            let words = if after == 0 { "This one and those to come".to_owned() } else { format!("This one and the {after} after it") };
            ui.radio_value(&mut self.all, true, words);
        });
        if !self.all {
            return;
        }
        if after > 0 {
            ui.label("They all get this title, length and agenda. If you change the start, they move by as much.");
        }
        let Some((every, last_day)) = series.rhythm(clock, named.0).filter(|_| series.plans) else { return };
        if self.every.is_none() {
            (self.every, self.last_day) = (Some(every), last_day);
        }
        self.rhythm_ui(ui, false);
        self.last_day_ui(ui);
        // What is wrong is said when it is to be saved.
        let plan = start_ms.and_then(|start_ms| self.plan(clock, series, named, start_ms)?.ok());
        live_label(ui, "crewcraft-meeting-repeats", RichText::new(plan.map(|plan| plan.words(clock)).unwrap_or_default()));
    }

    /// How the meetings after `meeting` go on, if that is to be different from how they do.
    fn plan(&self, clock: Clock, series: &Series, named: (u64, u64), start_ms: u64) -> Option<Result<Planned, String>> {
        let (every, last_day) = series.rhythm(clock, named.0).filter(|_| series.plans)?;
        let wanted = self.every.filter(|wanted| *wanted != every || self.last_day.trim() != last_day)?;
        Some(planned(clock, series.from(named.0), named, start_ms, (wanted, &self.last_day)))
    }
}

/// How a series goes on from one of its meetings on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub every: Every,
    /// Those that stay, each with its start.
    pub stay: Vec<Moved>,
    pub cancelled: Vec<(u64, u64)>,
    /// When there are more.
    pub starts: Vec<u64>,
}

impl Planned {
    pub fn act(self, about: About) -> SeriesAct {
        SeriesAct::Plan { every: self.every, about, meetings: self.stay, cancelled: self.cancelled, starts: self.starts }
    }

    /// What comes of it, before it is saved.
    fn words(&self, clock: Clock) -> String {
        let last = self.stay.iter().map(|one| one.start_ms).chain(self.starts.iter().copied()).max().unwrap_or_default();
        let (stay, cancelled, new) = (self.stay.len(), self.cancelled.len(), self.starts.len());
        format!("{} then, the last {}: {stay} stay, {cancelled} cancelled, {new} new.", count(stay + new), shown_time(Some(clock), last))
    }
}

fn count(count: usize) -> String {
    if count == 1 { "1 meeting".to_owned() } else { format!("{count} meetings") }
}

/// The `meetings` of a series from `meeting` on go on with one of each `every` until `last_day`; `meeting` begins at `start_ms`
/// and is seen at `version`, as for `moved`. Or what is wrong.
///
/// When they go on as often as before, only the end changes: one that was moved stays where it is, and one that was cancelled
/// stays so. Otherwise those stay that are at one of the new times, and there is a new one at each of the others.
pub fn planned(
    clock: Clock,
    meetings: &[Occurrence],
    (meeting, version): (u64, u64),
    start_ms: u64,
    (every, last_day): (Every, &str),
) -> Result<Planned, String> {
    let moved = moved(clock, meetings, (meeting, version), start_ms).ok_or("The meetings after it cannot be moved to that time.")?;
    let (mut starts, last_day) = (times_after(clock, start_ms, every, last_day)?, read_day(clock, last_day)?);
    if local(clock, start_ms).is_none_or(|start| start.date_naive() > last_day) {
        return Err("The last day is before this meeting. Choose a later one.".to_owned());
    }
    let as_before = meetings.iter().any(|one| one.meeting == meeting && one.every == every);
    let in_time = |at_ms: u64| local(clock, at_ms).is_some_and(|at| at.date_naive() <= last_day);
    let stays = |one: &Moved| one.meeting == meeting || if as_before { in_time(one.start_ms) } else { starts.contains(&one.start_ms) };
    let (stay, gone): (Vec<Moved>, Vec<Moved>) = moved.iter().partition(|one| stays(one));
    if as_before {
        let last = moved.iter().map(|one| one.start_ms).max();
        starts.retain(|at_ms| Some(*at_ms) > last);
    } else {
        starts.retain(|at_ms| stay.iter().all(|one| one.start_ms != *at_ms));
    }
    Ok(Planned { every, stay, cancelled: gone.iter().map(|one| (one.meeting, one.version)).collect(), starts })
}

/// Meetings of a series so that `meeting` begins at `start_ms` and the others move by as much, as clocks show it in the
/// clock's time zone. Whoever changes them saw `meeting` at `version`. `None` for a time that cannot be.
pub fn moved(clock: Clock, meetings: &[Occurrence], (meeting, version): (u64, u64), start_ms: u64) -> Option<Vec<Moved>> {
    let was = meetings.iter().find(|one| one.meeting == meeting)?;
    let by = local(clock, start_ms)? - local(clock, was.start_ms)?;
    let each = |one: &Occurrence| {
        if one.meeting == meeting {
            return Some(Moved { meeting, version, start_ms });
        }
        let start_ms = if by.is_zero() { one.start_ms } else { at_local(clock, local(clock, one.start_ms)?.checked_add_signed(by)?)? };
        Some(Moved { meeting: one.meeting, version: one.version, start_ms })
    };
    meetings.iter().map(each).collect()
}

impl Window {
    pub(crate) fn series_offered(&mut self, offered: bool) {
        self.calendar.series = Series { offered, ..Series::default() };
    }

    pub(crate) fn series_plans_offered(&mut self, offered: bool) {
        self.calendar.series.plans = offered;
    }

    /// Whether a new meeting can repeat: its times need a clock.
    pub(crate) fn meetings_repeat(&self) -> bool {
        self.calendar.series.offered && self.clock.is_some()
    }

    /// `meeting` is to be changed or cancelled: ask what follows it, if it repeats.
    pub(crate) fn ask_following(&mut self, meeting: u64) {
        self.calendar.series.following = None;
        if self.meetings_repeat() && self.calendar.series.every.contains_key(&meeting) {
            self.actions.push(Action::Room(Command::Series { act: SeriesAct::From { meeting } }));
        }
    }

    /// The meetings of a series that a form asks for, new or changed; `None` when it is about one meeting. `Err`: what is wrong.
    pub(crate) fn series_wanted(
        &self,
        choice: &Choice,
        (meeting, version): (u64, u64),
        room: &str,
        start_ms: u64,
        about: &About,
    ) -> Option<Result<Command, String>> {
        let clock = self.clock?;
        let act = match (meeting, choice.every) {
            (0, Some(every)) => repeat(clock, start_ms, every, &choice.last_day).map(|repeat| {
                let starts = std::iter::once(start_ms).chain(repeat.times).collect();
                SeriesAct::Make { room: room.to_owned(), every, about: about.clone(), starts }
            }),
            (1.., _)
                if choice.all
                    && let Some(plan) = choice.plan(clock, &self.calendar.series, (meeting, version), start_ms) =>
            {
                plan.map(|plan| plan.act(about.clone()))
            }
            (1.., _) if choice.all => {
                let meetings = moved(clock, self.calendar.series.from(meeting), (meeting, version), start_ms);
                let meetings = meetings.ok_or_else(|| "The meetings after it cannot be moved to that time.".to_owned());
                meetings.map(|meetings| SeriesAct::Change { about: about.clone(), meetings })
            }
            _ => return None,
        };
        Some(act.map(|act| Command::Series { act }))
    }

    /// The server's answer to `act`; when it refused, whether that was because somebody else was first, and why.
    pub(crate) fn series_told(&mut self, act: SeriesAct, answer: Result<Vec<Occurrence>, (bool, String)>) {
        let done = match (act, answer) {
            (SeriesAct::Between { .. }, Ok(meetings)) => {
                self.calendar.series.every = meetings.iter().map(|one| (one.meeting, one.every)).collect();
                return;
            }
            (SeriesAct::From { meeting }, Ok(meetings)) => {
                self.calendar.series.following = Some((meeting, meetings));
                return;
            }
            (SeriesAct::Between { .. }, Err(_)) => return,
            (SeriesAct::From { .. }, Err((_, why))) => return self.notice = Some(why),
            (_, Err((conflict, why))) => return self.calendar_refused(None, conflict, why),
            (SeriesAct::Make { about, .. }, Ok(meetings)) => format!("Scheduled {}: {}.", count(meetings.len()), about.title),
            (SeriesAct::Change { about, .. }, Ok(meetings)) => format!("Changed {}: {}.", count(meetings.len()), about.title),
            (SeriesAct::Plan { about, .. }, Ok(meetings)) => format!("{} from this one on: {}.", count(meetings.len()), about.title),
            (SeriesAct::Cancel { meetings }, Ok(_)) => return self.announcement = Some(format!("Cancelled {}.", count(meetings.len()))),
        };
        self.calendar.saved();
        self.announcement = Some(done);
    }
}

/// A part of the form that has the same place whether or not it says anything, so that what is below keeps the focus.
pub(crate) fn choice_part(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    part(ui, ("crewcraft-meeting", name), add);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const HOUR: u64 = 3_600_000;
    /// 2026-10-20 08:00 UTC, a Tuesday. Clocks here go back an hour on 2026-10-25 at 01:00 UTC.
    const FIRST: u64 = 1_792_483_200_000;
    const WEEK: u64 = 7 * 24 * HOUR;

    fn clock() -> Clock {
        Clock { now_ms: || FIRST - HOUR, offset_seconds: |ms| if ms < 1_792_890_000_000 { 7200 } else { 3600 } }
    }

    #[test]
    fn those_after_a_meeting_move_as_clocks_show_it_and_stay_where_they_are_when_it_does() {
        let every = Every::Week;
        // At 10:00 here each week, which is an hour later for the server from the second on.
        let starts = [FIRST, FIRST + WEEK + HOUR, FIRST + 2 * WEEK + HOUR];
        let all: Vec<_> = (1..).zip(starts).map(|(meeting, start_ms)| Occurrence { meeting, version: 10 + meeting, start_ms, every }).collect();
        let to = |start_ms| moved(clock(), &all, (1, 7), start_ms).unwrap();
        let begin = |moved: &[Moved]| moved.iter().map(|one| one.start_ms).collect::<Vec<_>>();
        assert_eq!(begin(&to(FIRST)), starts);
        // A week later at the same time of the day: the first is then after the change too.
        assert_eq!(begin(&to(FIRST + WEEK + HOUR)), [starts[1], starts[2], starts[2] + WEEK]);
        assert_eq!(begin(&to(FIRST - WEEK)), [FIRST - WEEK, starts[0], starts[1]]);
        assert_eq!(begin(&to(FIRST - HOUR)), starts.map(|start| start - HOUR));
        // The one that was looked at counts as it was seen, the others as they were just told.
        assert_eq!(to(FIRST).iter().map(|one| one.version).collect::<Vec<_>>(), [7, 12, 13]);
        assert_eq!(moved(clock(), &all, (9, 1), FIRST), None);
    }
}
