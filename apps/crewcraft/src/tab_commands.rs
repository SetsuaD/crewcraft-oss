//! Commands of the text interface about the tabs of a room (task T645): a web page, a document of its library, or notes.
//!
//! Owns: the words, finding a tab by its name, and what a refusal means. Called by `main` and by the app's worker, which says
//! why something was refused; calls `signed_in` and `library_commands`.

use std::path::Path;

use crewcraft_proto::meeting_notes::Notes;
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::tabs::{MAX_TABS, Shows, Tab, TabAsk, Target, address_of, name_of};
use crewcraft_ui_model::notes::merge;

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::library_commands::{self, E_BAD_NAME, E_CONFLICT, E_LIBRARY_FULL, E_NO_SUCH_FILE, E_NOT_ALLOWED};
use crate::room_commands::printable;
use crate::signed_in::SignedInSession;

/// What the command list says of these.
pub const COMMANDS: &str = "tabs, tab page <name> | <address>, tab document <name> | <path in the library>, tab notes <name>, \
                            tab rename <name> | <new name>, tab move <name> | <place>, tab remove <name>, tab read <name>, \
                            tab line <name> | <text>, tab write <name> | <file>";

const E_BAD_TEXT: u16 = 4;
/// How often notes are saved again when somebody else was faster.
const TRIES: usize = 5;

/// Run `command` in `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    if word != "tab" && word != "tabs" {
        return None;
    }
    if !session.tabs_offered() {
        return Some(Err("This server has no tabs.".into()));
    }
    let (what, rest) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let (name, second) = rest.split_once('|').map_or((rest.trim(), ""), |(name, second)| (name.trim(), second.trim()));
    Some(match (word, what, name.is_empty(), second.is_empty()) {
        ("tabs", "", ..) => list(session, room),
        ("tab", "page", false, false) => match address_of(second) {
            Some(address) => add(session, room, name, Target::Page(address)),
            None => Err("That is not the address of a web page.".into()),
        },
        ("tab", "document", false, false) => {
            library_commands::document_at(session, room, second).and_then(|(entry, _)| add(session, room, name, Target::Document(entry.entry)))
        }
        ("tab", "notes", false, true) => add(session, room, name, Target::Notes),
        ("tab", "rename", false, false) => named(session, room, name).and_then(|tab| {
            let name = name_of(second).ok_or_else(|| why(&LabError::Chat(ChatError::Rejected(E_BAD_NAME))))?;
            change(session, room, TabAsk::Rename { tab: tab.id, name: name.to_owned() }, "Renamed.")
        }),
        ("tab", "move", false, false) => named(session, room, name).and_then(|tab| {
            let place = second.parse::<u8>().ok().filter(|place| (1..=MAX_TABS).contains(&usize::from(*place)));
            let place = place.ok_or("Say which place it gets, 1 for the first.")? - 1;
            change(session, room, TabAsk::Move { tab: tab.id, place }, "Moved.")
        }),
        ("tab", "remove", false, true) => {
            named(session, room, name).and_then(|tab| change(session, room, TabAsk::Remove { tab: tab.id }, "Removed."))
        }
        ("tab", "read", false, true) => read(session, room, name),
        ("tab", "line", false, false) => {
            write(
                session,
                room,
                name,
                |notes| if notes.is_empty() { second.to_owned() } else { format!("{}\n{second}", notes.trim_end_matches('\n')) },
            )
        }
        ("tab", "write", false, false) => match std::fs::read_to_string(Path::new(second)) {
            Ok(text) => write(session, room, name, |_| text.replace("\r\n", "\n")),
            Err(error) => Err(format!("{} cannot be read: {error}", printable(second))),
        },
        _ => Err(format!("Use {COMMANDS}.")),
    })
}

fn list(session: &mut SignedInSession, room: &str) -> Result<String, String> {
    let line = |(place, tab): (usize, &Tab)| {
        let shows = match &tab.shows {
            Shows::Page(address) => printable(address),
            Shows::Document { document: Some(document), .. } => {
                format!("{}, {}", printable(&document.name), crewcraft_desktop_ui::short_size(document.size))
            }
            Shows::Document { document: None, .. } => "a document that is in the library no longer".into(),
            Shows::Notes => "notes".into(),
        };
        format!("{} {}: {shows}", place + 1, printable(&tab.name))
    };
    let tabs = session.tabs(room).map_err(|error| why(&error))?.tabs;
    Ok(if tabs.is_empty() { "This room has no tabs.".into() } else { tabs.iter().enumerate().map(line).collect::<Vec<_>>().join("\n") })
}

/// The first tab called `name`, whatever the case.
fn named(session: &mut SignedInSession, room: &str, name: &str) -> Result<Tab, String> {
    let name = name.to_lowercase();
    let tabs = session.tabs(room).map_err(|error| why(&error))?.tabs;
    tabs.into_iter().find(|tab| tab.name.to_lowercase() == name).ok_or_else(|| "There is no tab with that name.".into())
}

fn change(session: &mut SignedInSession, room: &str, change: TabAsk, done: &str) -> Result<String, String> {
    session.change_tabs(room, change).map(|_| done.into()).map_err(|error| why(&error))
}

fn add(session: &mut SignedInSession, room: &str, name: &str, target: Target) -> Result<String, String> {
    let name = name_of(name).ok_or_else(|| why(&LabError::Chat(ChatError::Rejected(E_BAD_NAME))))?;
    change(session, room, TabAsk::Add { name: name.to_owned(), target }, "Added.")
}

fn notes_of(session: &mut SignedInSession, room: &str, name: &str) -> Result<(u32, Notes), String> {
    let tab = named(session, room, name)?;
    if tab.shows != Shows::Notes {
        return Err("That tab has no notes.".into());
    }
    let notes = session.tab_notes(room, tab.id, 0).map_err(|error| why(&error))?;
    Ok((tab.id, notes.unwrap_or_default()))
}

fn read(session: &mut SignedInSession, room: &str, name: &str) -> Result<String, String> {
    let (_, notes) = notes_of(session, room, name)?;
    if notes.text.is_empty() {
        return Ok("Nobody has written anything there.".into());
    }
    let lines: Vec<String> = notes.text.lines().map(printable).collect();
    Ok(format!("{}\nSaved by {}.", lines.join("\n"), printable(&notes.by)))
}

/// Save what `new` makes of the notes, with what somebody else saves meanwhile.
fn write(session: &mut SignedInSession, room: &str, name: &str, new: impl FnOnce(&str) -> String) -> Result<String, String> {
    let (tab, mut now) = notes_of(session, room, name)?;
    let mut text = new(&now.text);
    for _ in 0..TRIES {
        if text.len() > MAX_BODY {
            return Err(format!("Notes can be up to {MAX_BODY} bytes."));
        }
        match session.change_tabs(room, TabAsk::Save { tab, version: now.version, text: text.clone() }) {
            Ok(_) => return Ok("Saved.".into()),
            Err(LabError::Chat(ChatError::Rejected(E_CONFLICT))) => {
                if let Some(newer) = session.tab_notes(room, tab, now.version).map_err(|error| why(&error))? {
                    text = merge(&now.text, &text, &newer.text).0;
                    now = newer;
                }
            }
            Err(error) => return Err(why(&error)),
        }
    }
    Err("Others keep changing the notes. Try again.".into())
}

/// What a refusal means.
pub fn why(error: &LabError) -> String {
    match error {
        LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED)) => "You cannot write in this room, so you cannot change its tabs.".into(),
        LabError::Chat(ChatError::Rejected(E_NO_SUCH_FILE)) => "That is not there any more.".into(),
        LabError::Chat(ChatError::Rejected(E_BAD_NAME)) => "Write a name on one line, and not too long.".into(),
        LabError::Chat(ChatError::Rejected(E_BAD_TEXT)) => "It is too long, or has a character that cannot be saved.".into(),
        LabError::Chat(ChatError::Rejected(E_LIBRARY_FULL)) => format!("A room has up to {MAX_TABS} tabs. Remove one first."),
        error => library_commands::why(error),
    }
}
