//! Looking after the people of the server as one of its administrators (task T572): the commands of the command-line chat, and
//! what a refusal means, which the worker says too. `main.rs` reads the line and prints the answer.

use crewcraft_desktop_ui::farewell::farewell_lines;
use crewcraft_desktop_ui::shown_time;
use crewcraft_proto::administration::{AdminAct, Farewell, Listed, Standing};
use crewcraft_ui_model::administration::{Administered, Invited};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::room_commands::printable;
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "server-people [<part of an address>], server-person <address>, server-person add|invite|start-over <address>, server-person remove-device <address> <number>, server-person left-dry-run|left <address> [<colleague who gets their rooms>]";

/// Why the server refused `act` with `code`.
pub(crate) fn refusal(act: &AdminAct, code: u16) -> &'static str {
    match code {
        13 if matches!(act, AdminAct::Leaves { .. }) => "This colleague cannot take over. It must be somebody else, who signs in here.",
        3 => {
            "That is not allowed. You must be an administrator, and people who are administrators or moderators are looked after with the commands on the server."
        }
        4 => "That is not an address people can have.",
        13 => "They have an account already.",
        20 => "There is nobody with this address.",
        28 => "That device is not there any more.",
        _ => "The server could not do it. Its health check says what is wrong.",
    }
}

/// Run `command` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, endpoint: &ServerEndpoint, command: &str) -> Option<Result<String, String>> {
    let words: Vec<_> = command.split_whitespace().collect();
    let to = |person: &str| person.to_owned();
    let act = match words[..] {
        ["server-people"] => return Some(people(session, endpoint, "")),
        ["server-people", part] => return Some(people(session, endpoint, part)),
        ["server-person", "add", person] => AdminAct::Add { person: to(person) },
        ["server-person", "invite", person] => AdminAct::Invite { person: to(person) },
        ["server-person", "start-over", person] => AdminAct::StartOver { person: to(person) },
        ["server-person", "remove-device", person, number] if number.parse::<u64>().is_ok() => {
            AdminAct::RemoveDevice { person: to(person), device: number.parse().unwrap_or(0) }
        }
        ["server-person", how @ ("left-dry-run" | "left"), person] => {
            AdminAct::Leaves { person: to(person), successor: String::new(), now: how == "left" }
        }
        ["server-person", how @ ("left-dry-run" | "left"), person, colleague] => {
            AdminAct::Leaves { person: to(person), successor: to(colleague), now: how == "left" }
        }
        ["server-person", person] if person.contains('@') => AdminAct::Devices { person: to(person) },
        ["server-people" | "server-person", ..] => return Some(Err(format!("Use {COMMANDS}."))),
        _ => return None,
    };
    let done = session.administer(endpoint, act.clone()).map_err(|error| failed(&act, error));
    Some(done.map(|done| said(&act, done)))
}

fn failed(act: &AdminAct, error: LabError) -> String {
    match error {
        LabError::Chat(ChatError::Unsupported) => "You are no administrator of this server.".into(),
        LabError::Chat(ChatError::Rejected(code)) => refusal(act, code).into(),
        error => format!("It failed ({error:?})."),
    }
}

fn people(session: &mut SignedInSession, endpoint: &ServerEndpoint, contains: &str) -> Result<String, String> {
    let (mut lines, mut after) = (Vec::new(), String::new());
    loop {
        let act = AdminAct::People { contains: contains.to_owned(), after: after.clone() };
        let Administered::People { people, more } = session.administer(endpoint, act.clone()).map_err(|error| failed(&act, error))? else {
            return Err("The server's answer was not understood.".into());
        };
        lines.extend(people.iter().map(line));
        match people.last() {
            Some(last) if more => after.clone_from(&last.address),
            _ => return Ok(if lines.is_empty() { "Nobody.".into() } else { lines.join("\n") }),
        }
    }
}

fn line(person: &Listed) -> String {
    let standing = match person.standing {
        Standing::ToCome => "has not joined yet".to_owned(),
        Standing::NoDevice => "no device".to_owned(),
        Standing::Active if person.devices == 1 => "1 device".to_owned(),
        Standing::Active => format!("{} devices", person.devices),
    };
    let administrator = if person.administrator { ", administrator" } else { "" };
    let moderator = if person.moderator { ", moderator" } else { "" };
    format!("{}: {standing}{administrator}{moderator}", printable(&person.address))
}

fn farewell_said(farewell: &Farewell) -> String {
    farewell_lines(farewell).iter().map(|line| printable(line)).collect::<Vec<_>>().join("\n")
}

fn said(act: &AdminAct, done: Administered) -> String {
    let clock = Some(crate::local_clock::clock());
    match (act, done) {
        (_, Administered::Devices(devices)) if devices.is_empty() => "They have no device that can connect.".into(),
        (_, Administered::Devices(devices)) => {
            let line = |device: &crewcraft_proto::devices::OwnDevice| {
                let state = if device.signed_in { "signed in" } else { "signed out" };
                format!("{} {}: {state}, last known use {}", device.number, printable(&device.name), shown_time(clock, device.seen_ms))
            };
            devices.iter().map(line).collect::<Vec<_>>().join("\n")
        }
        (_, Administered::Invited(Invited { link, expires_ms })) => {
            format!("{link}\nWhoever has this link can use it, once, until {}.", shown_time(clock, expires_ms))
        }
        (AdminAct::Leaves { now, .. }, Administered::Farewell(farewell)) => {
            let begin = if *now { "Done." } else { "Nothing is changed yet. This is what would be so:" };
            format!("{begin}\n{}", farewell_said(&farewell))
        }
        (_, Administered::Farewell(farewell)) => farewell_said(&farewell),
        (_, Administered::People { people, .. }) => people.iter().map(line).collect::<Vec<_>>().join("\n"),
        (AdminAct::Add { .. }, Administered::Done(0)) => "They were added already.".into(),
        (AdminAct::Add { .. }, Administered::Done(_)) => "Added. Others can write to them now; an invitation lets them in.".into(),
        (AdminAct::StartOver { .. }, Administered::Done(devices)) => {
            format!("They start over: {devices} of their devices stopped working. A new invitation lets them in again.")
        }
        (_, Administered::Done(_)) => "Removed. It is never let in again.".into(),
    }
}
