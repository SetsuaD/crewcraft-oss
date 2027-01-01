//! Commands of the text interface about reactions to messages (task T643).
//!
//! Owns: the words. Called by `main`; calls `signed_in`.

use crewcraft_proto::push::REACTIONS;
use crewcraft_proto::reaction::Reaction;

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::library_commands;
use crate::room_commands::printable;
use crate::signed_in::SignedInSession;

/// What the command list says of these.
pub const COMMANDS: &str = "react <cursor> <like|heart|laugh|surprised|sad|angry|emoji>, unreact <cursor> <the same>, reactions <cursor>";

pub(crate) const E_TOO_MANY_REACTIONS: u16 = 37;
pub(crate) const TOO_MANY: &str = "That message has as many different reactions as one can have.";

/// Run `command` in `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let mut words = command.split_whitespace();
    let word = words.next()?;
    if !matches!(word, "react" | "unreact" | "reactions") {
        return None;
    }
    let cursor = words.next().and_then(|cursor| cursor.parse::<u64>().ok()).filter(|cursor| *cursor != 0);
    Some(match (word, cursor, words.next(), words.next()) {
        ("reactions", Some(cursor), None, _) => list(session, room, cursor),
        ("react" | "unreact", Some(cursor), Some(what), None) => react(session, room, cursor, what, word == "react"),
        _ => Err(format!("Use {COMMANDS}.")),
    })
}

fn react(session: &mut SignedInSession, room: &str, cursor: u64, what: &str, on: bool) -> Result<String, String> {
    let reaction = Reaction::of_words(what).ok_or_else(|| format!("Use one of {}, or one emoji.", REACTIONS.join(", ").to_lowercase()))?;
    if matches!(reaction, Reaction::Emoji(_)) && !session.any_reaction() {
        return Err(format!("This server only knows {}.", REACTIONS.join(", ").to_lowercase()));
    }
    session.react(room, cursor, reaction, on).map_err(|error| why(&error))?;
    Ok(if on { "Done." } else { "Taken back." }.into())
}

fn list(session: &mut SignedInSession, room: &str, cursor: u64) -> Result<String, String> {
    session.sync(room).map_err(|error| why(&error))?;
    let all = session.reactions(room).into_iter().find(|(at, _)| *at == cursor).map(|(_, all)| all).unwrap_or_default();
    let line = |(reaction, people): &(Reaction, Vec<String>)| {
        format!("{}: {}", reaction.words(), people.iter().map(|person| printable(person)).collect::<Vec<_>>().join(", "))
    };
    Ok(if all.is_empty() { "No reactions.".into() } else { all.iter().map(line).collect::<Vec<_>>().join("\n") })
}

fn why(error: &LabError) -> String {
    match error {
        LabError::Chat(ChatError::Rejected(E_TOO_MANY_REACTIONS)) => TOO_MANY.into(),
        LabError::Chat(ChatError::Rejected(5)) => "There is no such message.".into(),
        error => library_commands::why(error),
    }
}
