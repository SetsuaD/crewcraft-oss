//! What people may do here, for an administrator on the command line (task T656): the commands `server-rules …`.
//!
//! Owns: the words, the answer in lines, and the sentence for somebody whom a rule keeps from something (`NOT_BY_RULE`). What a
//! refusal means to an administrator is in `people_commands`. Called by `main` and `people_commands`; calls `signed_in`.

use crewcraft_desktop_ui::server_rules::{called, for_whom, why_line};
use crewcraft_proto::administration::AdminAct;
use crewcraft_proto::rules::{Doing, RuleAct, RulesNow, Who};
use crewcraft_ui_model::administration::Administered;

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::people_commands::failed;
use crate::room_commands::printable;
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str =
    "server-rules, server-rules of <address>, server-rules <what> everybody|nobody|only <group>, <group>|except <group>, <group>";

/// The server's code for what a rule keeps somebody from.
pub(crate) const E_NOT_BY_RULE: u16 = 38;
pub(crate) const NOT_BY_RULE: &str = "Your organization does not let you do that.";

/// Why something failed, for a line that says what failed.
pub fn why(error: &LabError) -> String {
    match error {
        LabError::Chat(ChatError::Rejected(E_NOT_BY_RULE)) => NOT_BY_RULE.to_owned(),
        error => format!("{error:?}"),
    }
}

/// Run `command` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, endpoint: &ServerEndpoint, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    if word != "server-rules" {
        return None;
    }
    let (what, rest) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let act = match (what, rest.trim()) {
        ("", _) => RuleAct::Read { person: None },
        ("of", person) if person.contains('@') => RuleAct::Read { person: Some(person.to_owned()) },
        (what, who) => match (Doing::from_word(what), Who::from_words(who)) {
            (Some(doing), Some(who)) => RuleAct::Set { doing, who },
            _ => return Some(Err(format!("Use {COMMANDS}. <what> is {}.", Doing::ALL.map(Doing::word).join(", ")))),
        },
    };
    let act = AdminAct::Rules(act);
    Some(match session.administer(endpoint, act.clone()) {
        Ok(Administered::Rules(now)) => Ok(rules_said(&act, &now)),
        Ok(_) => Err("The server's answer was not understood.".into()),
        Err(error) => Err(failed(&act, error)),
    })
}

/// The rules, or what one person may do, in lines.
pub(crate) fn rules_said(act: &AdminAct, now: &RulesNow) -> String {
    let about_one = matches!(act, AdminAct::Rules(RuleAct::Read { person: Some(_) }));
    let line = |doing: Doing| {
        let who = now.who(doing);
        let says = if about_one { why_line(&who, &now.theirs) } else { for_whom(&who) };
        format!("{} ({}): {}", doing.word(), called(doing), printable(&says))
    };
    let mut lines: Vec<String> = Doing::ALL.into_iter().map(line).collect();
    if !now.groups.is_empty() {
        lines.push(format!("Groups of people: {}", printable(&now.groups.join(", "))));
    }
    lines.join("\n")
}
