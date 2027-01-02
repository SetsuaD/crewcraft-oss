//! Looking after the people and rooms of the server as one of its administrators (tasks T572 to T574), and how long messages are kept (task T639): the commands of the command-line chat, and
//! what a refusal means, which the worker says too. `main.rs` reads the line and prints the answer.

use crewcraft_desktop_ui::farewell::farewell_lines;
use crewcraft_desktop_ui::server_keeping::{bad_days, kept_line, older_line, typed_days};
use crewcraft_desktop_ui::server_rooms::{changed_line, role_word, room_line};
use crewcraft_desktop_ui::shown_time;
use crewcraft_proto::administration::{AdminAct, Farewell, Listed, Standing};
use crewcraft_proto::keeping::{Keep, Kept};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::rules::RuleAct;
use crewcraft_ui_model::administration::{Administered, Invited};

use crate::chat_session::ChatError;
use crate::group_commands::groups_said;
use crate::lab_client::LabError;
use crate::look_commands::look_said;
use crate::room_commands::printable;
use crate::rule_commands::rules_said;
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "server-people [<part of an address>], server-person <address>, server-person add|invite|start-over <address>, server-person remove-device <address> <number>, server-person left-dry-run|left <address> [<colleague who gets their rooms>], server-rooms [<part of a name or an address>], server-room <short name>, server-room <short name> member|admin|owner|remove <address>, server-keep [<days>|forever [now]], server-room <short name> keep [<days>|forever|server [now]]";

/// Why the server refused `act` with `code`.
pub(crate) fn refusal(act: &AdminAct, code: u16) -> &'static str {
    if let AdminAct::Rooms { .. } | AdminAct::RoomPeople { .. } | AdminAct::RoomMember { .. } = act {
        return match code {
            1 => "There is no such room to look after. Direct messages, archives and channels for a whole team are not among them.",
            3 => "That is not allowed. You must be an administrator. Guests get no other role, and services are looked after on the server.",
            4 => "Such text cannot be looked for.",
            13 => "They have another role by now. Look at the room again.",
            20 => "They are not in the room, or have never signed in and so cannot own it.",
            24 => "A room keeps an owner who can sign in. Make somebody else an owner first.",
            _ => "The server could not do it. Its health check says what is wrong.",
        };
    }
    if let AdminAct::Kept { .. } | AdminAct::KeepFor { .. } = act {
        return match code {
            1 => "There is no such room to look after. Direct messages and archives are not among them.",
            3 => "That is not allowed. You must be an administrator.",
            4 => "That is not a time messages can be kept.",
            _ => "The server could not do it. Its health check says what is wrong.",
        };
    }
    if let AdminAct::Look(_) = act {
        return match code {
            3 => "That is not allowed. You must be an administrator.",
            4 => "A name has up to 64 characters in one line, and a theme is for up to 20 groups.",
            6 => "The server does not take this file.",
            9 => "There is no such theme on the server.",
            13 => "The files of the look on the server do not check out. Its log says what is wrong with them.",
            20 => "One of these groups of people does not exist.",
            25 => "The server has as many themes as it takes. Remove one first.",
            _ => "The server could not do it. Its health check says what is wrong.",
        };
    }
    if let AdminAct::Rules(_) = act {
        return match code {
            3 => "That is not allowed. You must be an administrator.",
            4 => "A rule names up to 20 groups, and a person by their address.",
            20 if matches!(act, AdminAct::Rules(RuleAct::Set { .. })) => "One of these groups of people does not exist.",
            20 => "There is nobody with this address.",
            _ => "The server could not do it. Its health check says what is wrong.",
        };
    }
    if let AdminAct::Groups(_) = act {
        return match code {
            3 => "That is not allowed. You must be an administrator.",
            4 => "That is not the address of a person.",
            20 => "There is nobody with this address. Add them to the people of this server first.",
            21 => "A group's name has up to 32 of a-z, 0-9, - and _, and starts with a letter. It cannot be everyone.",
            25 => "There are as many groups, or as many people in this one, as there can be.",
            32 => "This name mentions somebody here already. Choose another name for the group.",
            _ => "The server could not do it. Its health check says what is wrong.",
        };
    }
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
        ["server-rooms"] => return Some(rooms(session, endpoint, "")),
        ["server-rooms", ..] => return Some(rooms(session, endpoint, command.trim_start().trim_start_matches("server-rooms").trim())),
        ["server-keep", ref how @ ..] => return Some(keep(session, endpoint, "", how)),
        ["server-room", room, "keep", ref how @ ..] => return Some(keep(session, endpoint, room, how)),
        ["server-room", room] => AdminAct::RoomPeople { room: to(room) },
        ["server-room", room, what @ ("member" | "admin" | "owner" | "remove"), person] => {
            let change = match what {
                "member" => MemberChange::MakeMember,
                "admin" => MemberChange::MakeAdmin,
                "owner" => MemberChange::MakeOwner,
                _ => MemberChange::Remove,
            };
            return Some(change_role(session, endpoint, (room, person), change));
        }
        ["server-people" | "server-person" | "server-room", ..] => return Some(Err(format!("Use {COMMANDS}."))),
        _ => return None,
    };
    let done = session.administer(endpoint, act.clone()).map_err(|error| failed(&act, error));
    Some(done.map(|done| said(&act, done)))
}

/// Why `act` was not done, for whoever reads the command line.
pub(crate) fn failed(act: &AdminAct, error: LabError) -> String {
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

fn rooms(session: &mut SignedInSession, endpoint: &ServerEndpoint, contains: &str) -> Result<String, String> {
    let (mut lines, mut after) = (Vec::new(), String::new());
    loop {
        let act = AdminAct::Rooms { contains: contains.to_owned(), after: after.clone() };
        let Administered::Rooms { rooms, more } = session.administer(endpoint, act.clone()).map_err(|error| failed(&act, error))? else {
            return Err("The server's answer was not understood.".into());
        };
        lines.extend(rooms.iter().map(|room| format!("{} {}", printable(&room.room), printable(&room_line(room)))));
        match rooms.last() {
            Some(last) if more => after.clone_from(&last.room),
            _ => return Ok(if lines.is_empty() { "No rooms.".into() } else { lines.join("\n") }),
        }
    }
}

/// Say how long messages are kept, in `room` or on the whole server, or change it as `how` says. When messages would go for good,
/// that is only said, unless `how` ends with `now`.
fn keep(session: &mut SignedInSession, endpoint: &ServerEndpoint, room: &str, how: &[&str]) -> Result<String, String> {
    let mut ask = |act: AdminAct| -> Result<Kept, String> {
        match session.administer(endpoint, act.clone()).map_err(|error| failed(&act, error))? {
            Administered::Kept(kept) => Ok(kept),
            _ => Err("The server's answer was not understood.".into()),
        }
    };
    let line = |kept: &Kept| printable(&kept_line(Some(room).filter(|room| !room.is_empty()), kept));
    let (how, now) = match how {
        [] => return ask(AdminAct::Kept { room: room.to_owned() }).map(|kept| line(&kept)),
        [how] => (*how, false),
        [how, "now"] => (*how, true),
        _ => return Err(format!("Use {COMMANDS}.")),
    };
    let keep = match how {
        "forever" => Keep::Forever,
        "server" if !room.is_empty() => Keep::AsServer,
        days => Keep::Days(typed_days(days).ok_or_else(bad_days)?),
    };
    let act = |now| AdminAct::KeepFor { room: room.to_owned(), keep, now };
    let would = ask(act(false))?;
    if would.older > 0 && !now {
        return Ok(format!("Nothing is changed yet. {} Say it with \"now\" at the end to do it.", older_line(&would)));
    }
    ask(act(true)).map(|kept| format!("Saved. {}", line(&kept)))
}

/// Change somebody in a room. The role they have now is read first, as with `member`.
fn change_role(
    session: &mut SignedInSession,
    endpoint: &ServerEndpoint,
    (room, person): (&str, &str),
    change: MemberChange,
) -> Result<String, String> {
    let look = AdminAct::RoomPeople { room: room.to_owned() };
    let Administered::RoomPeople { people, .. } = session.administer(endpoint, look.clone()).map_err(|error| failed(&look, error))? else {
        return Err("The server's answer was not understood.".into());
    };
    let seen = people.iter().find(|(member, _)| member == person).map_or(MemberRole::Member, |(_, role)| *role);
    let act = AdminAct::RoomMember { room: room.to_owned(), person: person.to_owned(), change, seen };
    match session.administer(endpoint, act.clone()).map_err(|error| failed(&act, error))? {
        Administered::Done(0) => Ok("It was so already.".into()),
        _ => Ok(format!("{} The room has a line that says you did it.", printable(&changed_line(person, change)))),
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
        (_, Administered::RoomPeople { people, more }) => {
            let end = if more { "\nThere are more." } else { "" };
            let lines: Vec<_> = people.iter().map(|(person, role)| format!("{}: {}", printable(person), role_word(*role))).collect();
            format!("{}{end}", lines.join("\n"))
        }
        (_, Administered::Rooms { rooms, .. }) => rooms.iter().map(|room| printable(&room_line(room))).collect::<Vec<_>>().join("\n"),
        (_, Administered::Kept(kept)) => kept_line(None, &kept),
        (_, Administered::Look(now)) => look_said(&now),
        (act, Administered::Rules(now)) => rules_said(act, &now),
        (_, Administered::Groups(now)) => groups_said(&now),
        (_, Administered::People { people, .. }) => people.iter().map(line).collect::<Vec<_>>().join("\n"),
        (AdminAct::Add { .. }, Administered::Done(0)) => "They were added already.".into(),
        (AdminAct::Add { .. }, Administered::Done(_)) => "Added. Others can write to them now; an invitation lets them in.".into(),
        (AdminAct::StartOver { .. }, Administered::Done(devices)) => {
            format!("They start over: {devices} of their devices stopped working. A new invitation lets them in again.")
        }
        (_, Administered::Done(_)) => "Removed. It is never let in again.".into(),
    }
}
