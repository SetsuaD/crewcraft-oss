//! The operator's operations on how long messages are kept (task T577): a period for the server or for one room, and what a
//! legal case holds. The list of them is `room_admin::List::Kept`.
//!
//! Owns: these operations on open stores, their lines in the audit log, the sentence an operator reads when one is refused, and
//! removing what is old while the server runs (`remove_old`, called by `later`). Called by: the commands in `main` when no server
//! runs, and by `control` for a running server, so both answer alike. An administrator who sets a period in the app is in
//! `administration`. Does not own: the rules
//! (`crewcraft_server_core::keeping`).
//!
//! Lines in the audit log, none for a refusal or for what was so already:
//! - `retention.set server|<room> forever|<days>|server`
//! - `hold.begin <case> person <email>`, `hold.begin <case> room <room>`, `hold.begin <case> everything`, `hold.end <case>`
//! - `retention.remove <n> messages in <n> rooms`, by `server`, before they go

use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::keeping::{Held, KeepError, MAX_CASE, MAX_DAYS, MAX_HELD, Period};

use crate::audit_file::Audit;
use crate::export::time;
use crate::service_admin::Record;

/// What a room without a period of its own is told to follow.
pub const AS_SERVER: &str = "server";

fn explain(error: KeepError) -> String {
    match error {
        KeepError::NoSuchRoom => "there is no such room".to_owned(),
        KeepError::BadPeriod => format!("say for how many days, from 1 to {MAX_DAYS}, or forever"),
        KeepError::BadCase => format!("give the case a name of up to {MAX_CASE} characters without spaces"),
        KeepError::Full => format!("{MAX_HELD} things are held already; end a case, or hold everything"),
        KeepError::Durable(error) => format!("the room store refused: {error:?}"),
    }
}

/// Keep messages for `period`, `forever` or a number of days, in `room`, or without one wherever no room has a period of its
/// own; `AS_SERVER` takes a room's own away. `Ok(false)` when it was so already.
pub fn keep(rooms: &mut DurableServer, record: Record<'_>, room: Option<&str>, period: &str) -> Result<bool, String> {
    let days = || period.parse().map(Period::Days).map_err(|_| explain(KeepError::BadPeriod));
    let given = match period {
        "forever" => Some(Period::Forever),
        AS_SERVER if room.is_some() => None,
        _ => Some(days()?),
    };
    let changed = rooms.keep_for(room, given, record.now_ms).map_err(explain)?;
    if changed {
        record.operator("the period is changed", &["retention.set", room.unwrap_or(AS_SERVER), period])?;
    }
    Ok(changed)
}

/// Hold for the case `case` the person or room `which`, or with neither everything. `Ok(false)` when it was so already.
pub fn hold<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    case: &str,
    (kind, which): (&str, &str),
) -> Result<bool, String> {
    let what = match kind {
        "person" if accounts.knows(which) || rooms.wrote_something(which) => Held::Person(which.to_owned()),
        "person" => return Err(format!("nobody with the address {which} is or was here, and nothing they wrote")),
        "room" => Held::Room(which.to_owned()),
        "everything" => Held::Everything,
        _ => return Err("the running server does not know how to hold that".to_owned()),
    };
    let changed = rooms.hold(case, Some(what), record.now_ms).map_err(explain)?;
    if changed {
        let parts = ["hold.begin", case, kind, which];
        record.operator("it is held", if which.is_empty() { &parts[..3] } else { &parts })?;
    }
    Ok(changed)
}

/// End the case `case`, with all it holds. `Ok(false)` when there is no such case.
pub fn end(rooms: &mut DurableServer, record: Record<'_>, case: &str) -> Result<bool, String> {
    let changed = rooms.hold(case, None, record.now_ms).map_err(explain)?;
    if changed {
        record.operator("the case is ended", &["hold.end", case])?;
    }
    Ok(changed)
}

/// The periods, what is held, and how much is older than it is kept now.
pub(crate) fn lines(rooms: &DurableServer, now_ms: u64) -> Vec<String> {
    let period = |period: Period| match period {
        Period::Forever => "forever".to_owned(),
        Period::Days(1) => "1 day".to_owned(),
        Period::Days(days) => format!("{days} days"),
    };
    let keeping = rooms.keeping();
    let mut lines = vec![format!("everything\t{}", period(keeping.server()))];
    lines.extend(keeping.rooms().iter().map(|(room, own)| format!("room {room}\t{}", period(*own))));
    for (case, held) in keeping.holds() {
        lines.extend(held.iter().map(|held| match held {
            Held::Everything => format!("hold {case}: everything"),
            Held::Person(person) => format!("hold {case}: person {person}"),
            Held::Room(room) => format!("hold {case}: room {room}"),
        }));
    }
    let old = rooms.old_messages(now_ms, usize::MAX);
    let messages: usize = old.iter().map(|old| old.messages.len()).sum();
    let wait = Some(keeping.from_ms()).filter(|from| messages > 0 && *from > now_ms).and_then(time);
    let wait = wait.map(|from| format!(", not before {from}")).unwrap_or_default();
    lines.push(format!("to remove\t{messages} messages in {} rooms{wait}", old.len()));
    lines
}

/// Remove what is older than it is kept. The audit log has it first, or nothing goes until the next look.
pub(crate) fn remove_old(rooms: &mut DurableServer, audit: &Audit, now_ms: u64) {
    let old = rooms.look_for_old(now_ms);
    if old.is_empty() {
        return;
    }
    let messages: usize = old.iter().map(|old| old.messages.len()).sum();
    let parts = ["retention.remove", &messages.to_string(), "messages in", &old.len().to_string(), "rooms"];
    if audit.record("server", &parts, now_ms).is_ok() {
        // A failure is the journal failing; the listener's own requests report that.
        let _ = rooms.remove_old(&old);
    }
}
