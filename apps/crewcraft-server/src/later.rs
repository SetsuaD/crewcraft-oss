//! Sending the messages whose time has come (task T487), removing files nobody posted (task T530), emptying the bins of the
//! libraries (task T541) and removing messages older than they are kept (task T577), while the server runs.
//!
//! Owns: how often it looks. What waits, and how one is sent, is `crewcraft_server_core::later`; which files go is
//! `unposted` and `library` there, which messages `keeping`. Run on a thread of its own by `lab_runtime`.

use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use crewcraft_server_core::account_store::AccountStore;
use crewcraft_server_core::durable::DurableServer;

use crate::audit_file::Audit;
use crate::keeping_admin;

/// How often the server looks for messages to send.
const EVERY: Duration = Duration::from_millis(500);

/// Until `stopped`: send every message when its time comes. `authorizer`: whether an external one decides who can use the
/// server. A message whose time came while the server did not run is sent when it runs again.
pub(crate) fn run(
    stopped: &dyn Fn() -> bool,
    accounts: &Mutex<AccountStore>,
    rooms: &Mutex<DurableServer>,
    authorizer: bool,
    audit: &Audit,
    now_ms: &dyn Fn() -> u64,
) {
    while !stopped() {
        let Ok(due) = rooms.lock().map(|rooms| rooms.due(now_ms())) else { return };
        for (number, author) in due {
            // Never both locks at once: a device session takes them in the other order.
            let Ok(may) = accounts.lock().map(|accounts| accounts.can_take_part(&author, authorizer)) else { return };
            let Ok(mut rooms) = rooms.lock() else { return };
            // A failure is the journal failing; the listener's own requests report that.
            let _ = rooms.send_due(number, may, now_ms());
        }
        let Ok(mut rooms) = rooms.lock() else { return };
        let _ = rooms.drop_unposted(now_ms());
        let _ = rooms.empty_bins(now_ms());
        keeping_admin::remove_old(&mut rooms, audit, now_ms());
        drop(rooms);
        thread::sleep(EVERY);
    }
}
