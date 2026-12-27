//! The commands of the command-line chat about the person's own devices (task T469): list them, sign one out, remove one.
//! `main.rs` reads the line and prints the answer; here each runs on a signed-in session, so a test can drive it.

use crewcraft_desktop_ui::shown_time;
use crewcraft_proto::devices::{EndDevice, OwnDevice};

use crate::lab_client::LabError;
use crate::room_commands::printable;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "devices, device sign-out <number>|others, device remove <number>";

/// Run `command` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, command: &str) -> Option<Result<String, String>> {
    let words: Vec<_> = command.split_whitespace().collect();
    let end = match words[..] {
        ["devices"] => return Some(list(session)),
        ["device", "sign-out", "others"] => Some(EndDevice::SignOutOthers),
        ["device", what @ ("sign-out" | "remove"), number] => match number.parse() {
            Ok(number @ 1..) => Some(if what == "remove" { EndDevice::Remove(number) } else { EndDevice::SignOut(number) }),
            _ => None,
        },
        ["device", ..] => None,
        _ => return None,
    };
    Some(end.map_or_else(|| Err(format!("Use {COMMANDS}.")), |end| finish(session, end)))
}

fn failed(error: LabError) -> String {
    use crate::chat_session::ChatError;
    match error {
        LabError::Chat(ChatError::Unsupported) => "This server does not list your devices.".into(),
        LabError::Chat(ChatError::Rejected(crate::signed_in::E_NO_SUCH_DEVICE)) => "You have no such device.".into(),
        LabError::Chat(ChatError::Rejected(crate::signed_in::E_NOT_ALLOWED)) => "That is the device you are using.".into(),
        error => format!("Devices failed ({error:?})."),
    }
}

fn list(session: &mut SignedInSession) -> Result<String, String> {
    let clock = Some(crate::local_clock::clock());
    let line = |device: OwnDevice| {
        let state = if device.signed_in { "signed in" } else { "signed out" };
        let this = if device.this { ", this device" } else { "" };
        let (seen, added) = (shown_time(clock, device.seen_ms), shown_time(clock, device.added_ms));
        format!("{} {}: {state}{this}, last known use {seen}, added {added}", device.number, printable(&device.name))
    };
    session.list_devices().map(|devices| devices.into_iter().map(line).collect::<Vec<_>>().join("\n")).map_err(failed)
}

fn finish(session: &mut SignedInSession, end: EndDevice) -> Result<String, String> {
    let ended = session.end_device(end).map_err(failed)?;
    Ok(match (end, ended) {
        (EndDevice::Remove(_), _) => "Removed. It is never let in again.".into(),
        (_, 0) => "Signed out already.".into(),
        (_, 1) => "1 device signed out.".into(),
        (_, ended) => format!("{ended} devices signed out."),
    })
}
