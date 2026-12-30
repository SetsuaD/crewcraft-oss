//! How much the server is used, day by day (task T522): counts only, never who or what.
//!
//! Owns: `DurableServer::usage`, called by the server's `usage` command. Everything is counted from what the server keeps
//! anyway; nothing is recorded for it. Imported history is left out, and so are people's own notes, which nobody else may
//! know of, and deleted messages.

use std::collections::BTreeSet;

use chrono::{DateTime, Days, NaiveDate};

use crate::durable::DurableServer;

/// The most days that can be asked for.
pub const MAX_DAYS: u16 = 366;

/// What happened on one day in UTC, or on all days together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// People who wrote a message or were in a call. Reading is not recorded, so it cannot be counted.
    pub people: usize,
    /// Messages people wrote, replies in threads too.
    pub messages: usize,
    /// Messages of service accounts.
    pub by_services: usize,
    /// Files on the messages.
    pub files: usize,
    /// Calls, by the day they started.
    pub calls: usize,
    /// Those of them that ended without anybody else in them.
    pub unanswered: usize,
    /// How long the calls took, so far for one that goes on.
    pub call_ms: u64,
}

/// `Counts`, while it is still known who they are of.
#[derive(Default)]
struct Tally<'a> {
    people: BTreeSet<&'a str>,
    counts: Counts,
}

impl<'a> Tally<'a> {
    fn message(&mut self, author: &'a str, files: usize) {
        self.counts.files += files;
        if crewcraft_proto::service::name_of(author).is_some() {
            self.counts.by_services += 1;
        } else {
            self.counts.messages += 1;
            self.people.insert(author);
        }
    }

    fn finish(self) -> Counts {
        Counts { people: self.people.len(), ..self.counts }
    }
}

fn day_of(ms: u64) -> Option<NaiveDate> {
    Some(DateTime::from_timestamp_millis(i64::try_from(ms).ok()?)?.date_naive())
}

/// The last `days` days up to `now_ms`, oldest first: at least one and at most `MAX_DAYS`.
pub(crate) fn last_days(now_ms: u64, days: u16) -> impl Iterator<Item = NaiveDate> {
    let days = days.clamp(1, MAX_DAYS);
    let first = day_of(now_ms).and_then(|today| today.checked_sub_days(Days::new(u64::from(days) - 1)));
    first.into_iter().flat_map(move |first| first.iter_days().take(usize::from(days)))
}

impl DurableServer {
    /// The last `days` days up to `now_ms`, oldest first, also those on which nothing happened, and all of them together.
    /// At least one day and at most `MAX_DAYS`.
    pub fn usage<'a>(&'a self, now_ms: u64, days: u16) -> (Vec<(NaiveDate, Counts)>, Counts) {
        let mut each: Vec<(NaiveDate, Tally<'a>)> = last_days(now_ms, days).map(|day| (day, Tally::default())).collect();
        let Some((first, _)) = each.first() else { return (Vec::new(), Counts::default()) };
        let first = *first;
        let mut all = Tally::default();
        // Runs `count` on the tally of the day of `ms` and on that of all days, if the day is one of those asked for.
        let mut on = |ms: u64, count: &dyn Fn(&mut Tally<'a>)| {
            let nth = day_of(ms).and_then(|day| usize::try_from(day.signed_duration_since(first).num_days()).ok());
            if let Some((_, tally)) = nth.and_then(|nth| each.get_mut(nth)) {
                count(tally);
                count(&mut all);
            }
        };
        let counted = |slug: &str, room: &crate::room_service::RoomService| !room.is_imported() && !crate::direct::is_notes(&self.server, slug);
        for (slug, room) in self.server.every_room().filter(|(slug, room)| counted(slug, room)) {
            for (cursor, message) in self.previews.get(slug).into_iter().flatten() {
                let Some(ms) = room.sent_ms(*cursor) else { continue };
                let files = self.attachments.get(&(slug.to_owned(), *cursor)).into_iter().flatten();
                let files = files.filter(|file| !self.detached.contains(*file)).count();
                on(ms, &|tally| tally.message(&message.author, files));
            }
        }
        for call in self.calls.every() {
            let alone = call.ended_ms.is_some() && call.joined.len() < 2 && !self.is_guest_call(call.id);
            on(call.started_ms, &|tally| {
                tally.people.extend(call.joined.iter().map(String::as_str));
                tally.counts.calls += 1;
                tally.counts.unanswered += usize::from(alone);
                tally.counts.call_ms += call.ended_ms.unwrap_or(now_ms).saturating_sub(call.started_ms);
            });
        }
        (each.into_iter().map(|(day, tally)| (day, tally.finish())).collect(), all.finish())
    }
}
