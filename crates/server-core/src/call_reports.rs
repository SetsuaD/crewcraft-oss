//! How the sound of calls was, day by day (task T580, docs/CALLS.md): why calls had none, or were cut off.
//!
//! Owns: `DurableServer::call_report`, which takes what a person's app says when it leaves a call (`Request::CallReport`,
//! called by `connection`), the counts it goes into, rebuilt from the journal's `Op::CallReport`, and
//! `DurableServer::call_quality`, called by the server's `call-quality` command. Who said it and of which call is checked
//! and then forgotten: a record has the day the call started, and numbers. (It stands in the journal near the record of
//! somebody leaving a call, so it is no secret from who can read the journal; the command says nothing of anybody.)

use std::collections::BTreeMap;
use std::ops::AddAssign;

use chrono::NaiveDate;
use crewcraft_proto::call_report::{CallReport, Reached, Worked};

use crate::durable::{DurableError, DurableServer};
use crate::op::Op;
use crate::server::ServerError;
use crate::usage::last_days;

/// Whoever was out of a call sooner than this did not wait for its sound: that it had none says nothing.
pub const PATIENCE_MS: u32 = 5_000;
/// A connection was poor when at least one in this many of its seconds was.
const POOR_PART: u32 = 10;
const DAY_MS: u64 = 86_400_000;

/// How the calls of one day in UTC, or of all days together, were for the people in them. Somebody who was in a call twice
/// counts twice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub reports: usize,
    /// No sound, because the media server never answered this server.
    pub no_server: usize,
    /// No sound, because nothing came through between the media server and the app.
    pub no_way: usize,
    /// The connection was lost on the way, once or more often.
    pub cut: usize,
    pub poor: usize,
    pub no_microphone: usize,
    pub no_speaker: usize,
    /// Those that had a connection, and how long they waited for it together.
    pub connected: usize,
    pub waited_ms: u64,
}

impl Counts {
    /// How long until there was sound, on average. `None` without anybody who had any.
    pub fn wait_ms(&self) -> Option<u64> {
        self.waited_ms.checked_div(self.connected as u64)
    }
}

impl From<&CallReport> for Counts {
    fn from(report: &CallReport) -> Self {
        let waited = report.waited_ms >= PATIENCE_MS;
        let connected = report.reached == Reached::Connected;
        Self {
            reports: 1,
            no_server: usize::from(waited && report.reached == Reached::Nothing),
            no_way: usize::from(waited && report.reached == Reached::Answer),
            cut: usize::from(report.cuts > 0),
            poor: usize::from(report.poor_s > 0 && report.poor_s >= report.connected_s / POOR_PART),
            no_microphone: usize::from(report.microphone != Worked::Yes),
            no_speaker: usize::from(report.speaker != Worked::Yes),
            connected: usize::from(connected),
            waited_ms: if connected { u64::from(report.waited_ms) } else { 0 },
        }
    }
}

impl AddAssign for Counts {
    fn add_assign(&mut self, other: Self) {
        self.reports += other.reports;
        self.no_server += other.no_server;
        self.no_way += other.no_way;
        self.cut += other.cut;
        self.poor += other.poor;
        self.no_microphone += other.no_microphone;
        self.no_speaker += other.no_speaker;
        self.connected += other.connected;
        self.waited_ms = self.waited_ms.saturating_add(other.waited_ms);
    }
}

/// The counts of each day that has any, by the day's number since 1970.
#[derive(Debug, Default)]
pub(crate) struct CallReports(BTreeMap<u32, Counts>);

impl CallReports {
    pub(crate) fn add(&mut self, day: u32, report: &CallReport) {
        *self.0.entry(day).or_default() += report.into();
    }
}

impl DurableServer {
    /// `user`'s app says how the sound of `call` was, as it leaves it. `None`: they were never in such a call.
    /// `RateLimited`: too many requests of theirs.
    pub fn call_report(&mut self, user: &str, call: u64, report: &CallReport, now_ms: u64) -> Result<Option<()>, DurableError> {
        self.check_alive()?;
        let Some(call) = self.calls.get(call).filter(|call| call.joined.contains(user)) else { return Ok(None) };
        let Ok(day) = u32::try_from(call.started_ms / DAY_MS) else { return Ok(None) };
        if !self.server.take_token(user, now_ms) {
            return Err(DurableError::Server(ServerError::RateLimited));
        }
        self.record(&Op::CallReport { day, report: *report })?;
        self.call_reports.add(day, report);
        Ok(Some(()))
    }

    /// The last `days` days up to `now_ms`, oldest first, also those without a report, and all of them together. At least
    /// one day and at most `usage::MAX_DAYS`.
    pub fn call_quality(&self, now_ms: u64, days: u16) -> (Vec<(NaiveDate, Counts)>, Counts) {
        let mut all = Counts::default();
        let each = last_days(now_ms, days).map(|date| {
            let day = date.signed_duration_since(NaiveDate::default()).num_days();
            let counts = u32::try_from(day).ok().and_then(|day| self.call_reports.0.get(&day)).copied().unwrap_or_default();
            all += counts;
            (date, counts)
        });
        (each.collect(), all)
    }
}
