//! The commands of the command-line chat about the person's own devices (tasks T469, T630): list them, sign one out, remove one,
//! invite another.
//! `main.rs` reads the line and prints the answer; here each runs on a signed-in session, so a test can drive it.

use crewcraft_desktop_ui::shown_time;
use crewcraft_proto::devices::{AuthenticatorCode, EndDevice, OwnDevice};
use crewcraft_ui_model::administration::NotInvited;

use crate::lab_client::LabError;
use crate::room_commands::printable;
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "devices, device invite [authenticator code], device sign-out <number>|others, device remove <number>";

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

/// `device invite [authenticator code]`: a link that adds another device of the person, at `endpoint`. `None` for any other
/// command.
pub fn invite(session: &mut SignedInSession, endpoint: &ServerEndpoint, command: &str) -> Option<Result<String, String>> {
    let words: Vec<_> = command.split_whitespace().collect();
    let code = match words[..] {
        ["device", "invite"] => None,
        ["device", "invite", code] => match AuthenticatorCode::new(code) {
            Some(code) => Some(code),
            None => return Some(Err("An authenticator code has six digits.".to_owned())),
        },
        _ => return None,
    };
    Some(match session.invite_device(endpoint, code) {
        Ok(invited) => {
            let until = shown_time(Some(crate::local_clock::clock()), invited.expires_ms);
            Ok(format!("Open this link on the other device, once, until {until}. Keep it to yourself.\n{}", invited.link))
        }
        Err(error) => Err(match not_invited(&error) {
            Some(NotInvited::CodeNeeded) => "Add the code your authenticator shows: device invite <code>.".to_owned(),
            Some(NotInvited::CodeWrong) => "That code was not accepted. Wait for the next one.".to_owned(),
            Some(NotInvited::Because(why)) => why,
            None => format!("No invitation ({error:?})."),
        }),
    })
}

/// Why the server gave no invitation, when it said so.
pub(crate) fn not_invited(error: &LabError) -> Option<NotInvited> {
    use crate::chat_session::ChatError;
    use crate::signed_in::{E_CODE_NEEDED, E_CODE_WRONG, E_OVER_QUOTA, E_RATE_LIMITED};
    let because = |why: &str| Some(NotInvited::Because(why.to_owned()));
    match error {
        LabError::Chat(ChatError::Rejected(E_CODE_NEEDED)) => Some(NotInvited::CodeNeeded),
        LabError::Chat(ChatError::Rejected(E_CODE_WRONG)) => Some(NotInvited::CodeWrong),
        LabError::Chat(ChatError::Rejected(E_OVER_QUOTA)) => because("You have as many devices as you can have. Remove one first."),
        LabError::Chat(ChatError::Rejected(E_RATE_LIMITED)) => because("Too many tries. Wait a little, then try again."),
        LabError::Chat(ChatError::Unsupported) => because("This server gives no invitation to people themselves. Ask your administrator."),
        LabError::Chat(ChatError::Rejected(_)) => because("The server could not make an invitation."),
        _ => None,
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
