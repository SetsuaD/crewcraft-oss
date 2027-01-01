//! Commands of the text interface about teams and their channels (task T533).
//!
//! Owns: the words, what they print, and what a refusal means. Called by `main`; calls `signed_in`. The people of a team
//! are those of its General room, so `members` and `member` there are the commands for them, and in a private channel for
//! its own (task T536).

use crewcraft_proto::members::MemberRole;
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::teams::{ChannelKind, Team, TeamAsk};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::room_commands::printable;
use crate::rule_commands::{E_NOT_BY_RULE, NOT_BY_RULE};
use crate::signed_in::SignedInSession;

/// What the command list says of these.
pub const COMMANDS: &str = "teams, team new <name>, team copy <name>, team rename <name>, team archive, team restore, channel new <name>, channel private <name>, channel share|unshare <team>";

const E_NO_SUCH_ROOM: u16 = 1;
const E_NOT_ALLOWED: u16 = 3;
const E_RATE_LIMITED: u16 = 2;
const E_CONFLICT: u16 = 13;
const E_BAD_NAME: u16 = 21;
const E_TOO_MANY_ROOMS: u16 = 22;
const E_FIXED_ROOM: u16 = 23;
const E_ROOM_FULL: u16 = 25;
const E_NAME_TAKEN: u16 = 32;

/// Run `command` in `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    let (what, name) = rest.trim().split_once(' ').map_or((rest.trim(), ""), |(what, name)| (what, name.trim()));
    let asked = matches!((word, what), ("teams", "") | ("team" | "channel", _));
    if !asked {
        return None;
    }
    if !session.teams_offered() {
        return Some(Err("This server has no teams.".into()));
    }
    Some(match (word, what) {
        ("teams", _) => teams(session),
        ("team", "new") if !name.is_empty() => made(session.team(&TeamAsk::Create { name: name.into(), people: Vec::new() }), "The team"),
        ("team", "copy") if !name.is_empty() && !session.makes_teams_like() => {
            Err("This server cannot start a team with the channels of another.".into())
        }
        ("team", "copy") if !name.is_empty() => {
            let ask = |like| TeamAsk::CreateLike { name: name.into(), people: Vec::new(), like };
            team_of(session, room).and_then(|like| made(session.team(&ask(like)), "The team"))
        }
        ("team", "rename") if !name.is_empty() => match team_of(session, room) {
            Ok(team) => match session.team(&TeamAsk::Rename { team, name: name.into() }) {
                Ok(_) => Ok("Done.".into()),
                Err(error) => Err(why(&error)),
            },
            Err(why) => Err(why),
        },
        ("team", "archive" | "restore") if name.is_empty() => archive(session, room, what == "archive"),
        ("channel", "share" | "unshare") if !name.is_empty() => share(session, room, name, what == "share"),
        ("channel", "new" | "private") if !name.is_empty() => {
            let private = what == "private";
            let ask = |team| TeamAsk::AddChannel { team, name: name.into(), private };
            team_of(session, room).and_then(|team| made(session.team(&ask(team)), if private { "The private channel" } else { "The channel" }))
        }
        _ => Err(format!("Use {COMMANDS}.")),
    })
}

/// `team archive` and `team restore` (task T538), from any of its channels: they are General's.
fn archive(session: &mut SignedInSession, room: &str, away: bool) -> Result<String, String> {
    if !session.archives_rooms() {
        return Err("This server does not archive rooms.".into());
    }
    team_of(session, room)?;
    let general = session.team_of(room).and_then(|team| team.channels.iter().find(|(_, kind)| *kind == ChannelKind::General));
    let Some((general, _)) = general.cloned() else { return Err("The server did not say which channel is General.".into()) };
    match session.describe_room(&general, Detail::Archived, if away { ARCHIVED } else { "" }) {
        Ok(_) if away => Ok("The team is archived: nobody can write in its channels until it is restored.".into()),
        Ok(_) => Ok("The team is restored.".into()),
        Err(LabError::Chat(ChatError::Rejected(E_CONFLICT))) => {
            Err("There is a call in a channel of the team. Archive it when the call is over.".into())
        }
        Err(error) => Err(why(&error)),
    }
}

/// `channel share` and `channel unshare` (task T539), with the team called `named`: one of the person's, or one the channel is
/// shared with.
fn share(session: &mut SignedInSession, room: &str, named: &str, on: bool) -> Result<String, String> {
    if !session.shares_channels() {
        return Err("This server does not share channels between teams.".into());
    }
    team_of(session, room)?;
    let among: Vec<(String, String)> = if on {
        session.teams().iter().map(|team| (team.team.clone(), team.name.clone())).collect()
    } else {
        session
            .shared_channels()
            .iter()
            .find(|channel| channel.room == room)
            .into_iter()
            .flat_map(|channel| channel.teams.iter().skip(1))
            .cloned()
            .collect()
    };
    let found: Vec<_> = among.into_iter().filter(|(_, name)| name.to_lowercase() == named.to_lowercase()).collect();
    let [(team, name)] = found.as_slice() else {
        return Err(match (found.is_empty(), on) {
            (true, true) => format!("You are in no team called {named}."),
            (true, false) => format!("This channel is not shared with a team called {named}."),
            (false, _) => format!("There is more than one team called {named}. Rename one of them first."),
        });
    };
    match session.team(&TeamAsk::Share { room: room.to_owned(), team: team.clone(), on }) {
        Ok(_) if on => Ok(format!("Everyone in {} is in this channel now.", printable(name))),
        Ok(_) => Ok(format!("This channel is no longer shared with {}.", printable(name))),
        Err(LabError::Chat(ChatError::Rejected(code))) => Err(share_refusal(code, on).into()),
        Err(error) => Err(why(&error)),
    }
}

/// Why the server did not share a channel with another team, or did not stop.
pub(crate) fn share_refusal(code: u16, on: bool) -> &'static str {
    match code {
        E_NO_SUCH_ROOM => "You are no longer in this channel, or not in that team.",
        E_RATE_LIMITED => "Too many changes at once. Try again in a moment.",
        E_NOT_ALLOWED if on => "Only somebody who is an admin or an owner of both teams can share a channel.",
        E_NOT_ALLOWED => "Only an admin or an owner of one of the two teams can stop sharing the channel.",
        E_FIXED_ROOM => "Only a channel that everyone in its team is in can be shared: not General, and no private one.",
        E_CONFLICT => "The channel or that team is archived. Restore it first.",
        E_NAME_TAKEN => "That team has a channel with this name. Rename one of the two first.",
        E_ROOM_FULL => "The two teams together have more people than a channel has place for.",
        E_TOO_MANY_ROOMS => "The channel is shared with as many teams as it can be, or that team has as many channels as it can have.",
        _ => "The server did not make the change.",
    }
}

/// `teams`: each team with the person's role there, and its channels: the room to give to `--room`, and its name.
fn teams(session: &mut SignedInSession) -> Result<String, String> {
    session.list_rooms().map_err(|error| why(&error))?;
    let name = |room: &str| printable(session.room_details().get(room).map_or(room, |(name, _)| name.as_str()));
    let lines = |team: &Team| {
        let mark = |kind: ChannelKind| if kind == ChannelKind::Private { " (private)" } else { "" };
        let shared = |room: &str| if session.shared_channels().iter().any(|channel| channel.room == room) { " (shared)" } else { "" };
        let away = |room: &str| if session.archived_rooms().contains(room) { " (archived)" } else { "" };
        let channels = team.channels.iter().map(|(room, kind)| format!("\n  {room}  {}{}{}{}", name(room), mark(*kind), shared(room), away(room)));
        format!("{} ({}){}", printable(&team.name), role(team.role), channels.collect::<String>())
    };
    let teams: Vec<String> = session.teams().iter().map(lines).collect();
    Ok(if teams.is_empty() { "You are in no team.".into() } else { teams.join("\n") })
}

fn role(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Guest => "guest",
        MemberRole::Member => "member",
        MemberRole::Admin => "admin",
        MemberRole::Owner => "owner",
    }
}

/// The team that `room` is a channel of, as the server lists it now.
fn team_of(session: &mut SignedInSession, room: &str) -> Result<String, String> {
    session.list_rooms().map_err(|error| why(&error))?;
    session.team_of(room).map(|team| team.team.clone()).ok_or_else(|| "This room is in no team.".into())
}

fn made(answer: Result<Option<String>, LabError>, what: &str) -> Result<String, String> {
    match answer {
        Ok(Some(room)) => Ok(format!("{what} is made. Its room is {room}.")),
        Ok(None) => Ok("Done.".into()),
        Err(error) => Err(why(&error)),
    }
}

fn why(error: &LabError) -> String {
    match error {
        LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM)) => "There is no such team, or you are not in it.".into(),
        LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED)) => "Only the team's owners and admins can do that.".into(),
        LabError::Chat(ChatError::Rejected(E_BAD_NAME)) => "That name cannot be used: it is too long, or has characters that do not show.".into(),
        LabError::Chat(ChatError::Rejected(E_TOO_MANY_ROOMS)) => {
            "There are as many of them as there can be, or you made as many today as one person can.".into()
        }
        LabError::Chat(ChatError::Rejected(E_CONFLICT)) => "The team is archived. Restore it first.".into(),
        LabError::Chat(ChatError::Rejected(E_NOT_BY_RULE)) => NOT_BY_RULE.into(),
        LabError::Chat(ChatError::Rejected(E_NAME_TAKEN)) => "The team has a channel with that name.".into(),
        other => format!("That failed ({other:?})."),
    }
}
