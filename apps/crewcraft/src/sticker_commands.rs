//! Commands of the text interface about the server's stickers (task T641).
//!
//! Owns: the words, finding a sticker by its name, and what a refusal means. Called by `main` and by the app's worker, which
//! says why something was refused; calls `signed_in`.

use crewcraft_proto::stickers::{Sticker, name_of};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::library_commands::{self, E_CONFLICT, E_LIBRARY_FULL, E_NAME_TAKEN, E_NOT_ALLOWED};
use crate::room_commands::printable;
use crate::signed_in::SignedInSession;

/// What the command list says of these.
pub const COMMANDS: &str = "stickers, sticker add <cursor> | <name> [| <file name>], sticker send <name> [| <words>], sticker remove <name>";

const E_BAD_FILE: u16 = 6;

/// Run `command` in `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    if word != "sticker" && word != "stickers" {
        return None;
    }
    if !session.stickers_offered() {
        return Some(Err("This server has no stickers.".into()));
    }
    let (what, rest) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let mut parts = rest.splitn(3, '|').map(str::trim);
    let mut part = || parts.next().unwrap_or_default();
    let (first, second, third) = (part(), part(), part());
    Some(match (word, what, first.is_empty()) {
        ("stickers", "", _) => list(session),
        ("sticker", "add", false) => add(session, room, first, second, third),
        ("sticker", "send", false) => send(session, room, first, second),
        ("sticker", "remove", false) => {
            named(session, first).and_then(|sticker| session.remove_sticker(sticker.file).map(|()| "Removed.".into()).map_err(|error| why(&error)))
        }
        _ => Err(format!("Use {COMMANDS}.")),
    })
}

fn list(session: &mut SignedInSession) -> Result<String, String> {
    let line = |sticker: &Sticker| {
        let (size, by) = (crewcraft_desktop_ui::short_size(sticker.size.into()), printable(&sticker.by));
        format!("{}: {}x{}, {size}, {by}", printable(&sticker.file_name()), sticker.width, sticker.height)
    };
    let stickers = session.stickers().map_err(|error| why(&error))?;
    Ok(if stickers.is_empty() { "There are no stickers.".into() } else { stickers.iter().map(line).collect::<Vec<_>>().join("\n") })
}

/// The sticker called `name`, with or without the ending of its file, whatever the case.
fn named(session: &mut SignedInSession, name: &str) -> Result<Sticker, String> {
    let name = name.to_lowercase();
    let is = |sticker: &Sticker| [sticker.name.to_lowercase(), sticker.file_name().to_lowercase()].contains(&name);
    let stickers = session.stickers().map_err(|error| why(&error))?;
    stickers.into_iter().find(is).ok_or_else(|| "There is no sticker with that name.".into())
}

/// `sticker add <cursor> | <name> [| <file name>]`: the picture of a message of this room, which has to be named when there are
/// several.
fn add(session: &mut SignedInSession, room: &str, cursor: &str, name: &str, file: &str) -> Result<String, String> {
    let cursor = cursor.parse::<u64>().ok().filter(|cursor| *cursor != 0 && !name.is_empty());
    let cursor = cursor.ok_or("Use sticker add <cursor> | <name> [| <file name>].")?;
    let name = name_of(name).ok_or_else(|| why(&LabError::Chat(ChatError::Rejected(library_commands::E_BAD_NAME))))?;
    session.sync(room).map_err(|error| why(&error))?;
    let mut files = session.attachments(room).remove(&cursor).unwrap_or_default();
    files.retain(|attached| file.is_empty() || attached.name == file);
    match &files[..] {
        [] => Err(format!("No such file at {cursor}.")),
        [only] => session.add_sticker(only.file, name).map(|()| format!("{} is a sticker now.", printable(name))).map_err(|error| why(&error)),
        _ => Err("That message has several files. Name one of them.".into()),
    }
}

fn send(session: &mut SignedInSession, room: &str, name: &str, words: &str) -> Result<String, String> {
    let sticker = named(session, name)?;
    let file = session.take_file(room, sticker.file, &sticker.file_name()).map_err(|error| why(&error))?;
    let cursor = session.post_files(room, words, vec![file]).map_err(|error| why(&error))?;
    Ok(format!("Sent at {cursor}."))
}

/// What a refusal means.
pub fn why(error: &LabError) -> String {
    match error {
        LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED)) => "Somebody else added it. A moderator can remove it.".into(),
        LabError::Chat(ChatError::Rejected(E_BAD_FILE)) => "It is not a picture that can be a sticker, or it is over 2 MB.".into(),
        LabError::Chat(ChatError::Rejected(E_CONFLICT)) => "That picture is a sticker already.".into(),
        LabError::Chat(ChatError::Rejected(E_NAME_TAKEN)) => "There is a sticker with that name.".into(),
        LabError::Chat(ChatError::Rejected(E_LIBRARY_FULL)) => "There are too many stickers, or too many of yours. Remove one first.".into(),
        error => library_commands::why(error),
    }
}
