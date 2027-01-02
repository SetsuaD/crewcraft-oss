//! Groups of people, for an administrator on the command line (task T657): the commands `server-groups …`.
//!
//! Owns: the words and the answer in lines. What a refusal means is in `people_commands`. Called by `main` and `people_commands`;
//! calls `signed_in`.

use crewcraft_desktop_ui::server_groups::{group_line, people_line};
use crewcraft_proto::administration::AdminAct;
use crewcraft_proto::people_groups::{GroupAct, GroupsNow};
use crewcraft_ui_model::administration::Administered;

use crate::people_commands::failed;
use crate::room_commands::printable;
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "server-groups, server-groups of <group>, server-groups add <group> <address>, server-groups remove <group> <address>";

/// Run `command` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, endpoint: &ServerEndpoint, command: &str) -> Option<Result<String, String>> {
    let words: Vec<&str> = command.split_whitespace().collect();
    let ["server-groups", rest @ ..] = words.as_slice() else { return None };
    let named = |group: &str| group.trim_start_matches('@').to_lowercase();
    let act = match rest {
        [] => GroupAct::Read { group: None },
        ["of", group] => GroupAct::Read { group: Some(named(group)) },
        ["add", group, person] => GroupAct::PutIn { group: named(group), person: (*person).to_owned() },
        ["remove", group, person] => GroupAct::TakeOut { group: named(group), person: (*person).to_owned() },
        _ => return Some(Err(format!("Use {COMMANDS}."))),
    };
    let act = AdminAct::Groups(act);
    Some(match session.administer(endpoint, act.clone()) {
        Ok(Administered::Groups(now)) => Ok(groups_said(&now)),
        Ok(_) => Err("The server's answer was not understood.".into()),
        Err(error) => Err(failed(&act, error)),
    })
}

/// The groups, or who is in one, in lines.
pub(crate) fn groups_said(now: &GroupsNow) -> String {
    let lines: Vec<String> = match now {
        GroupsNow::All(groups) if groups.is_empty() => vec!["There are no groups of people.".to_owned()],
        GroupsNow::All(groups) => groups.iter().map(|(group, people)| group_line(group, *people)).collect(),
        GroupsNow::One { group, people } if people.is_empty() => vec![format!("There is no group {group}: nobody is in it.")],
        GroupsNow::One { group, people } => [format!("{group}: {}", people_line(people.len()))].into_iter().chain(people.iter().cloned()).collect(),
    };
    lines.iter().map(|line| printable(line)).collect::<Vec<_>>().join("\n")
}
