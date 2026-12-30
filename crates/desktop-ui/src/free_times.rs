//! A time for a meeting that suits everybody in its room (task T571): which times are offered in the form of the Calendar, and
//! who is taken at the time that is written there.
//!
//! Owns: `offers`, `at` and `look_between`, which the command line uses too, `Offer` and its words, and `Finding`, the part of
//! the form. Called by: `calendar` and `Window::apply`. Calls: `Command::FreeTimes`. The server tells when people are taken and
//! when they work; which times are good is worked out here, where the person's time zone is known.

use chrono::{Datelike, Days, NaiveTime, Timelike};
use crewcraft_client_core::free_times::{Everybody, TimesAsk};
use crewcraft_client_core::work_hours::Hours;
use crewcraft_proto::meeting::MAX_WINDOW_MS;
use crewcraft_ui_model::Command;
use egui::{Button, RichText, Ui};

use crate::quiet::{at_local, local};
use crate::work_hours::{USUAL, day_name, works_next};
use crate::{Action, Clock, Window, dated_time, live_label};

const MINUTE_MS: u64 = 60_000;
/// How many days are looked at, from the one of the start on.
const DAYS: u64 = 7;
/// Offered times begin at every full and half hour.
const STEP: u32 = 30;
const MAX_OFFERS: usize = 6;
/// The most people that are named for one reason.
const MOST_NAMED: usize = 3;

/// Who has something against a time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offer {
    pub start_ms: u64,
    pub busy: Vec<String>,
    /// Those who are free, but do not work then.
    pub resting: Vec<String>,
    /// Those who may have something else.
    pub perhaps: Vec<String>,
}

impl Offer {
    /// `everybody can come`, or why somebody cannot.
    pub fn words(&self) -> String {
        let named = |(people, before, after): (&Vec<String>, &str, &str)| match people.len() {
            0 => None,
            1..=MOST_NAMED => Some(format!("{before}{}{after}", people.join(", "))),
            count => Some(format!("{before}{count} people{after}")),
        };
        let all = [(&self.busy, "", " busy"), (&self.resting, "", " not at work"), (&self.perhaps, "perhaps ", " busy")];
        let said: Vec<_> = all.into_iter().filter_map(named).collect();
        if said.is_empty() { "everybody can come".to_owned() } else { said.join("; ") }
    }

    /// `Tuesday 2026-12-01 10:00: everybody can come`.
    pub fn line(&self, clock: Clock) -> String {
        let day = local(clock, self.start_ms).map(|at| day_name(at.weekday())).unwrap_or_default();
        format!("{day} {}: {}", dated_time(Some(clock), self.start_ms), self.words())
    }
}

/// What the server is to look at for a meeting that is to begin at about `start_ms`: from midnight before it on, in the past
/// from today on.
pub fn look_between(clock: Clock, start_ms: u64) -> Option<(u64, u64)> {
    let day = local(clock, start_ms.max((clock.now_ms)()))?.date_naive();
    let from_ms = at_local(clock, day.and_time(NaiveTime::MIN).and_utc())?;
    Some((from_ms, from_ms + MAX_WINDOW_MS))
}

/// Who has something against `minutes` from `start_ms` on.
pub fn at(all: &Everybody, start_ms: u64, minutes: u16) -> Offer {
    let end_ms = start_ms + u64::from(minutes) * MINUTE_MS;
    let mut offer = Offer { start_ms, ..Offer::default() };
    for one in &all.people {
        let taken = |perhaps| one.taken.iter().any(|taken| taken.perhaps == perhaps && taken.from_ms < end_ms && taken.until_ms > start_ms);
        let rests = |hours: &Hours| works_next(hours, start_ms).is_some() || works_next(hours, end_ms - 1).is_some();
        let list = if taken(false) {
            &mut offer.busy
        } else if one.hours.as_ref().is_some_and(rests) {
            &mut offer.resting
        } else if taken(true) {
            &mut offer.perhaps
        } else {
            continue;
        };
        list.push(one.person.clone());
    }
    offer
}

/// Times for a meeting of `minutes` in the days from `from_ms` on, the best first: when the fewest cannot come, then when the
/// fewest are not at work or may have something else, then the earliest. They are at the asking person's working hours, and
/// one in the morning and one in the afternoon of a day.
pub fn offers(clock: Clock, all: &Everybody, (from_ms, to_ms): (u64, u64), minutes: u16) -> Vec<Offer> {
    let Some(first) = local(clock, from_ms).map(|at| at.date_naive()) else { return Vec::new() };
    let own = all.people.first().and_then(|me| me.hours).unwrap_or(USUAL);
    let length = u64::from(minutes) * MINUTE_MS;
    let works = |start_ms: &u64| {
        let offset = i16::try_from((clock.offset_seconds)(*start_ms) / 60).unwrap_or(0);
        works_next(&Hours { offset, ..own }, *start_ms).is_none()
    };
    let times = (0..DAYS).filter_map(|days| first.checked_add_days(Days::new(days))).flat_map(|day| {
        (0..24 * 60).step_by(STEP as usize).filter_map(move |minute: u32| Some(day.and_time(NaiveTime::from_hms_opt(minute / 60, minute % 60, 0)?)))
    });
    let mut found: Vec<Offer> = times
        .filter_map(|shown| at_local(clock, shown.and_utc()))
        .filter(|start_ms| *start_ms >= (clock.now_ms)() && start_ms + length <= to_ms)
        .filter(works)
        .map(|start_ms| at(all, start_ms, minutes))
        .collect();
    found.sort_by_key(|one| (one.busy.len(), one.resting.len() + one.perhaps.len(), one.start_ms));
    let mut halves = Vec::new();
    found.retain(|one| {
        let half = local(clock, one.start_ms).map(|at| (at.date_naive(), at.hour() < 12));
        let new = halves.len() < MAX_OFFERS && !halves.contains(&half);
        if new {
            halves.push(half);
        }
        new
    });
    found
}

/// The part of the form that finds a time.
#[derive(Default)]
pub(crate) struct Finding {
    pub(crate) offered: bool,
    /// What was asked for last, and the answer to it, or why there is none.
    pub(crate) asked: Option<TimesAsk>,
    pub(crate) told: Option<Result<Everybody, String>>,
    /// The offers for a meeting of these minutes.
    pub(crate) offers: Option<(u16, Vec<Offer>)>,
}

impl Finding {
    /// Forget what was found, for another form.
    pub(crate) fn clear(&mut self) {
        *self = Self { offered: self.offered, ..Self::default() };
    }

    /// Draw it for a meeting of `minutes` in `room` at `start_ms`, if those can be read; `besides` is the meeting that is
    /// changed, 0 for a new one. What to ask the server for, and the start that was picked.
    pub(crate) fn ui(&mut self, ui: &mut Ui, clock: Clock, (room, besides): (&str, u64), start_ms: Option<u64>, minutes: Option<u16>) -> Found {
        let mut found = Found::default();
        if ui.button("Find a time").clicked()
            && let Some((from_ms, to_ms)) = look_between(clock, start_ms.unwrap_or(0))
        {
            let ask = TimesAsk { room: room.to_owned(), besides, from_ms, to_ms };
            self.clear();
            self.asked = Some(ask.clone());
            found.ask = Some(ask);
        }
        // Another room was written since.
        let asked = self.asked.as_ref().filter(|ask| ask.room == room);
        let mut says = String::new();
        let mut offers: &[Offer] = &[];
        match (asked, &self.told, minutes) {
            (None, ..) => {}
            (Some(_), None, _) => "Looking when everybody can come…".clone_into(&mut says),
            (Some(_), Some(Err(why)), _) => says.clone_from(why),
            (Some(_), Some(Ok(_)), None) => "Write the length in minutes, to see which times are free.".clone_into(&mut says),
            (Some(ask), Some(Ok(all)), Some(minutes)) => {
                if self.offers.as_ref().is_none_or(|(of, _)| *of != minutes) {
                    self.offers = Some((minutes, crate::free_times::offers(clock, all, (ask.from_ms, ask.to_ms), minutes)));
                }
                offers = self.offers.as_ref().map_or(&[], |(_, offers)| offers);
                let known = |start_ms: &u64| (ask.from_ms..ask.to_ms).contains(start_ms);
                says = match start_ms.filter(known) {
                    Some(start_ms) => format!("{}.", at(all, start_ms, minutes).line(clock)),
                    None => "Find a time looks at the week from the start on. Press it again for another week.".to_owned(),
                };
                if all.more {
                    says.push_str(" The room has more people, who were not looked at.");
                }
                if offers.is_empty() {
                    says.push_str(" There is no time to offer in that week.");
                }
            }
        }
        live_label(ui, "crewcraft-free-times", RichText::new(says));
        for offer in offers {
            if ui.add(Button::new(offer.line(clock)).wrap()).clicked() {
                found.start_ms = Some(offer.start_ms);
            }
        }
        found
    }
}

/// What the person did there.
#[derive(Default)]
pub(crate) struct Found {
    pub(crate) ask: Option<TimesAsk>,
    pub(crate) start_ms: Option<u64>,
}

impl Window {
    /// The server's answer to `ask`, or why there is none.
    pub(crate) fn free_times_told(&mut self, ask: &TimesAsk, answer: Result<Everybody, String>) {
        let finding = &mut self.calendar.finding;
        if finding.asked.as_ref() == Some(ask) {
            finding.told = Some(answer);
        }
    }

    pub(crate) fn ask_free_times(&mut self, ask: TimesAsk) {
        self.actions.push(Action::Room(Command::FreeTimes { ask }));
    }
}
