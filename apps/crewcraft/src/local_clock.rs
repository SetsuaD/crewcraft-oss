//! The system's clock and time zone for the window (task T439).
//!
//! Owns: reading them, through `chrono` (the Craft time standard). Called by: `app`. chrono finds the zone the way each
//! system keeps it: the registry on Windows, `/etc/localtime` and the zone files on Linux and Apple systems, and
//! Android's own zone data. When it finds none it answers UTC.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, Offset, TimeZone};
use crewcraft_desktop_ui::Clock;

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
