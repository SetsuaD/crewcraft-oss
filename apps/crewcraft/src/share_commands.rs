//! Commands of the text interface about links to a document, for people who are not in its room (task T544).
//!
//! Owns: the words, what they print, and what a refusal means where that differs from a library's. Called by `main`; calls
//! `signed_in` and, for a document's path and saving a file, `library_commands`.

use std::path::Path;

use crewcraft_enroll::share_link::ShareLink;
use crewcraft_proto::library_shares::{Link, MAX_DAYS, Shared};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::library_commands::{E_LIBRARY_FULL, E_NO_SUCH_FILE, E_NOT_ALLOWED, document_at, save_as, why};
use crate::room_commands::{file_failed, printable};
use crate::signed_in::SignedInSession;

/// What the command list says of these.
pub const COMMANDS: &str = "share make <document> [| [<days>] [| save]], share links <document>, share end <document> | <number>, share open <link>, share get <link> [| <folder on this computer>], share save <link> | <file>";

/// How long a link works when nothing is said.
const DAYS: u8 = 7;

/// Run `command` in `room` of `server` if it is one of these: what to say, or why it was not done. `None` for any other
/// command.
pub fn run(session: &mut SignedInSession, server: &str, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    if word != "share" {
        return None;
    }
    if !session.libraries_offered() {
        return Some(Err("This server has no libraries.".into()));
    }
    let (what, rest) = rest.trim().split_once(' ').map_or((rest.trim(), ""), |(what, rest)| (what, rest.trim()));
    let (first, second) = rest.split_once('|').map_or((rest, ""), |(first, second)| (first.trim(), second.trim()));
    Some(match (what, first.is_empty(), second.is_empty()) {
        ("make", false, _) => make(session, server, room, first, second),
        ("links", false, true) => links(session, server, room, first),
        ("end", false, false) => end(session, room, first, second),
        ("open", false, true) => opened(session, server, first).map(|(_, shared)| about(&shared)),
        ("get", false, _) => {
            opened(session, server, first).and_then(|(_, shared)| save_as(session, shared.document.file, shared.document.size, &shared.name, second))
        }
        ("save", false, false) => save(session, server, room, first, second),
        _ => Err(format!("Use {COMMANDS}.")),
    })
}

fn date(at_ms: u64) -> String {
    crewcraft_desktop_ui::shown_time(Some(crate::local_clock::clock()), at_ms)
}

fn link_text(server: &str, share: [u8; 16]) -> Result<String, String> {
    ShareLink::new(server, share).map(|link| link.to_string()).map_err(|_| "There is no link to this server.".to_owned())
}

/// `share make <document> [| [<days>] [| save]]`.
fn make(session: &mut SignedInSession, server: &str, room: &str, path: &str, rest: &str) -> Result<String, String> {
    let (days, rights) = rest.split_once('|').map_or((rest, ""), |(days, rights)| (days.trim(), rights.trim()));
    let days = if days.is_empty() { Some(DAYS) } else { days.parse().ok().filter(|days| (1..=MAX_DAYS).contains(days)) };
    let days = days.ok_or_else(|| format!("A link works for 1 to {MAX_DAYS} days."))?;
    let may_save = match rights {
        "" => false,
        "save" => true,
        _ => return Err("Write save to let people save new versions, or nothing.".into()),
    };
    let (entry, _) = document_at(session, room, path)?;
    let share = session.share_document(room, entry.entry, may_save, days).map_err(|error| not_made(&error))?;
    let what = if may_save { "open it and save new versions" } else { "open it" };
    let days = if days == 1 { "1 day".to_owned() } else { format!("{days} days") };
    Ok(format!("{}\nEverybody with an account here who has this link can {what} for {days}.", link_text(server, share)?))
}

/// `share links <document>`.
fn links(session: &mut SignedInSession, server: &str, room: &str, path: &str) -> Result<String, String> {
    let links = links_of(session, room, path)?;
    if links.is_empty() {
        return Ok("No links.".into());
    }
    let mut lines = Vec::new();
    for (at, link) in links.iter().enumerate() {
        let what = if link.may_save { "open and save" } else { "open" };
        lines.push(format!("{}: {what}, until {}, by {}. {}", at + 1, date(link.until_ms), printable(&link.by), link_text(server, link.share)?));
        lines.extend(link.opened.iter().map(|(person, at_ms)| format!("   opened by {}, {}", printable(person), date(*at_ms))));
    }
    Ok(lines.join("\n"))
}

fn links_of(session: &mut SignedInSession, room: &str, path: &str) -> Result<Vec<Link>, String> {
    let (entry, _) = document_at(session, room, path)?;
    session.document_links(room, entry.entry).map_err(|error| why(&error))
}

/// `share end <document> | <number>`: the number is one of `share links`.
fn end(session: &mut SignedInSession, room: &str, path: &str, number: &str) -> Result<String, String> {
    let links = links_of(session, room, path)?;
    let link = number.parse::<usize>().ok().and_then(|number| links.get(number.checked_sub(1)?));
    let link = link.ok_or_else(|| "Use share end <document> | <number>, with a number of share links.".to_owned())?;
    session.end_share(room, link.share).map(|()| "The link does not work any more.".into()).map_err(|error| why(&error))
}

/// What `link` leads to, which can be downloaded from then on.
fn opened(session: &mut SignedInSession, server: &str, link: &str) -> Result<(ShareLink, Shared), String> {
    let link = ShareLink::parse(link).map_err(|_| "That is no link to a document.".to_owned())?;
    if !link.is_on(server) {
        return Err(format!("This link leads to another server, {}.", link.server()));
    }
    let shared = session.open_share(link.share()).map_err(|error| not_opened(&error))?;
    Ok((link, shared))
}

fn about(shared: &Shared) -> String {
    let what = if shared.may_save { "open it and save new versions" } else { "open it" };
    let document = &shared.document;
    format!(
        "{} ({}), version {}, {}, {}\nShared by {}. You can {what} until {}.",
        printable(&shared.name),
        crewcraft_desktop_ui::short_size(document.size),
        document.version,
        printable(&shared.by),
        date(shared.at_ms),
        printable(&shared.shared_by),
        date(shared.until_ms),
    )
}

/// `share save <link> | <file>`: a file of this computer as the document's next version. It is sent through `room`, where
/// nobody sees it.
fn save(session: &mut SignedInSession, server: &str, room: &str, link: &str, path: &str) -> Result<String, String> {
    let (link, shared) = opened(session, server, link)?;
    if !shared.may_save {
        return Err("With this link you can open the document, but not save it.".into());
    }
    let file = session.upload(room, Path::new(path), &mut |_, _| {}).map_err(|error| file_failed("Sending the file", error))?;
    let version = session.save_share(link.share(), shared.document.version, file.file).map_err(|error| not_saved(&error))?;
    Ok(format!("{} has version {version}.", printable(&shared.name)))
}

/// Why a link was not made.
pub(crate) fn not_made(error: &LabError) -> String {
    match code(error) {
        Some(E_LIBRARY_FULL) => "The document has as many links as it can have. End one first.".to_owned(),
        _ => why(error),
    }
}

/// Why a link was not opened.
pub(crate) fn not_opened(error: &LabError) -> String {
    match code(error) {
        Some(E_NO_SUCH_FILE) => "This link does not work, or not any more.".to_owned(),
        Some(E_LIBRARY_FULL) => "As many people as can have opened this link. Ask for another one.".to_owned(),
        _ => why(error),
    }
}

/// Why no version was saved by a link.
pub(crate) fn not_saved(error: &LabError) -> String {
    match code(error) {
        Some(E_NO_SUCH_FILE) => "The link does not work any more.".to_owned(),
        Some(E_NOT_ALLOWED) => "With this link you can open the document, but not save it.".to_owned(),
        _ => why(error),
    }
}

fn code(error: &LabError) -> Option<u16> {
    if let LabError::Chat(ChatError::Rejected(code)) = error { Some(*code) } else { None }
}
