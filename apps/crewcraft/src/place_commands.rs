//! Where the command-line chat is, and new places to be (task T633): the person's rooms, going to another of them, a new
//! room, a direct message and their own notes. `main.rs` reads the line, prints the answer and goes where it says.

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::room_commands::printable;
use crate::rule_commands::{E_NOT_BY_RULE, NOT_BY_RULE};
use crate::signed_in::SignedInSession;

/// The commands, for the chat's help.
pub const COMMANDS: &str = "rooms, go <room>, room new <name> [| <address>, <address>...], direct <address>, notes";

const E_NO_SUCH_PERSON: u16 = 20;
const E_BAD_NAME: u16 = 21;
const E_TOO_MANY_ROOMS: u16 = 22;

/// What a command came to.
#[derive(Debug, PartialEq, Eq)]
pub struct Done {
    pub says: String,
    /// The room the chat goes on in.
    pub to: Option<String>,
}

/// Run `command` if it is one of these: what came of it, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, command: &str) -> Option<Result<Done, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    let rest = rest.trim();
    Some(match (word, rest) {
        ("rooms", "") => rooms(session).map(|says| Done { says, to: None }),
        ("go", room) => go(session, room),
        ("room", rest) if rest == "new" || rest.starts_with("new ") => new_room(session, rest["new".len()..].trim()),
        ("direct", "") => Err("Use direct <address>.".into()),
        ("direct", person) => direct(session, person),
        ("notes", "") => direct(session, ""),
        _ => return None,
    })
}

fn rooms(session: &mut SignedInSession) -> Result<String, String> {
    let rooms = session.list_rooms().map_err(|error| why(&error))?.ok_or("This server does not list rooms.")?;
    if rooms.is_empty() {
        return Ok("You are in no room.".into());
    }
    let lines = rooms.iter().map(|room| {
        let name = match (session.direct_people().get(room), session.room_details().get(room)) {
            (Some(person), _) if person.is_empty() => "Your notes".to_owned(),
            (Some(person), _) => format!("Direct message with {}", printable(person)),
            (None, Some((name, _))) => printable(name),
            (None, None) => String::new(),
        };
        let archived = if session.archived_rooms().contains(room) { " (archived)" } else { "" };
        format!("{}  {name}{archived}", printable(room)).trim_end().to_owned()
    });
    Ok(lines.collect::<Vec<_>>().join("\n"))
}

fn go(session: &mut SignedInSession, room: &str) -> Result<Done, String> {
    let listed = session.list_rooms().map_err(|error| why(&error))?;
    if room.is_empty() || listed.is_some_and(|rooms| !rooms.iter().any(|listed| listed == room)) {
        return Err("Use go <room> with a room that rooms lists.".into());
    }
    Ok(there(room.to_owned(), ""))
}

fn new_room(session: &mut SignedInSession, what: &str) -> Result<Done, String> {
    let (name, people) = what.split_once('|').unwrap_or((what, ""));
    let people: Vec<_> = people.split(',').map(str::trim).filter(|person| !person.is_empty()).map(str::to_owned).collect();
    if name.trim().is_empty() {
        return Err("Use room new <name> [| <address>, <address>...].".into());
    }
    let room = session.create_room(name.trim(), &people).map_err(|error| why(&error))?;
    Ok(there(room, "The room is made. "))
}

fn direct(session: &mut SignedInSession, person: &str) -> Result<Done, String> {
    let room = session.open_direct(person).map_err(|error| why(&error))?;
    Ok(there(room, ""))
}

fn there(room: String, first: &str) -> Done {
    Done { says: format!("{first}You are in {}.", printable(&room)), to: Some(room) }
}

fn why(error: &LabError) -> String {
    match error {
        LabError::Chat(ChatError::Unsupported) => "This server does not do that.".into(),
        LabError::Chat(ChatError::Rejected(E_NO_SUCH_PERSON)) => "Somebody you named is not on this server. Look with people.".into(),
        LabError::Chat(ChatError::Rejected(E_BAD_NAME)) => "A room name is 1 to 64 characters, none of them invisible.".into(),
        LabError::Chat(ChatError::Rejected(E_TOO_MANY_ROOMS)) => "You have started as many as one person can in a day.".into(),
        LabError::Chat(ChatError::Rejected(E_NOT_BY_RULE)) => NOT_BY_RULE.into(),
        LabError::Usage => "That name or address is too long, or those are too many people.".into(),
        other => format!("That failed ({other:?})."),
    }
}
