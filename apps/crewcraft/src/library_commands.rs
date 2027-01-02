//! Commands of the text interface about a room's library: its folders, and its documents with their versions (task T541),
//! and the files that go between it and messages (T543).
//!
//! Owns: the words, finding an entry by its path, what they print, and what a refusal means. Called by `main`; calls
//! `signed_in`. A path is written with `/` between the names, whatever the case, from the top of the library.

use std::path::Path;

use crewcraft_proto::library::{Change, Document, Entry, Find, FoundDocument, Page, TOP, Where};

use crate::chat_session::ChatError;
use crate::lab_client::LabError;
use crate::room_commands::{file_failed, label, printable};
use crate::rule_commands::{E_NOT_BY_RULE, NOT_BY_RULE};
use crate::signed_in::SignedInSession;
use crate::worker::{downloads_path, path_in};

/// What the command list says of these.
pub const COMMANDS: &str = "library [list <folder>], library new <folder>, library put <file> [| <folder>], library get <document> [| [<folder on this computer>] [| <version>]], library versions <document>, library again <document> | <version>, library rename <entry> | <new name>, library move <entry> | [<folder>], library copy <document> | [<folder>], library delete <entry>, library bin, library restore <number>, library keep <cursor> [| [<folder>] [| <room>]], library send <document> [| [<words>] [| <room>]], library find [--here] [--every] [<words>], library open";

pub(crate) const E_NO_SUCH_ROOM: u16 = 1;
pub(crate) const E_RATE_LIMITED: u16 = 2;
pub(crate) const E_NOT_ALLOWED: u16 = 3;
const E_NO_STORAGE: u16 = 7;
pub(crate) const E_NO_SUCH_FILE: u16 = 9;
pub(crate) const E_OVER_QUOTA: u16 = 12;
pub(crate) const E_CONFLICT: u16 = 13;
pub(crate) const E_BAD_NAME: u16 = 21;
pub(crate) const E_NAME_TAKEN: u16 = 32;
pub(crate) const E_TOO_DEEP: u16 = 33;
pub(crate) const E_LIBRARY_FULL: u16 = 34;

/// Run `command` in `room` if it is one of these: what to say, or why it was not done. `None` for any other command.
pub fn run(session: &mut SignedInSession, room: &str, command: &str) -> Option<Result<String, String>> {
    let (word, rest) = command.split_once(' ').unwrap_or((command, ""));
    if word != "library" {
        return None;
    }
    if !session.libraries_offered() {
        return Some(Err("This server has no libraries.".into()));
    }
    let (what, rest) = rest.trim().split_once(' ').map_or((rest.trim(), ""), |(what, rest)| (what, rest.trim()));
    let (first, second) = rest.split_once('|').map_or((rest, ""), |(first, second)| (first.trim(), second.trim()));
    Some(match (what, first.is_empty()) {
        ("", _) => list(session, room, ""),
        ("list", _) => list(session, room, rest),
        ("bin", true) => bin(session, room),
        ("new", false) => new_folder(session, room, rest),
        ("put", false) => put(session, room, first, second),
        ("get", false) => get(session, room, first, second),
        ("versions", false) => versions(session, room, rest),
        ("again", false) => again(session, room, first, second),
        ("rename", false) if !second.is_empty() => {
            entry_at(session, room, first).and_then(|entry| change(session, room, Change::Rename { entry: entry.entry, name: second.to_owned() }))
        }
        ("move", false) if rest.contains('|') => entry_at(session, room, first)
            .and_then(|entry| Ok(Change::Move { entry: entry.entry, folder: folder_at(session, room, second)? }))
            .and_then(|asked| change(session, room, asked)),
        ("copy", false) if rest.contains('|') => copy(session, room, first, second),
        ("delete", false) => entry_at(session, room, rest)
            .and_then(|entry| change(session, room, Change::Delete { entry: entry.entry }))
            .map(|_| "Deleted. It can be restored from the bin for 30 days.".into()),
        ("find", _) => find(session, room, rest),
        ("keep", false) => keep(session, room, first, second),
        ("send", false) => send(session, room, first, second),
        ("restore", false) => match rest.parse() {
            Ok(entry) => change(session, room, Change::Restore { entry }),
            Err(_) => Err("Use library restore <number>, with a number of library bin.".into()),
        },
        _ => Err(format!("Use {COMMANDS}.")),
    })
}

fn change(session: &mut SignedInSession, room: &str, change: Change) -> Result<String, String> {
    session.change_library(room, change).map(|_| "Done.".into()).map_err(|error| why(&error))
}

/// The document `path` leads to, and its last version.
pub(crate) fn document_at(session: &mut SignedInSession, room: &str, path: &str) -> Result<(Entry, Document), String> {
    let entry = entry_at(session, room, path)?;
    let document = entry.document.ok_or_else(|| format!("{} is a folder.", printable(&entry.name)))?;
    Ok((entry, document))
}

/// Everything at `at`, page after page, and the folders above it.
pub(crate) fn all(session: &mut SignedInSession, room: &str, at: Where) -> Result<Page, String> {
    let mut found = Page::default();
    loop {
        let after = found.entries.last().map(Entry::place);
        let page = session.library_page(room, at, after).map_err(|error| why(&error))?;
        let is_last = !page.more || page.entries.is_empty();
        found.path = page.path;
        found.entries.extend(page.entries);
        if is_last {
            return Ok(found);
        }
    }
}

fn names(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').map(str::trim).filter(|name| !name.is_empty())
}

/// What `path` leads to.
fn entry_at(session: &mut SignedInSession, room: &str, path: &str) -> Result<Entry, String> {
    let mut found: Option<Entry> = None;
    for name in names(path) {
        let folder = match &found {
            None => TOP,
            Some(entry) if entry.document.is_none() => entry.entry,
            Some(entry) => return Err(format!("{} is not a folder.", printable(&entry.name))),
        };
        let there = all(session, room, Where::Folder(folder))?.entries.into_iter().find(|entry| entry.name.to_lowercase() == name.to_lowercase());
        found = Some(there.ok_or_else(|| format!("There is no {} there.", printable(name)))?);
    }
    found.ok_or_else(|| "Say which one.".to_owned())
}

/// The folder at `path`; the top when it is empty.
fn folder_at(session: &mut SignedInSession, room: &str, path: &str) -> Result<u32, String> {
    if names(path).next().is_none() {
        return Ok(TOP);
    }
    match entry_at(session, room, path)? {
        Entry { document: Some(_), name, .. } => Err(format!("{} is not a folder.", printable(&name))),
        entry => Ok(entry.entry),
    }
}

fn list(session: &mut SignedInSession, room: &str, path: &str) -> Result<String, String> {
    let folder = folder_at(session, room, path)?;
    let entries = all(session, room, Where::Folder(folder))?.entries;
    Ok(if entries.is_empty() { "Nothing is in it.".into() } else { entries.iter().map(line).collect::<Vec<_>>().join("\n") })
}

/// A folder or document, in words.
fn line(entry: &Entry) -> String {
    let clock = Some(crate::local_clock::clock());
    let (name, by, when) = (printable(&entry.name), printable(&entry.by), crewcraft_desktop_ui::shown_time(clock, entry.at_ms));
    match &entry.document {
        None => format!("{name}/"),
        Some(document) => format!("{name} ({}), version {}, {by}, {when}", crewcraft_desktop_ui::short_size(document.size), document.version),
    }
}

/// `library find [<words>]`: the documents changed last in the libraries of all the person's rooms, or those whose name, folder,
/// room or person has the words; `--here` for this room's only, and `--every` not only the last (task T546).
fn find(session: &mut SignedInSession, room: &str, rest: &str) -> Result<String, String> {
    let (mut ask, mut every, mut words) = (Find::default(), false, rest);
    while let Some((option, after)) = words.starts_with("--").then(|| words.split_once(' ').unwrap_or((words, ""))) {
        match option {
            "--here" => ask.room = Some(room.to_owned()),
            "--every" => every = true,
            _ => return Err("Use library find [--here] [--every] [<words>].".into()),
        }
        words = after.trim_start();
    }
    ask.text = words.to_owned();
    // The room list says what the rooms are called.
    session.list_rooms().map_err(|error| why(&error))?;
    let mut lines = Vec::new();
    loop {
        let (found, more) = session.find_documents(ask.clone()).map_err(|error| why(&error))?;
        ask.after = found.last().map(FoundDocument::spot);
        lines.extend(found.iter().map(|found| {
            let folders: String = found.path.iter().map(|(_, name)| format!("{}/", printable(name))).collect();
            format!("{}: {folders}{}", label(session, &found.room), line(&found.entry))
        }));
        if !(more && every && ask.after.is_some()) {
            lines.extend(more.then(|| "There are older ones.".to_owned()));
            return Ok(if lines.is_empty() { "No documents.".into() } else { lines.join("\n") });
        }
    }
}

fn bin(session: &mut SignedInSession, room: &str) -> Result<String, String> {
    let entries = all(session, room, Where::Bin)?.entries;
    let clock = Some(crate::local_clock::clock());
    let line = |entry: &Entry| {
        let (at_ms, by) = entry.deleted.clone().unwrap_or_default();
        let end = if entry.document.is_none() { "/" } else { "" };
        let when = crewcraft_desktop_ui::shown_time(clock, at_ms);
        format!("{}: {}{end}, deleted by {}, {when}", entry.entry, printable(&entry.name), printable(&by))
    };
    Ok(if entries.is_empty() { "The bin is empty.".into() } else { entries.iter().map(line).collect::<Vec<_>>().join("\n") })
}

/// `library new <folder>`: the last name of the path is the new folder's.
fn new_folder(session: &mut SignedInSession, room: &str, path: &str) -> Result<String, String> {
    let path = path.trim_end_matches(['/', ' ']);
    let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
    let folder = folder_at(session, room, above)?;
    change(session, room, Change::NewFolder { folder, name: name.trim().to_owned() })
}

/// `library put <file> [| <folder>]`: a file of this computer, as a new document, or as the next version of the one with its
/// name.
fn put(session: &mut SignedInSession, room: &str, path: &str, folder: &str) -> Result<String, String> {
    let folder = folder_at(session, room, folder)?;
    let file = session.upload(room, Path::new(path), &mut |_, _| {}).map_err(|error| file_failed("Sending the file", error))?;
    let there = all(session, room, Where::Folder(folder))?.entries.into_iter().find(|entry| entry.name.to_lowercase() == file.name.to_lowercase());
    let name = printable(&file.name);
    let (asked, done) = match there {
        Some(Entry { document: None, .. }) => return Err(format!("There is a folder with the name {name}.")),
        Some(Entry { entry, document: Some(document), .. }) => (
            Change::NewVersion { entry, seen: document.version, file: file.file },
            format!("{name} has version {}.", u32::from(document.version) + 1),
        ),
        None => (Change::NewDocument { folder, name: file.name, file: file.file }, format!("{name} is in the library.")),
    };
    change(session, room, asked).map(|_| done)
}

/// `library get <document> [| [<folder>] [| <version>]]`: into Downloads or another folder of this computer. A file that is
/// there already is never written over.
fn get(session: &mut SignedInSession, room: &str, path: &str, rest: &str) -> Result<String, String> {
    let (folder, version) = rest.split_once('|').map_or((rest, ""), |(folder, version)| (folder.trim(), version.trim()));
    let (entry, document) = document_at(session, room, path)?;
    let (file, size) = if version.is_empty() {
        (document.file, document.size)
    } else {
        let version = version_of(session, room, entry.entry, version)?;
        (version.file, version.size)
    };
    save_as(session, file, size, &entry.name, folder)
}

/// Save a file of the server as `name` in `folder` of this computer, or in Downloads.
pub(crate) fn save_as(session: &mut SignedInSession, file: [u8; 16], size: u64, name: &str, folder: &str) -> Result<String, String> {
    let to = if folder.is_empty() { downloads_path(name) } else { path_in(Path::new(folder), name) };
    let to = to.ok_or("There is no place for the file.")?;
    session.download_to(file, size, &to).map_err(|error| file_failed("Saving the file", error))?;
    // As the window does: the system takes care with what came from somebody else.
    let marked = if crate::saved_file::mark(&to) { "" } else { " It could not be marked as received from somebody else." };
    Ok(format!("Saved {}.{marked}", printable(&to.display().to_string())))
}

fn version_of(session: &mut SignedInSession, room: &str, entry: u32, version: &str) -> Result<crewcraft_proto::library::Version, String> {
    let number: u16 = version.parse().map_err(|_| "A version is a number of library versions.".to_owned())?;
    let versions = session.document_versions(room, entry).map_err(|error| why(&error))?;
    versions.into_iter().find(|version| version.number == number).ok_or_else(|| format!("There is no version {number}."))
}

fn versions(session: &mut SignedInSession, room: &str, path: &str) -> Result<String, String> {
    let entry = entry_at(session, room, path)?;
    if entry.document.is_none() {
        return Err(format!("{} is a folder.", printable(&entry.name)));
    }
    let versions = session.document_versions(room, entry.entry).map_err(|error| why(&error))?;
    let clock = Some(crate::local_clock::clock());
    let line = |version: &crewcraft_proto::library::Version| {
        let (size, when) = (crewcraft_desktop_ui::short_size(version.size), crewcraft_desktop_ui::shown_time(clock, version.at_ms));
        format!("{}: {size}, {}, {when}", version.number, printable(&version.by))
    };
    Ok(versions.iter().map(line).collect::<Vec<_>>().join("\n"))
}

/// `library again <document> | <version>`: an earlier version becomes the newest one.
fn again(session: &mut SignedInSession, room: &str, path: &str, version: &str) -> Result<String, String> {
    let (entry, document) = document_at(session, room, path)?;
    let version = version_of(session, room, entry.entry, version)?;
    change(session, room, Change::NewVersion { entry: entry.entry, seen: document.version, file: version.file })
}

/// `library copy <document> | [<folder>]`: its newest version, as a document of its own in that folder.
fn copy(session: &mut SignedInSession, room: &str, path: &str, folder: &str) -> Result<String, String> {
    let (entry, document) = document_at(session, room, path)?;
    let folder = folder_at(session, room, folder)?;
    change(session, room, Change::NewDocument { folder, name: entry.name, file: document.file })
}

/// `<words> | <room>`: the room is this one when none is named.
fn and_room<'a>(rest: &'a str, room: &'a str) -> (&'a str, &'a str) {
    let (words, other) = rest.split_once('|').map_or((rest, ""), |(words, other)| (words.trim(), other.trim()));
    (words, if other.is_empty() { room } else { other })
}

/// `library keep <cursor> [| [<folder>] [| <room>]]`: the files of a message of this room, as new documents in that folder, of
/// this room's library or another's.
fn keep(session: &mut SignedInSession, room: &str, cursor: &str, rest: &str) -> Result<String, String> {
    let cursor = cursor.parse::<u64>().ok().filter(|cursor| *cursor != 0).ok_or("Use library keep <cursor> [| [<folder>] [| <room>]].")?;
    let (folder, to) = and_room(rest, room);
    session.sync(room).map_err(|error| why(&error))?;
    let files = session.attachments(room).remove(&cursor).ok_or_else(|| format!("No files at {cursor}."))?;
    let folder = folder_at(session, to, folder)?;
    let mut lines = Vec::new();
    for file in files {
        let name = printable(&file.name);
        if let Err(why) = change(session, to, Change::NewDocument { folder, name: file.name, file: file.file }) {
            lines.push(format!("{name} is not in the library. {why}"));
            return Err(lines.join("\n"));
        }
        lines.push(format!("{name} is in the library."));
    }
    Ok(lines.join("\n"))
}

/// `library send <document> [| [<words>] [| <room>]]`: its newest version in a message, in this room or another.
fn send(session: &mut SignedInSession, room: &str, path: &str, rest: &str) -> Result<String, String> {
    let (words, to) = and_room(rest, room);
    let (entry, document) = document_at(session, room, path)?;
    let file = session.take_file(to, document.file, &entry.name).map_err(|error| why(&error))?;
    let cursor = session.post_files(to, words, vec![file]).map_err(|error| why(&error))?;
    Ok(format!("Sent to {} at {cursor}.", printable(to)))
}

/// What a refusal means.
pub fn why(error: &LabError) -> String {
    let LabError::Chat(ChatError::Rejected(code)) = error else { return format!("That failed ({error:?}).") };
    match *code {
        E_NO_SUCH_ROOM => "You are not in this room.".into(),
        E_RATE_LIMITED => "That was too much at once. Try again in a moment.".into(),
        E_NOT_ALLOWED => "You can read this library, but not change it.".into(),
        E_NO_STORAGE => "This server does not keep files.".into(),
        E_NO_SUCH_FILE => "That is not there any more.".into(),
        E_OVER_QUOTA => "Your storage is full.".into(),
        E_CONFLICT => "Somebody else saved a newer version meanwhile. Look at it first.".into(),
        E_BAD_NAME => "That name cannot be used.".into(),
        E_NAME_TAKEN => "The folder has something with that name.".into(),
        E_TOO_DEEP => "A folder cannot be put there: folders would go too deep, or into themselves.".into(),
        E_LIBRARY_FULL => "The library is full.".into(),
        E_NOT_BY_RULE => NOT_BY_RULE.into(),
        _ => format!("That failed ({error:?})."),
    }
}
