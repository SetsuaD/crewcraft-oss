//! What an export holds: all that one person wrote, or all of one room (task T576, REQUIREMENTS 2.11 "Export"), with the
//! meetings and calls (task T638).
//!
//! Owns: which messages, documents, meetings and calls those are. Read only. Called by the server program's `export` command, on a copy of
//! the rooms' journal, which writes the files. A person's own notes are in no export, as they are in no list: asking for
//! them is answered like asking for a room there is not.
//!
//! In a person's export the meetings are those they called, answered, came to or saved the notes of last, and the calls
//! those they started or were in. What others did there is left out: whose call it was, who else came, and an agenda and
//! notes that are not theirs.
//!
//! A room's deleted messages are named by their numbers. Whose they were is not kept.

use crewcraft_proto::answers::Answer;
use crewcraft_proto::attendance::Attended;
use crewcraft_proto::forward::Origin;
use crewcraft_proto::meeting::Audience;
use crewcraft_proto::meeting_notes::Notes;
use crewcraft_proto::tabs::Target;
use crewcraft_proto::versions::EarlierVersion;

use crate::calls::{Call, Stay};
use crate::durable::DurableServer;
use crate::library::Library;
use crate::meetings::Meeting;
use crate::room_list::AboutRoom;
use crate::series::every_words;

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
pub struct ExportedMeeting {
    pub number: u64,
    pub title: String,
    /// `None` for who called it and the agenda: somebody else's, in the export of a person.
    pub called_by: Option<String>,
    pub agenda: Option<String>,
    pub start_ms: u64,
    pub minutes: u16,
    pub cancelled: bool,
    /// How often there is one, such as "every week".
    pub repeats: Option<&'static str>,
    /// Made for people from outside too.
    pub for_guests: bool,
    /// What people said about coming, for the start it has.
    pub answers: Vec<(String, Answer)>,
    /// The other starts they proposed for it.
    pub proposed: Vec<(String, u64)>,
    /// The place to meet that it has.
    pub place: Option<String>,
    /// The notes as they are now, and who saved them last.
    pub notes: Option<Notes>,
    /// The guests who were let in.
    pub guests: Vec<Attended>,
    /// The numbers of its calls; in the export of a person, of those they were in.
    pub calls: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedCall {
    pub number: u64,
    /// `None` for somebody else, in the export of a person.
    pub started_by: Option<String>,
    pub video: bool,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// Who was in it when.
    pub stays: Vec<Stay>,
}

/// A tab of a room, as it is now (task T645).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedTab {
    pub name: String,
    pub by: String,
    pub at_ms: u64,
    /// The address, of a web page.
    pub page: Option<String>,
    /// Its number, of a document of the library.
    pub document: Option<u32>,
    /// The notes, and who saved them last.
    pub notes: Option<Notes>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedRoom {
    pub about: AboutRoom,
    /// In the order they were written here.
    pub messages: Vec<ExportedMessage>,
    pub versions: Vec<ExportedVersion>,
    /// By number, which is the order they were made in.
    pub meetings: Vec<ExportedMeeting>,
    pub calls: Vec<ExportedCall>,
    /// In their order.
    pub tabs: Vec<ExportedTab>,
    /// The numbers of all messages that were deleted in the room, whoever wrote them and whenever that was.
    pub deleted: Vec<u64>,
}

impl DurableServer {
    /// Whether anybody with this address wrote something that is still here, saved a document, or had to do with a meeting
    /// or a call.
    pub fn wrote_something(&self, person: &str) -> bool {
        self.rooms_to_export(Asked::Person(person)).iter().any(|about| {
            let messages = self.previews.get(&about.slug).into_iter().flat_map(|messages| messages.values());
            messages.map(|message| &message.author).any(|author| author == person)
                || self.libraries.get(&about.slug).is_some_and(|library| library.exported().any(|(_, version, _)| version.by == person))
                || self.calls_in(&about.slug).any(|call| had_to_do(call, person))
                || !self.export_tabs(&about.slug, Asked::Person(person), Span { from_ms: 0, until_ms: u64::MAX }).is_empty()
                || self.meetings_in(&about.slug).any(|meeting| self.export_meeting(meeting, Asked::Person(person)).is_some())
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
        let meetings = self.meetings_in(slug).filter(|meeting| span.has(Some(meeting.start_ms)));
        let meetings: Vec<_> = meetings.filter_map(|meeting| self.export_meeting(meeting, asked)).collect();
        let calls = self.calls_in(slug).filter(|call| span.has(Some(call.started_ms)));
        let calls: Vec<_> = calls
            .filter(|call| !matches!(asked, Asked::Person(person) if !had_to_do(call, person)))
            .map(|call| ExportedCall {
                number: call.id,
                started_by: Some(call.started_by.clone()).filter(|by| is_asked(by)),
                video: call.video,
                started_ms: call.started_ms,
                ended_ms: call.ended_ms,
                stays: call.stays.iter().filter(|stay| is_asked(&stay.person)).cloned().collect(),
            })
            .collect();
        let tabs = self.export_tabs(slug, asked, span);
        let nothing = messages.is_empty() && versions.is_empty() && meetings.is_empty() && calls.is_empty() && tabs.is_empty();
        if matches!(asked, Asked::Person(_)) && nothing {
            return None;
        }
        let deleted = self.server.room(slug).map(|room| room.deleted_messages()).unwrap_or_default();
        Some(ExportedRoom { about, messages, versions, meetings, calls, tabs, deleted })
    }

    /// Those added in that time, and those with notes saved in it. In a person's export the ones they added or saved last, and no
    /// notes that are not theirs.
    fn export_tabs(&self, slug: &str, asked: Asked<'_>, span: Span) -> Vec<ExportedTab> {
        let is_asked = |who: &str| !matches!(asked, Asked::Person(person) if person != who);
        let of = |kept: &crate::tabs::Kept| {
            let notes = Some(&kept.notes).filter(|notes| notes.version != 0 && is_asked(&notes.by) && span.has(Some(notes.at_ms))).cloned();
            let added = is_asked(&kept.by) && span.has(Some(kept.at_ms));
            (added || notes.is_some()).then(|| ExportedTab {
                name: kept.name.clone(),
                by: kept.by.clone(),
                at_ms: kept.at_ms,
                page: if let Target::Page(address) = &kept.target { Some(address.clone()) } else { None },
                document: if let Target::Document(entry) = kept.target { Some(entry) } else { None },
                notes,
            })
        };
        self.tabs_to_export(slug).iter().filter_map(of).collect()
    }

    fn meetings_in<'a>(&'a self, slug: &'a str) -> impl Iterator<Item = &'a Meeting> {
        self.meetings.meetings.values().filter(move |meeting| meeting.room == slug)
    }

    /// `None` when the person asked for had nothing to do with it.
    fn export_meeting(&self, meeting: &Meeting, asked: Asked<'_>) -> Option<ExportedMeeting> {
        let is_asked = |who: &str| !matches!(asked, Asked::Person(person) if person != who);
        let whole = matches!(asked, Asked::Room(_));
        let given = self.meetings.answers.get(&meeting.id).into_iter().flat_map(|given| given.keys());
        let answers = given.filter(|person| is_asked(person));
        let answers: Vec<_> = answers.filter_map(|person| Some((person.clone(), self.meetings.answer(meeting, person)?))).collect();
        let proposed: Vec<_> = self.meetings.proposals(meeting).filter(|(person, _)| is_asked(person)).map(|(who, at)| (who.clone(), at)).collect();
        let notes = self.meetings.notes.get(&meeting.id).filter(|notes| is_asked(&notes.by)).cloned();
        let theirs = is_asked(&meeting.owner);
        let calls = meeting.calls.iter().filter_map(|call| self.call(*call));
        let calls: Vec<u64> = calls.filter(|call| !matches!(asked, Asked::Person(person) if !had_to_do(call, person))).map(|call| call.id).collect();
        if !whole && !theirs && answers.is_empty() && proposed.is_empty() && notes.is_none() && calls.is_empty() {
            return None;
        }
        let guests = if whole { self.who_came(meeting, 0).people } else { Vec::new() };
        Some(ExportedMeeting {
            number: meeting.id,
            title: meeting.title.to_string(),
            called_by: theirs.then(|| meeting.owner.clone()),
            agenda: theirs.then(|| meeting.agenda.to_string()),
            start_ms: meeting.start_ms,
            minutes: meeting.duration,
            cancelled: meeting.cancelled,
            repeats: self.meetings.series.get(&meeting.id).map(|series| every_words(series.every)),
            for_guests: meeting.audience != Audience::Staff,
            answers,
            proposed,
            place: self.meetings.venue_name(meeting).map(str::to_owned),
            notes,
            guests: guests.into_iter().filter(|person| person.guest).collect(),
            calls,
        })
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

/// Whether `person` started the call or was in it.
fn had_to_do(call: &Call, person: &str) -> bool {
    call.started_by == person || call.joined.contains(person)
}
