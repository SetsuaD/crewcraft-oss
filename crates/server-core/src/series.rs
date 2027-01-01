//! Meetings that repeat (docs/MEETINGS.md, task T569): scheduled together, one at each of the times the app worked out, and
//! changed or cancelled several at once. Each is a meeting like any other, which `meetings` keeps and changes alone; which
//! belong together, and how often whoever made them said there is one, is in `meetings::Meetings`.
//!
//! Owns: `DurableServer::schedule_series/series_between/series_from/change_series/cancel_series/plan_series` (the last for a
//! series that goes on differently, T646), and `apply`, by which a record of these takes effect, live and when
//! `meetings::replay` reads the journal. Called by: `connection`.
//!
//! The room gets one line for all of them, and the journal one record. Titles and agendas are kept once for a series.

use std::collections::BTreeSet;
use std::sync::Arc;

use crewcraft_proto::later::{Every, MAX_AHEAD_MS};
use crewcraft_proto::meeting::{Audience, MeetingChange};
use crewcraft_proto::series::{About, MAX_OCCURRENCES, Moved, Occurrence};

use crate::durable::DurableServer;
use crate::meetings::{Draft, Meeting, MeetingError, Meetings, checked, schedule_words};
use crate::op::{MeetingOp, Op};
use crate::server::Server;

/// The series a meeting is of: its first meeting, and how often there is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Series {
    first: u64,
    pub(crate) every: Every,
}

pub(crate) fn every_words(every: Every) -> &'static str {
    match every {
        Every::Day => "every day",
        Every::Weekday => "every weekday",
        Every::Week => "every week",
        Every::TwoWeeks => "every two weeks",
        Every::Month => "every month",
    }
}

/// Apply a record of a series. `Err` means it does not fit the meetings there are: the journal does not match.
pub(crate) fn apply(server: &mut Server, meetings: &mut Meetings, record: &MeetingOp) -> Result<(), ()> {
    let (meeting, actor, change, text) = match record {
        MeetingOp::SeriesMade { slug, meeting, actor, every, about, starts, .. } => {
            if *meeting != meetings.next + 1 {
                return Err(());
            }
            add(meetings, (slug, actor), Series { first: *meeting, every: *every }, about, starts);
            let first = meetings.meetings.get(meeting).ok_or(())?;
            let words = format!("scheduled a meeting that repeats ({}, {} times): {}", every_words(*every), starts.len(), schedule_words(first));
            (first, actor, MeetingChange::Scheduled, words)
        }
        MeetingOp::SeriesChanged { slug, meeting, actor, about, meetings: moved, .. } => {
            change(meetings, slug, about, moved)?;
            let first = meetings.meetings.get(meeting).ok_or(())?;
            let words = format!("edited {} meetings that repeat: {}", moved.len(), schedule_words(first));
            (first, actor, MeetingChange::Edited, words)
        }
        MeetingOp::SeriesCancelled { slug, meeting, actor, meetings: ids, .. } => {
            for id in ids {
                next_version(meetings, slug, *id)?.cancelled = true;
            }
            let first = meetings.meetings.get(meeting).ok_or(())?;
            (first, actor, MeetingChange::Cancelled, format!("cancelled {} meetings that repeat: {}", ids.len(), first.title))
        }
        MeetingOp::SeriesPlanned { slug, meeting, actor, every, about, meetings: moved, cancelled, starts, .. } => {
            change(meetings, slug, about, moved)?;
            for id in cancelled {
                next_version(meetings, slug, *id)?.cancelled = true;
            }
            let series = Series { first: meetings.series.get(meeting).ok_or(())?.first, every: *every };
            meetings.series.extend(moved.iter().map(|(id, _)| (*id, series)));
            // The new ones are called by whoever called the others, also when an admin of the room plans them.
            let owner = meetings.meetings.get(meeting).ok_or(())?.owner.clone();
            add(meetings, (slug, &owner), series, about, starts);
            let first = meetings.meetings.get(meeting).ok_or(())?;
            let counts = format!("{} stay, {} cancelled, {} new", moved.len(), cancelled.len(), starts.len());
            let words = format!("changed when a meeting repeats ({}; {counts}): {}", every_words(*every), schedule_words(first));
            (first, actor, MeetingChange::Edited, words)
        }
        _ => return Err(()),
    };
    server.meeting_line(&meeting.room, actor, meeting.id, change, meeting.version, &text).map(|_| ()).map_err(|_| ())
}

/// Make a meeting of `series` in `slug`, called by `owner`, at each of `starts`.
fn add(meetings: &mut Meetings, (slug, owner): (&String, &String), series: Series, about: &About, starts: &[u64]) {
    let (title, agenda): (Arc<str>, Arc<str>) = (about.title.as_str().into(), about.agenda.as_str().into());
    for start_ms in starts {
        let id = meetings.next + 1;
        let made = Meeting {
            id,
            room: slug.clone(),
            owner: owner.clone(),
            audience: Audience::Staff,
            title: title.clone(),
            start_ms: *start_ms,
            duration: about.duration,
            agenda: agenda.clone(),
            version: 1,
            cancelled: false,
            calls: BTreeSet::new(),
        };
        meetings.next = id;
        meetings.meetings.insert(id, made);
        meetings.series.insert(id, series);
    }
}

/// Each of `moved` is `about` this and begins at its new start.
fn change(meetings: &mut Meetings, slug: &str, about: &About, moved: &[(u64, u64)]) -> Result<(), ()> {
    let (title, agenda): (Arc<str>, Arc<str>) = (about.title.as_str().into(), about.agenda.as_str().into());
    for (id, start_ms) in moved {
        let one = next_version(meetings, slug, *id)?;
        (one.title, one.agenda, one.start_ms, one.duration) = (title.clone(), agenda.clone(), *start_ms, about.duration);
    }
    Ok(())
}

/// The meeting `id` of a series in `slug` that can still be changed, one version further.
fn next_version<'a>(meetings: &'a mut Meetings, slug: &str, id: u64) -> Result<&'a mut Meeting, ()> {
    if !meetings.series.contains_key(&id) {
        return Err(());
    }
    let one = meetings.meetings.get_mut(&id).filter(|one| one.room == slug && one.open()).ok_or(())?;
    one.version += 1;
    Ok(one)
}

impl DurableServer {
    /// Schedule a meeting in `slug` at each of `starts`, with the checks of `schedule_meeting`: two to `MAX_OCCURRENCES` of
    /// them, each after the one before and the last within `later::MAX_AHEAD_MS`.
    pub fn schedule_series(
        &mut self,
        slug: &str,
        actor: &str,
        (every, about): (Every, &About),
        starts: &[u64],
        now_ms: u64,
    ) -> Result<Vec<Occurrence>, MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        self.may_schedule(slug, actor)?;
        let (Some(first), Some(last)) = (starts.first(), starts.last()) else { return Err(MeetingError::BadField) };
        let go_up = starts.is_sorted_by(|before, after| before < after);
        if !(2..=MAX_OCCURRENCES).contains(&starts.len()) || !go_up || *last > now_ms.saturating_add(MAX_AHEAD_MS) {
            return Err(MeetingError::BadField);
        }
        let about = trimmed(about, [*first, *last], now_ms)?;
        let meeting = self.meetings.next + 1;
        let (slug, actor) = (slug.to_owned(), actor.to_owned());
        self.series_done(MeetingOp::SeriesMade { slug, meeting, actor, now_ms, every, about, starts: starts.to_vec() })?;
        Ok(self.occurrences((meeting..).take(starts.len())))
    }

    /// Those of `meetings_between` that are of a series.
    pub fn series_between(&self, user: &str, from_ms: u64, to_ms: u64) -> Result<Vec<Occurrence>, MeetingError> {
        let page = self.meetings_between(user, from_ms, to_ms)?;
        Ok(self.occurrences(page.meetings.iter().map(|meeting| meeting.id)))
    }

    /// The meetings of the series of `meeting`, from its start on, that can still be changed; none when it is not of a series.
    pub fn series_from(&self, user: &str, meeting: u64) -> Result<Vec<Occurrence>, MeetingError> {
        let from_ms = self.visible(user, meeting).ok_or(MeetingError::NoSuchMeeting)?.start_ms;
        let Some(series) = self.meetings.series.get(&meeting) else { return Ok(Vec::new()) };
        // Some were perhaps added later (T646), so their numbers do not follow each other.
        let of_it = self.meetings.series.range(series.first..).filter(|(_, of)| of.first == series.first).map(|(id, _)| *id);
        let rest = |id: &u64| self.meetings.meetings.get(id).is_some_and(|one| one.open() && (one.start_ms, *id) >= (from_ms, meeting));
        Ok(self.occurrences(of_it.filter(rest)))
    }

    /// Change several meetings of one series, all or none, with the checks of `edit_meeting` for each.
    pub fn change_series(&mut self, actor: &str, about: &About, meetings: &[Moved], now_ms: u64) -> Result<Vec<Occurrence>, MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        let slug = self.changeable_together(actor, meetings.iter().map(|one| (one.meeting, one.version)))?;
        let about = trimmed(about, meetings.iter().map(|one| one.start_ms), now_ms)?;
        let moved: Vec<(u64, u64)> = meetings.iter().map(|one| (one.meeting, one.start_ms)).collect();
        let ids: Vec<u64> = meetings.iter().map(|one| one.meeting).collect();
        let Some(&meeting) = ids.first() else { return Err(MeetingError::BadField) };
        let record = MeetingOp::SeriesChanged { slug: slug.clone(), meeting, actor: actor.to_owned(), now_ms, about, meetings: moved };
        self.series_done(record)?;
        self.venues_follow((&slug, actor), ids.iter().copied(), (None, []), now_ms)?;
        Ok(self.occurrences(ids))
    }

    /// Cancel several meetings of one series, each last seen at a version, all or none, with the checks of `cancel_meeting`.
    pub fn cancel_series(&mut self, actor: &str, meetings: &[(u64, u64)], now_ms: u64) -> Result<(), MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        let slug = self.changeable_together(actor, meetings.iter().copied())?;
        let meetings: Vec<u64> = meetings.iter().map(|(meeting, _)| *meeting).collect();
        let Some(&meeting) = meetings.first() else { return Err(MeetingError::BadField) };
        self.series_done(MeetingOp::SeriesCancelled { slug, meeting, actor: actor.to_owned(), now_ms, meetings })
    }

    /// A series goes on differently (task T646): `meetings` of it stay and change as by `change_series`, `cancelled` are cancelled
    /// as by `cancel_series`, and there is a new one at each of `starts`, which go up; all or none. What those that stay are now,
    /// and the new ones.
    pub fn plan_series(
        &mut self,
        actor: &str,
        (every, about): (Every, &About),
        meetings: &[Moved],
        cancelled: &[(u64, u64)],
        starts: &[u64],
        now_ms: u64,
    ) -> Result<Vec<Occurrence>, MeetingError> {
        self.check_alive().map_err(MeetingError::Durable)?;
        let Some(&Moved { meeting, .. }) = meetings.first() else { return Err(MeetingError::BadField) };
        let slug = self.changeable_together(actor, meetings.iter().map(|one| (one.meeting, one.version)).chain(cancelled.iter().copied()))?;
        let latest = now_ms.saturating_add(MAX_AHEAD_MS);
        let go_up = starts.is_sorted_by(|before, after| before < after);
        if meetings.len() + starts.len() > MAX_OCCURRENCES || !go_up || starts.last().is_some_and(|last| *last > latest) {
            return Err(MeetingError::BadField);
        }
        let about = trimmed(about, meetings.iter().map(|one| one.start_ms).chain(starts.iter().copied()), now_ms)?;
        let first_new = self.meetings.next + 1;
        let moved: Vec<(u64, u64)> = meetings.iter().map(|one| (one.meeting, one.start_ms)).collect();
        let cancelled = cancelled.iter().map(|(meeting, _)| *meeting).collect();
        // The new ones are where the first one is.
        let venue = self.meetings.meetings.get(&meeting).and_then(|first| self.meetings.venue_of(first));
        let (slug_of, by, starts, new) = (slug.clone(), actor.to_owned(), starts.to_vec(), starts.len());
        let record = MeetingOp::SeriesPlanned { slug: slug_of, meeting, actor: by, now_ms, every, about, meetings: moved, cancelled, starts };
        self.series_done(record)?;
        let (stay, new) = (meetings.iter().map(|one| one.meeting), (first_new..).take(new));
        self.venues_follow((&slug, actor), stay.clone(), (venue, new.clone()), now_ms)?;
        Ok(self.occurrences(stay.chain(new)))
    }

    fn series_done(&mut self, record: MeetingOp) -> Result<(), MeetingError> {
        apply(&mut self.server, &mut self.meetings, &record).map_err(|()| MeetingError::NoSuchMeeting)?;
        self.record(&Op::Meeting(record)).map_err(MeetingError::Durable)
    }

    /// The room of `meetings`, which `actor` may change all: different ones of one series, each at its version.
    fn changeable_together(&self, actor: &str, meetings: impl Iterator<Item = (u64, u64)>) -> Result<String, MeetingError> {
        let mut seen = BTreeSet::new();
        let mut of = None;
        for (meeting, version) in meetings {
            let slug = &self.visible(actor, meeting).ok_or(MeetingError::NoSuchMeeting)?.room;
            self.changeable_by(slug, actor, meeting, version)?;
            let series = self.meetings.series.get(&meeting).ok_or(MeetingError::BadField)?;
            let (first, _) = *of.get_or_insert((series.first, slug));
            if first != series.first || !seen.insert(meeting) {
                return Err(MeetingError::BadField);
            }
        }
        of.map(|(_, slug)| slug.clone()).ok_or(MeetingError::BadField)
    }

    /// Those of `meetings` that are of a series.
    fn occurrences(&self, meetings: impl IntoIterator<Item = u64>) -> Vec<Occurrence> {
        let one = |id| {
            let (record, series) = (self.meetings.meetings.get(&id)?, self.meetings.series.get(&id)?);
            Some(Occurrence { meeting: id, version: record.version, start_ms: record.start_ms, every: series.every })
        };
        let mut found: Vec<Occurrence> = meetings.into_iter().filter_map(one).collect();
        found.sort_by_key(|one| (one.start_ms, one.meeting));
        found
    }
}

/// `about` without space around its texts, if a meeting like that may begin at each of `starts`, and none ends in the past.
fn trimmed(about: &About, starts: impl IntoIterator<Item = u64>, now_ms: u64) -> Result<About, MeetingError> {
    let mut texts = None;
    for start_ms in starts {
        texts = Some(checked(&Draft { title: &about.title, start_ms, duration: about.duration, agenda: &about.agenda })?);
        if start_ms.saturating_add(u64::from(about.duration) * 60_000) <= now_ms {
            return Err(MeetingError::BadField);
        }
    }
    let (title, agenda) = texts.ok_or(MeetingError::BadField)?;
    Ok(About { duration: about.duration, title, agenda })
}
