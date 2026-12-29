//! Times as the person reads them (task T439): in their own time zone, and without the date when it is today.
//!
//! Owns: `Clock`, what the window must be told to do that, and the words for a time. Called by: the conversation, the
//! thread and Activity (`lib.rs`), and the calendar (T511). The window itself reads no clock and no time zone: the app hands it both, so a test
//! can choose them, and a window without a clock shows UTC and says so.

use crate::utc_time;

/// The current time and the time zone, as the app reads them from the system.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// Now, in Unix milliseconds.
    pub now_ms: fn() -> u64,
    /// How many seconds local time is ahead of UTC at a time in Unix milliseconds (negative: behind).
    pub offset_seconds: fn(u64) -> i32,
}

/// `ms` in the clock's time zone: `14:07` today, `2024-03-05 14:07` on any other day. Without a clock, in UTC.
pub fn shown_time(clock: Option<Clock>, ms: u64) -> String {
    let Some(clock) = clock else { return utc_time(ms) };
    let (shown, today) = (dated_time(Some(clock), ms), dated_time(Some(clock), (clock.now_ms)()));
    match (shown.split_once(' '), today.split_once(' ')) {
        (Some((day, time)), Some((this_day, _))) if day == this_day => time.to_owned(),
        _ => shown,
    }
}

/// `ms` in the clock's time zone with its date, today too: `2024-03-05 14:07`. Without a clock, in UTC, saying so.
pub fn dated_time(clock: Option<Clock>, ms: u64) -> String {
    let Some(clock) = clock else { return utc_time(ms) };
    let shifted = ms.saturating_add_signed(i64::from((clock.offset_seconds)(ms)) * 1000);
    utc_time(shifted).trim_end_matches(" UTC").to_owned()
}
