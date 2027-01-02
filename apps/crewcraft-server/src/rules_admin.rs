//! The operator's operations on what people may do (task T656): set one rule, and say what the rules are, for everybody or for one
//! person. The list of them is `room_admin::List::Rules`.
//!
//! Owns: these operations on open stores, their line in the audit log, and the sentence an operator reads when one is refused.
//! Called by: the commands in `main` when no server runs, and by `control` for a running server, so both answer alike. An
//! administrator who sets a rule in the app is in `administration`. Does not own: the rules (`crewcraft_server_core::rules`).
//!
//! Each change leaves one line in the audit log, a refusal or what was so already none:
//! - `rule.set <what> everybody|nobody|only <groups>|except <groups>`

use crewcraft_proto::rules::{Doing, MAX_GROUPS, Who};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::rules::RuleError;

use crate::service_admin::Record;

/// Let only `who` do `what`, both as commands call them. `Ok(false)` when it was so already.
pub fn set(rooms: &mut DurableServer, record: Record<'_>, what: &str, who: &str) -> Result<bool, String> {
    let doing = Doing::from_word(what).ok_or_else(|| format!("there is a rule for each of {}, and not for {what:?}", whats()))?;
    let who = Who::from_words(who)
        .ok_or_else(|| format!("say for whom: everybody, nobody, only <group>,<group> or except <group>,<group>, with up to {MAX_GROUPS} groups"))?;
    let changed = rooms.set_rule(doing, who.clone()).map_err(|error| match error {
        RuleError::NoSuchGroup(name) => format!("there is no group {name}; make it with group-add first"),
        RuleError::Bad => "no such rule can be".to_owned(),
        RuleError::Durable(error) => format!("the room store refused: {error:?}"),
    })?;
    if changed {
        record.operator("the rule is set", &["rule.set", doing.word(), &who.words()])?;
    }
    Ok(changed)
}

fn whats() -> String {
    Doing::ALL.map(Doing::word).join(", ")
}

/// `what TAB whom it is for` for each thing there is a rule for, and for one person `what TAB yes or no TAB whom it is for`.
pub(crate) fn lines(rooms: &DurableServer, person: Option<&str>) -> Vec<String> {
    let line = |doing: Doing| {
        let who = rooms.rules().who(doing).words();
        match person {
            None => format!("{}\t{who}", doing.word()),
            Some(person) => format!("{}\t{}\t{who}", doing.word(), if rooms.may(person, doing) { "yes" } else { "no" }),
        }
    };
    Doing::ALL.into_iter().map(line).collect()
}
