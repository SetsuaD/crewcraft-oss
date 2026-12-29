//! The system's clock and time zone for the window (task T439).
//!
//! Owns: reading them, through `chrono` (the Craft time standard), and saying a meeting's line by them. Called by: `app`,
//! and the worker and the chat session for meetings (T511). chrono finds the zone the way each
//! system keeps it: the registry on Windows, `/etc/localtime` and the zone files on Linux and Apple systems, and
//! Android's own zone data. When it finds none it answers UTC.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, Offset, TimeZone};
use crewcraft_desktop_ui::{Clock, dated_time, parse_start};
use crewcraft_proto::meeting::MeetingChange;

/// The system's clock, for `Window::set_clock`.
pub fn clock() -> Clock {
    Clock { now_ms, offset_seconds }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok()).unwrap_or(0)
}

/// The zone's offset at `ms`, so a message from summer keeps its summer time in winter. 0 for a time chrono cannot hold.
fn offset_seconds(ms: u64) -> i32 {
    let at = i64::try_from(ms).ok().and_then(DateTime::from_timestamp_millis);
    at.map_or(0, |at| Local.offset_from_utc_datetime(&at.naive_utc()).fix().local_minus_utc())
}

/// A meeting's system line with its start in the clock's time zone. The server has no time zones and writes
/// `scheduled a meeting: <title>, 2026-12-01 14:00 UTC, <length>` (docs/MEETINGS.md); any other line stays as it is.
pub fn meeting_line(clock: Clock, change: MeetingChange, text: &str) -> String {
    let here = || {
        let (before, length) = text.rsplit_once(" UTC, ").filter(|_| matches!(change, MeetingChange::Scheduled | MeetingChange::Edited))?;
        let (title, start) = before.rsplit_once(", ")?;
        Some(format!("{title}, {}, {length}", dated_time(Some(clock), parse_start(start)?)))
    };
    here().unwrap_or_else(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Clock, MeetingChange, meeting_line};

    #[test]
    fn a_meetings_line_says_its_start_here_and_a_title_stays_as_it_is() {
        let clock = Clock { now_ms: || 0, offset_seconds: |_| -6 * 3600 };
        let line = |change, text: &str| meeting_line(clock, change, text);
        let scheduled = "scheduled a meeting: Moved, 2026-12-09 10:00 UTC, 5 min, 2026-12-01 03:00 UTC, 1 h 30 min";
        let here = "scheduled a meeting: Moved, 2026-12-09 10:00 UTC, 5 min, 2026-11-30 21:00, 1 h 30 min";
        assert_eq!(line(MeetingChange::Scheduled, scheduled), here);
        assert_eq!(
            line(MeetingChange::Edited, "edited the meeting: Plan, 2026-12-01 14:00 UTC, 5 min"),
            "edited the meeting: Plan, 2026-12-01 08:00, 5 min"
        );
        let cancelled = "cancelled the meeting: Moved, 2026-12-09 10:00 UTC, 5 min";
        assert_eq!(line(MeetingChange::Cancelled, cancelled), cancelled);
        assert_eq!(line(MeetingChange::Scheduled, "scheduled a meeting: soon"), "scheduled a meeting: soon");
    }
}
