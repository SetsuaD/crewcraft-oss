//! What an export holds: all that one person wrote, or all of one room (task T576, REQUIREMENTS 2.11 "Export").
//!
//! Owns: which messages and documents those are. Read only. Called by the server program's `export` command, on a copy of
//! the rooms' journal, which writes the files. A person's own notes are in no export, as they are in no list: asking for
//! them is answered like asking for a room there is not.
//!
//! A room's deleted messages are named by their numbers. Whose they were is not kept.

use crewcraft_proto::forward::Origin;
use crewcraft_proto::versions::EarlierVersion;

use crate::durable::DurableServer;
use crate::library::Library;
use crate::room_list::AboutRoom;

/// What is exported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked<'a> {
    /// What the person with this address wrote, wherever that is.
    Person(&'a str),
    /// The room with this short name.
    Room(&'a str),
}

/// From when to when, in Unix milliseconds: from the first on, and before the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from_ms: u64,
    pub until_ms: u64,
}

impl Span {
    pub const ALL: Self = Self { from_ms: 0, until_ms: u64::MAX };

    /// Something with no known time is in every span: better too much than something left out unseen.
    fn has(self, at_ms: Option<u64>) -> bool {
        at_ms.is_none_or(|at_ms| (self.from_ms..self.until_ms).contains(&at_ms))
    }
}

/// A file as it was called; `None` for the SHA-256 when an import could not bring its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedFile {
    pub name: String,
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedMessage {
    pub number: u64,
    pub author: String,
    pub sent_ms: Option<u64>,
    /// The safe HTML the app shows (`render`).
    pub html: String,
    /// What it said before each edit, the oldest first.
    pub earlier: Vec<EarlierVersion>,
    /// The number of the message in whose thread it is.
    pub reply_to: Option<u64>,
    pub quotes: Option<u64>,
    /// Who first wrote it, when it was forwarded.
    pub forwarded: Option<Origin>,
    pub files: Vec<ExportedFile>,
}

/// One version of a document in a room's library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedVersion {
    /// The document's number in the library of the room, the same for all of its versions.
    pub document: u32,
    /// The folders it is in, from the top.
    pub folders: Vec<String>,
    pub version: u16,
    pub by: String,
    pub at_ms: u64,
    /// It or a folder above it was deleted, and is not gone yet.
    pub in_bin: bool,
    pub file: ExportedFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedRoom {
    pub about: AboutRoom,
    /// In the order they were written here.
    pub messages: Vec<ExportedMessage>,
    pub versions: Vec<ExportedVersion>,
    /// The numbers of all messages that were deleted in the room, whoever wrote them and whenever that was.
    pub deleted: Vec<u64>,
}

impl DurableServer {
    /// Whether anybody with this address wrote something that is still here, or saved a document.
    pub fn wrote_something(&self, person: &str) -> bool {
        self.rooms_to_export(Asked::Person(person)).iter().any(|about| {
            let messages = self.previews.get(&about.slug).into_iter().flat_map(|messages| messages.values());
            messages.map(|message| &message.author).any(|author| author == person)
                || self.libraries.get(&about.slug).is_some_and(|library| library.exported().any(|(_, version, _)| version.by == person))
        })
    }

    /// The rooms `asked` could be about, by name: every one for a person, and none when there is no such room.
    pub fn rooms_to_export(&self, asked: Asked<'_>) -> Vec<AboutRoom> {
        let mut rooms = self.about_rooms();
        if let Asked::Room(slug) = asked {
            rooms.retain(|about| about.slug == slug);
        }
        for about in &mut rooms {
            about.name = self.called_outside(&about.slug);
        }
        rooms.sort_unstable_by(|one, other| (&one.name, &one.slug).cmp(&(&other.name, &other.slug)));
        rooms
    }

    /// What the export has of one of `rooms_to_export`. `None` when a person wrote nothing there in that time.
    pub fn export_room(&self, about: AboutRoom, asked: Asked<'_>, span: Span) -> Option<ExportedRoom> {
        let slug = about.slug.as_str();
        let is_asked = |author: &str| !matches!(asked, Asked::Person(person) if person != author);
        let mut messages = Vec::new();
        for (cursor, message) in self.previews.get(slug).into_iter().flatten() {
            let sent_ms = self.sent_ms(slug, *cursor);
            if !is_asked(&message.author) || !span.has(sent_ms) {
                continue;
            }
            let place = (slug.to_owned(), *cursor);
            messages.push(ExportedMessage {
                number: *cursor,
                author: message.author.clone(),
                sent_ms,
                html: message.html.clone(),
                earlier: message.earlier.clone(),
                reply_to: self.parents.get(&place).copied(),
                quotes: self.quotes.get(&place).copied(),
                forwarded: self.forwards.get(&place).cloned(),
                files: self.files_on(slug, *cursor),
            });
        }
        let mut versions = Vec::new();
        for (number, version, item) in self.libraries.get(slug).into_iter().flat_map(Library::exported) {
            if is_asked(&version.by) && span.has(Some(version.at_ms)) {
                let sha256 = self.files.get(&version.file).map(|file| file.sha256);
                versions.push(ExportedVersion {
                    document: number,
                    folders: item.folders,
                    version: version.number,
                    by: version.by.clone(),
                    at_ms: version.at_ms,
                    in_bin: item.in_bin,
                    file: ExportedFile { name: item.name, size: version.size, sha256 },
                });
            }
        }
        if matches!(asked, Asked::Person(_)) && messages.is_empty() && versions.is_empty() {
            return None;
        }
        let deleted = self.server.room(slug).map(|room| room.deleted_messages()).unwrap_or_default();
        Some(ExportedRoom { about, messages, versions, deleted })
    }

    fn files_on(&self, slug: &str, cursor: u64) -> Vec<ExportedFile> {
        let sha256 = |id: &[u8; 16]| self.files.get(id).map(|file| file.sha256);
        let attached = self.attachments.get(&(slug.to_owned(), cursor)).into_iter().flatten().filter_map(|id| self.files.get(id));
        let attached = attached.map(|file| ExportedFile { name: file.name.clone(), size: file.size, sha256: Some(file.sha256) });
        let imported = self.imported_files(slug, cursor).unwrap_or_default().iter();
        let imported = imported.map(|file| ExportedFile { name: file.name.clone(), size: file.size, sha256: file.id.as_ref().and_then(sha256) });
        attached.chain(imported).collect()
    }
}
