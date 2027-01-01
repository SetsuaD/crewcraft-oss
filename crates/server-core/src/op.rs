//! The server's changes as records: each successful change to `server::Server` is one `Op`, written to the journal
//! (`journal`, T140) so the server can be rebuilt by replaying them. Task T143.
//!
//! Wire format, integers big-endian; `str` here is a `u32` byte length then that many bytes of UTF-8, at most
//! `MAX_STR` bytes. A record is `u8 tag | fields`:
//! - tag 1 `CreateRoom`: `str owner | str name`
//! - tag 2 `AddMember`: `str slug | str actor | str user | u8 role` (0 Guest, 1 Member, 2 Admin, 3 Owner)
//! - tag 3 `RemoveMember`: `str slug | str actor | str user`
//! - tag 4 `Post`: `str slug | str author | str text | u64 now_ms`
//! - tag 5 `Edit`: `str slug | str actor | u64 target | str text | u64 now_ms`
//! - tag 6 `Delete`: `str slug | str actor | u64 target`
//! - tag 7 `MarkRead`: `str slug | str user | u64 cursor`
//! - tag 19 `React` (task T341a): `str slug | str actor | u64 target | reaction | u8 on (0 or 1) | u64 now_ms`,
//!   the reaction as `crewcraft_proto::reaction` writes it
//! - tag 29 `Pin` (task T343): `str slug | str actor | u64 target | u8 on (0 or 1) | u64 now_ms`
//! - tag 30 `SaveMessage` (task T343): `str slug | str actor | u64 target | u8 on (0 or 1)`; a personal reference only
//! - tag 31 `MarkUnread` (task T344): `str slug | str user | u64 target`; the concrete live target selected at acceptance
//! - tag 32 `RoomSetting` (task T346): `str slug | str user | u8 setting (as `room_settings`) | u8 on (0 or
//!   1)`; a person's own room setting, recorded only when it changed
//! - tag 41 `MarkActivitySeen` (T347): `str user | u64 through`; private activity watermark only
//! - tag 42 `Guest` (T370c): one atomic guest-link, lobby, closure or exclusive call-binding transition
//! - tag 43 `CreateGroup` (T317): `u64 now_ms | str owner | str name | u32 count | count × str person`, a group room and its members
//! - tag 44 `Direct` (T318): `u64 now_ms | str actor | str person`, `actor` opened their direct message with `person`
//!   (their notes when both are the same), made with this record if they had none
//! - tag 45 `Member` (T319a): `u64 now_ms | str slug | str actor | str person | u8 change` (1 added as a member, 2
//!   removed, or left when `actor` is `person`, 3 made a member, 4 made an admin, 5 made an owner), one change to who
//!   is in a room, with the line that says so
//! - tag 46 `Describe` (T319c): `u64 now_ms | str slug | str actor | u8 what (1 name, 2 topic, 3 archived, 4 who can write (T521)) | str text`, the room's
//!   new name or topic (empty: none), with the line that says so
//! - tag 47 `ServicePost` (T620f): `str slug | str author | str key | str text | u64 now_ms`, a service account's
//!   post and the key it was made for, in one record
//! - tag 48 `NoticeRoom` (T621): `str service | str person | str name`, `person`'s own room `name` for the notices of the
//!   service account `service`, made with this record
//! - tag 49 `Quote` (T342a): `str slug | str author | u64 quoted | str text | u64 now_ms | u8 count | count × 16 file`, a
//!   post, with its files, that quotes the message at `quoted`; the quoted words are not kept here, they are read from
//!   that message
//! - tag 50 `ServiceReads` (T622a): `u64 now_ms | str slug | str owner | str service | u8 on (0 or 1)`, `owner` let the
//!   service account `service` read the room from here on, or ended that, with the line that says so
//! - tag 51 `ServiceReply` (T622a): `str slug | str author | str key | u64 quoted | str text | u64 now_ms`, a service
//!   account's quote reply and the key it was made for, in one record
//! - tag 53 `Forward` (T440): `str slug | str author | str origin author | u8 has time (0 or 1) | u64 origin time | str
//!   html | u64 now_ms | u8 count | count × (16 new file | 16 source file)`, a copy of a message from another room, with
//!   who wrote it and when; its files are new records of the source files' bytes
//! - tag 54 `Marked` (T441): `u8 importance (1 important, 2 urgent) | a whole Post, PostFiles, Reply or Quote record`, that
//!   message with its mark
//! - tag 55 `Sections` (T447): `str user | sections (as `crewcraft_proto::sections` writes them)`, all of a person's own
//!   sections of their room list as they are from here on
//! - tag 56 `Status` (T481): `str user | u8 choice | str text | u64 until_ms`, what a person chose to show (0: until they
//!   change it)
//! - tag 57 `Receipts` (T485): `str user | u8 on (0 or 1)`, whether a person shows others what they read
//! - tag 58 `Report` (T486): `str slug | u64 target | str reporter | str author | str text | str reason | u64 at_ms`, a message
//!   reported to the moderators, as it was then
//! - tag 59 `CloseReports` and tag 60 `DeleteReported` (T486): `str slug | str actor | u64 target`: a moderator closes the
//!   reports of a message, and deletes it or not
//! - tag 61 `Later` (T487): `u64 number | str author | str slug | u64 at_ms | u8 importance (0 none) | u64 quoted (0 none) |
//!   str text | u8 n | n x 16 file | u8 stopped (0 not)`: a message to send later; written again when it changes
//! - tag 62 `LaterEnded` (T487): `u64 number`: it is not sent
//! - tag 63 `SentLater` (T487): `u64 number | a whole Post, PostFiles, Quote or Marked record`: it is sent now
//! - tag 64 `Poll` (T488): `str question | u8 several | u8 named | u8 n | n x str choice | a whole Post record`: the post asks a
//!   poll
//! - tag 65 `Vote` (T488): `str slug | str user | u64 cursor | u16 choices`: what this person chose there from here on
//! - tag 66 `ClosePoll` (T488): `str slug | str user | u64 cursor`
//! - tag 67 `LinkedRoom` (T494): `u64 now_ms | str service | str record | str name | u32 count | count x str person`: these
//!   people are put in the room the service account `service` has for the record, made with this record, named `name` and
//!   owned by the first of them, if there was none
//! - tag 68 `Absence` (T513): `str user | u64 from_ms | u64 until_ms | str text`: when this person is out of office; all 0 and
//!   empty: they are not
//! - tag 69 `PeopleGroup` (T520): `str name | str person | u8 on (0 or 1)`: this person is in the group of that name, which
//!   is made with its first person and gone with its last, or no longer
//! - tag 70 `DropFile` (T530): `16 file id`: this uploaded file, which no message carries, is gone
//! - tag 71 `Team` (T533): `u64 now_ms | str owner | str name | u32 count | count x str person`: a team with its General
//!   room and its people
//! - tag 72 `TeamChannel` (T533): `u64 now_ms | str team | str actor | str name`: `actor` added a channel to the team with
//!   this short name
//! - tag 73 `TeamName` (T533): the same fields: `actor` gave the team this name
//! - tag 74 `PrivateChannel` (T536): the same fields: `actor` added a private channel to the team, with only them in it
//! - tag 75 `ShareChannel` (T539): `u64 now_ms | str room | str team | str actor | u8 on (0 or 1)`: `actor` let everyone in
//!   the team into this channel of another, or no longer
//! - tag 76 `Library` (T541): `u64 now_ms | str room | str actor | change | u8 copied (0 or 1) | [16 file id]`: one change
//!   to the room's library, as `proto::library` writes it; `copied` with the id of the file its version has
//! - tag 77 `LibraryDrop` (T541): `str room | u32 entry`: this entry of the bin is gone for good, with what was in it
//! - tag 78 `LibraryShare` (T544): `u64 now_ms | str room | str actor | 16 share | u8 what` and: 1 made `u32 entry | u8 may_save
//!   (0 or 1) | u8 days`; 2 ended; 3 opened for the first time; 4 saved `u16 seen | 16 source | 16 file`
//! - tag 79 `Suggest` (T553): `u64 number | u64 now_ms | u64 quoted (0 none) | str by | str person | str room | str key |
//!   str text | str note`: a service suggests a message to a person; `Later` or `LaterEnded` with its number decides it
//! - tag 80 `TeamLike` (T556): the fields of a `Team`, then `u32 count | count x (str name | str topic | str posting)`: a team
//!   made with these channels, General first
//! - tag 81 `WorkHours` (T559): `str user | u8 days | u16 from | u16 to | i16 offset`: when this person works (`work_hours`);
//!   all 0: they do not say
//! - tag 82 `Card` (T560): `str person | u8 by_operator (0 or 1) | details`: what the operator, or the person, gives of their
//!   details from now on, as `crewcraft_proto::directory::write_details` writes them;
//! - tag 83 `Picture` (T561): `str person | u8 has (0 or 1) | with 1: 32 bytes`: the SHA-256 of the person's profile picture from
//!   now on, or that they have none
//! - tag 84 (T563): `Later` of a message that is sent again: what tag 61 has, then `u8 every | u16 n | n x u64 at_ms`: the times
//!   after `at_ms`. A `SentLater` of it makes the first of them its next time
//! - tag 85 `CallRoles` (T565): `str slug | u64 call | str actor | u64 now_ms | u8 only | u32 count | count x str`: what only
//!   presenters may do in the call from now on (bits of `crewcraft_proto::call_roles`), and who presents
//! - tag 86 `LookedAfter` (T574): as tag 45 `Member`, made by an administrator of the server, who need not be in the room
//! - tag 87 `Keep` (T577): `u64 now_ms | str slug (empty: the server) | u32 days`: how long messages are kept there from now
//!   on; 0 is forever, and `u32::MAX` that the room has no period of its own
//! - tag 88 `Hold` (T577): `u64 now_ms | str case | u8 what | str which`: 1 holds the person `which` for the case, 2 the room,
//!   3 everything, and 0 ends the case
//! - tag 89 `Old` (T577): `str slug | u32 told | u32 count | count x u64 cursor`: these messages were older than they are kept
//!   and are gone; the room got a `Deleted` event for the last `told` of them
//! - tag 90 `CallReport` (T580): `u32 day (since 1970, UTC) | report`: how the sound of a call that started that day was for
//!   one of its people, as in `crewcraft_proto::call_report`. Not who, and not which call
//! - tag 91 `ServicePostFiles` (T635): `str slug | str author | str key | str text | u64 now_ms | u8 count | count x 16 file`: a
//!   service account's post with files, and the key it was made for, in one record
//! - tag 92 `Sticker` (T641): `u64 now_ms | str actor | 16 file | u8 kept`, and with 1 `str by | str name | u8 kind | 32 sha256 |
//!   u32 size | u32 width | u32 height`: the server has this sticker from now on; with 0 no longer
//! - tag 93 `Tab` (T645): `u64 now_ms | str slug | str actor | change`: a tab of the room was added, renamed, moved or removed,
//!   or its notes were saved, as `crewcraft_proto::tabs::write_ask` writes it
//! - tag 95 `CallGroups` (T652): `str slug | u64 call | str actor | u64 now_ms | u64 ends_ms | u32 count | count x (str person | u8
//!   group)`: who is in which small group of a call from then on, and when everybody comes back, 0 for when somebody says so
//! - tag 96 `Rule` (T656): `u8 doing | who`, as `crewcraft_proto::rules::write_who` writes it: whom the organization lets do this
//!   from now on
//! - tag 94 `Venue` (T648): `u64 now_ms | str actor | u32 venue | u8 kept`, and with 1 `str name | u16 seats`: this is a place to
//!   meet from now on; with 0 no longer
//! - tag 20 `ImportRoom` (task T350a): `str key | str name`
//! - tag 21 `ImportMessage`: `str slug | str key | str author | u64 sent_ms | str text | u8 deleted (0 or 1) | u64 parent
//!   (0 for none)`
//! - tag 22 `ImportEdit`: `str slug | str key | str text | u64 edited_ms`
//! - tag 23 `ImportDelete`: `str slug | str key`
//! - tags 25 to 28, calls (task T360a1): 25 `CallStart`: `str slug | u64 call | str actor | u8 video | u64 now_ms`;
//!   26 `CallJoin` and 27 `CallLeave`: `str slug | u64 call | str actor | u64 now_ms`; 28 `CallEnd`: `str slug | u64
//!   call | u64 ended_ms`
//! - tag 40 `Meeting` (task T370a, docs/MEETINGS.md): `u8 kind | str slug | u64 meeting | fields`; kind 1 scheduled:
//!   `str actor | u64 now_ms | u64 start_ms | u16 duration | str title | str agenda`; kind 2 edited: `str actor | u64
//!   now_ms | u64 version | u64 start_ms | u16 duration | str title | str agenda`; kind 3 cancelled: `str actor | u64
//!   now_ms | u64 version`; kind 4 call linked: `u64 call`; kind 5 notes saved (task T558): `str actor | u64 now_ms | u64
//!   version | str text`; kind 6 roles chosen (task T566): `str actor | u64 now_ms | u8 only | u32 count | count x str`, as in
//!   tag 85; kind 7 a series made (task T569), `meeting` the first of it: `str actor | u64 now_ms | u8 every | u16 duration |
//!   str title | str agenda | u32 count | count x u64 start_ms`; kind 8 several of a series changed, `meeting` the first of
//!   them: `str actor | u64 now_ms | u16 duration | str title | str agenda | u32 count | count x (u64 meeting | u64
//!   start_ms)`; kind 9 several of a series cancelled: `str actor | u64 now_ms | u32 count | count x u64 meeting`; kind 10
//!   whether somebody comes (task T570): `str actor | u64 now_ms | u8 answer | u32 count | count x u64 meeting`; kind 11 a
//!   series planned anew (task T646), `meeting` the first that stays: `str actor | u64 now_ms | u8 every | u16 duration | str
//!   title | str agenda | u32 count | count x (u64 meeting | u64 start_ms) | u32 count | count x u64 meeting, cancelled | u32
//!   count | count x u64 start_ms, each a new meeting`. Each that 8, 9 and 11 name is one version further;
//!   kind 12 another start that somebody proposes (task T647): `str actor | u64 now_ms | u64 start_ms`, 0 to take it back;
//!   kind 13 which place meetings have (task T648): `str actor | u64 now_ms | u32 venue | u8 how | u32 count | count x u64 meeting`
//! - tag 24 `ImportFiles` (task T350e): `str slug | str key | u8 count | count × (str name | u64 size | u8 stored (0 or
//!   1) | [16 file id when stored])`, the message's whole file list
//! - tag 52 `ImportDetails` (task T350g): `str slug | str key | u64 quoted (0 for none, or as it was) | u16 count | count
//!   × (reaction | str person)`, the message an imported one quotes and everyone who reacted to it
//! - tag 34, continuing archives (task T352), then `u8 kind`: kind 1 `ArchiveDirect`: `str slug`, an archive room that
//!   was a one-to-one conversation in its source; kind 2 `Continue`: `str archive | str actor | u8 direct (0 or 1) |
//!   u32 count | count × str person | u64 now_ms`, the archive continued by `actor` and who it makes sure are members;
//!   `direct` with one person puts them in the group room of the people outside the pair

use crewcraft_proto::answers::Answer;
use crewcraft_proto::later::Every;
use crewcraft_proto::message::CodecError;
use crewcraft_proto::reaction::Reaction;
use crewcraft_proto::series::About;

use crate::keeping::{Held, Period};
use crate::library::shares::Sharing;
use crate::room::Role;
use crewcraft_proto::rules::{Doing, Who, read_who, write_who};

/// One meeting record (task T370a), all under journal tag 40.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeetingOp {
    /// A new meeting, version 1.
    Scheduled { slug: String, meeting: u64, actor: String, now_ms: u64, start_ms: u64, duration: u16, title: String, agenda: String },
    /// A saved edit, at its new `version`.
    Edited { slug: String, meeting: u64, actor: String, now_ms: u64, version: u64, start_ms: u64, duration: u16, title: String, agenda: String },
    /// Cancelled, at its new `version`.
    Cancelled { slug: String, meeting: u64, actor: String, now_ms: u64, version: u64 },
    /// The room's call `call` was joined through the meeting.
    Call { slug: String, meeting: u64, call: u64 },
    /// `actor` saved the meeting's notes, which are then `text` at `version` (task T558).
    Notes { slug: String, meeting: u64, actor: String, now_ms: u64, version: u64, text: String },
    /// `actor` chose who will do what in the meeting (task T566, `meeting_roles`).
    Roles { slug: String, meeting: u64, actor: String, now_ms: u64, only: u8, presenters: Vec<String> },
    /// Meetings that repeat were scheduled together, one at each of `starts`; `meeting` is the first, the others count on
    /// from it (task T569, `series`).
    SeriesMade { slug: String, meeting: u64, actor: String, now_ms: u64, every: Every, about: About, starts: Vec<u64> },
    /// Several meetings of a series, each with its new start, are `about` this from now on. `meeting` is the first of them.
    SeriesChanged { slug: String, meeting: u64, actor: String, now_ms: u64, about: About, meetings: Vec<(u64, u64)> },
    /// Several meetings of a series are cancelled. `meeting` is the first of them.
    SeriesCancelled { slug: String, meeting: u64, actor: String, now_ms: u64, meetings: Vec<u64> },
    /// A series goes on differently (task T646): several of its meetings stay, each with its new start, others are `cancelled`, and
    /// there is a new one at each of `starts`. `meeting` is the first that stays.
    SeriesPlanned {
        slug: String,
        meeting: u64,
        actor: String,
        now_ms: u64,
        every: Every,
        about: About,
        meetings: Vec<(u64, u64)>,
        cancelled: Vec<u64>,
        starts: Vec<u64>,
    },
    /// `actor` said whether they come to `meetings`, or took that back (task T570, `answers`). `meeting` is one of those asked.
    Answered { slug: String, meeting: u64, actor: String, now_ms: u64, answer: Option<Answer>, meetings: Vec<u64> },
    /// The actor proposes that it begins at `start_ms`, or with 0 takes back what they proposed (task T647).
    Proposed { slug: String, meeting: u64, actor: String, now_ms: u64, start_ms: u64 },
    /// `meetings`, the first of which is `meeting`, have this place to meet, or no longer (task T648).
    Venue { slug: String, meeting: u64, actor: String, now_ms: u64, venue: u32, how: crate::venues::Booked, meetings: Vec<u64> },
}

/// Longest string field, in bytes.
pub const MAX_STR: usize = 1 << 16;

/// What a channel of a `TeamLike` record is given: `topic` and `posting` as `Describe` has them, empty for none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChannel {
    pub name: String,
    pub topic: String,
    pub posting: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// A group room made with its first members, in one record (task T317).
    CreateGroup {
        owner: String,
        name: String,
        people: Vec<String>,
        now_ms: u64,
    },
    /// A team made with its first people, in one record (task T533, `teams`).
    Team {
        owner: String,
        name: String,
        people: Vec<String>,
        now_ms: u64,
    },
    /// A team made with its first people and `channels`, General first: those another team had (task T556).
    TeamLike {
        owner: String,
        name: String,
        people: Vec<String>,
        channels: Vec<NewChannel>,
        now_ms: u64,
    },
    /// `actor` added the channel `name` to the team whose short name is `team`.
    TeamChannel {
        team: String,
        actor: String,
        name: String,
        now_ms: u64,
    },
    /// `actor` added the private channel `name` to the team (task T536). They are the first in it.
    PrivateChannel {
        team: String,
        actor: String,
        name: String,
        now_ms: u64,
    },
    /// `actor` let everyone in `team` into the channel `room` of another team, or no longer (task T539).
    ShareChannel {
        room: String,
        team: String,
        actor: String,
        on: bool,
        now_ms: u64,
    },
    /// `actor` changed the library of `room`; a new version has the file `file` (task T541).
    Library {
        room: String,
        actor: String,
        now_ms: u64,
        change: crewcraft_proto::library::Change,
        file: Option<[u8; 16]>,
    },
    /// `actor` did this to the link `share` to a document of `room` (task T544).
    LibraryShare {
        room: String,
        actor: String,
        now_ms: u64,
        share: [u8; 16],
        what: Sharing,
    },
    /// What was deleted from the library long ago is gone (task T541).
    LibraryDrop {
        room: String,
        entry: u32,
    },
    /// `actor` gave the team the name `name`.
    TeamName {
        team: String,
        actor: String,
        name: String,
        now_ms: u64,
    },
    /// `actor` opened their direct message with `person`, which is made if the two have none (task T318).
    Direct {
        actor: String,
        person: String,
        now_ms: u64,
    },
    /// `actor` made one `change` to `person` in the room `slug`, which got the line that says so (task T319a).
    Member {
        slug: String,
        actor: String,
        person: String,
        change: crewcraft_proto::members::MemberChange,
        now_ms: u64,
    },
    /// The administrator `actor` of the server, who need not be in the room, took `person` out of `slug` or gave them another
    /// role there (task T574).
    LookedAfter {
        slug: String,
        actor: String,
        person: String,
        change: crewcraft_proto::members::MemberChange,
        now_ms: u64,
    },
    /// How long messages are kept in `room`, or without one wherever no room has a period of its own; without a `period` the room
    /// has none any more (task T577).
    Keep {
        room: String,
        period: Option<Period>,
        now_ms: u64,
    },
    /// The case `case` holds `what`, or ends (task T577).
    Hold {
        case: String,
        what: Option<Held>,
        now_ms: u64,
    },
    /// The messages at `messages` were older than they are kept, and are gone. The room got a `Deleted` event for the last `told`
    /// of them (task T577).
    Old {
        slug: String,
        messages: Vec<u64>,
        told: u32,
    },
    /// `actor` gave the room `slug` the name or the topic `text`, and the room got the line that says so (task T319c).
    Describe {
        slug: String,
        actor: String,
        what: crewcraft_proto::room_details::Detail,
        text: String,
        now_ms: u64,
    },
    /// The service account `author` posted `text` in the room, for its own `key` (task T620f). It replays as the
    /// `Post` it is, and the key is kept with the message's cursor (`service_post`).
    ServicePost {
        slug: String,
        author: String,
        key: String,
        text: String,
        now_ms: u64,
    },
    /// `owner` let the service account `service` read the room `slug` from here on (`on`), or ended that, and the room
    /// got the line that says so (task T622a).
    ServiceReads {
        slug: String,
        owner: String,
        service: String,
        on: bool,
        now_ms: u64,
    },
    /// The service account `author` replied to the message at `quoted` with `text`, for its own `key` (task T622a). It
    /// replays as the `Quote` it is, as `ServicePost` does as a `Post`.
    ServiceReply {
        slug: String,
        author: String,
        key: String,
        quoted: u64,
        text: String,
        now_ms: u64,
    },
    /// The service account `author` posted `text` with `files` for its own `key` (task T635). It replays as the `PostFiles` it
    /// is, as `ServicePost` does as a `Post`.
    ServicePostFiles {
        slug: String,
        author: String,
        key: String,
        text: String,
        now_ms: u64,
        files: Vec<[u8; 16]>,
    },
    /// `person`'s own room `name` for the notices of `service`, made in place of any they had (task T621).
    NoticeRoom {
        service: String,
        person: String,
        name: String,
    },
    /// `people` are put in the room `service` has for `record`, which is made with this record if there was none (task
    /// T494).
    LinkedRoom {
        service: String,
        record: String,
        name: String,
        people: Vec<String>,
        now_ms: u64,
    },
    MarkActivitySeen {
        user: String,
        through: u64,
    },
    /// A room pin change, including stale unpin no-ops (task T343).
    Pin {
        slug: String,
        actor: String,
        target: u64,
        on: bool,
        now_ms: u64,
    },
    /// A personal bookmark reference, without a copied message body (task T343).
    SaveMessage {
        slug: String,
        actor: String,
        target: u64,
        on: bool,
    },
    CreateRoom {
        owner: String,
        name: String,
    },
    AddMember {
        slug: String,
        actor: String,
        user: String,
        role: Role,
    },
    RemoveMember {
        slug: String,
        actor: String,
        user: String,
    },
    Post {
        slug: String,
        author: String,
        text: String,
        now_ms: u64,
    },
    Edit {
        slug: String,
        actor: String,
        target: u64,
        text: String,
        now_ms: u64,
    },
    Delete {
        slug: String,
        actor: String,
        target: u64,
    },
    MarkRead {
        slug: String,
        user: String,
        cursor: u64,
    },
    /// One of a person's own settings for a room, turned on or off (task T346).
    RoomSetting {
        slug: String,
        user: String,
        setting: crewcraft_proto::room_settings::RoomSetting,
        on: bool,
    },
    /// Mark unread before this resolved nonzero message, including when the request used a default target.
    MarkUnread {
        slug: String,
        user: String,
        target: u64,
    },
    /// An archive room made by an import, with its external key `source:key` (task T350a).
    ImportRoom {
        key: String,
        name: String,
    },
    /// An imported message, with its external key `source:room:key`, original author and time (task T350a). `parent`
    /// is the cursor of the message it replies to, or 0.
    ImportMessage {
        slug: String,
        key: String,
        author: String,
        sent_ms: u64,
        text: String,
        deleted: bool,
        parent: u64,
    },
    /// An imported message's text, as the source edited it (task T350a).
    ImportEdit {
        slug: String,
        key: String,
        text: String,
        edited_ms: u64,
    },
    /// An imported message the source has since deleted (task T350a).
    ImportDelete {
        slug: String,
        key: String,
    },
    /// An imported message's files, each stored (with its file id) or not archived (task T350e).
    ImportFiles {
        slug: String,
        key: String,
        files: Vec<(String, u64, Option<[u8; 16]>)>,
    },
    /// The message an imported one quotes (0: unchanged) and all its reactions, by code and person (task T350g).
    ImportDetails {
        slug: String,
        key: String,
        quoted: u64,
        reactions: Vec<(Reaction, String)>,
    },
    /// A call started (task T360a1).
    CallStart {
        slug: String,
        call: u64,
        actor: String,
        video: bool,
        now_ms: u64,
    },
    CallJoin {
        slug: String,
        call: u64,
        actor: String,
        now_ms: u64,
    },
    /// Someone left a call, by leaving or by their heartbeat stopping (at `now_ms`, their last heartbeat).
    CallLeave {
        slug: String,
        call: u64,
        actor: String,
        now_ms: u64,
    },
    CallEnd {
        slug: String,
        call: u64,
        ended_ms: u64,
    },
    /// Who may do what in a call, from now on (task T565, `call_roles`).
    CallRoles {
        slug: String,
        call: u64,
        actor: String,
        only: u8,
        presenters: Vec<String>,
        now_ms: u64,
    },
    /// Who is in which small group of a call, from now on (task T652, `call_groups`).
    CallGroups {
        slug: String,
        call: u64,
        actor: String,
        ends_ms: u64,
        places: Vec<(String, u8)>,
        now_ms: u64,
    },
    /// Whom the organization lets do something, from now on (task T656, `rules`).
    Rule {
        doing: Doing,
        who: Who,
    },
    /// A reaction added or taken back (task T341a).
    React {
        slug: String,
        actor: String,
        target: u64,
        reaction: Reaction,
        on: bool,
        now_ms: u64,
    },
    /// A finished upload's record (docs/FILES.md, task T330a): who uploaded which bytes to which room, under which name.
    /// Tag 16 (8 to 15 stay unassigned): `str slug | str uploader | 16 file id | 32 SHA-256 | u64 size | str name | u8 has image size |
    /// [u32 width | u32 height]`.
    FileStored {
        slug: String,
        uploader: String,
        file: [u8; 16],
        sha256: [u8; 32],
        size: u64,
        name: String,
        image: Option<(u32, u32)>,
    },
    /// A post with files, in one record (task T330c). Tag 17: the fields of `Post`, then `u8 count | count × 16 file id`.
    PostFiles {
        slug: String,
        author: String,
        text: String,
        now_ms: u64,
        files: Vec<[u8; 16]>,
    },
    /// A meeting record (task T370a).
    Meeting(MeetingOp),
    /// Guest links and lobby transitions, under journal family 42.
    Guest(crate::guests::GuestOp),
    /// A reply in the thread of the message at `parent` (task T340a). Tag 18: `str slug | str author | u64 parent |
    /// str text | u64 now_ms`.
    Reply {
        slug: String,
        author: String,
        parent: u64,
        text: String,
        now_ms: u64,
    },
    /// A post that quotes the message at `quoted` (task T342a).
    Quote {
        slug: String,
        author: String,
        quoted: u64,
        text: String,
        now_ms: u64,
        files: Vec<[u8; 16]>,
    },
    /// All of a person's own sections of their room list, as they are from here on (task T447).
    Sections {
        user: String,
        sections: Vec<crewcraft_proto::sections::Section>,
    },
    /// What a person shows of themself from here on, until `until_ms` or, with 0, until they change it (task T481).
    Status {
        user: String,
        choice: crewcraft_proto::presence::Choice,
        text: String,
        until_ms: u64,
    },
    /// When a person is out of office, or that they are not (task T513).
    Absence {
        user: String,
        absence: Option<crewcraft_proto::presence::Absence>,
    },
    /// When a person works from now on, or that they do not say (task T559).
    WorkHours {
        user: String,
        hours: Option<crewcraft_proto::work_hours::Hours>,
    },
    /// How the sound of a call that started on this day was for one of its people (task T580, `call_reports`).
    CallReport {
        day: u32,
        report: crewcraft_proto::call_report::CallReport,
    },
    /// All the details the operator, or the person, gives of the person from now on (task T560, `directory`).
    Card {
        person: String,
        by_operator: bool,
        details: crewcraft_proto::directory::Details,
    },
    /// The person's profile picture from now on, by its SHA-256 (task T561, `pictures`).
    Picture {
        person: String,
        sha256: Option<[u8; 32]>,
    },
    /// The server has this sticker from now on, or no longer (task T641, `stickers`).
    Sticker {
        file: [u8; 16],
        actor: String,
        now_ms: u64,
        kept: Option<crate::stickers::Kept>,
    },
    /// This is a place to meet from now on, or no longer (task T648, `venues`).
    Venue {
        venue: u32,
        actor: String,
        now_ms: u64,
        kept: Option<crate::venues::Kept>,
    },
    /// A change of a room's tabs or of the notes of one (task T645, `tabs`).
    Tab {
        slug: String,
        actor: String,
        now_ms: u64,
        change: crewcraft_proto::tabs::TabAsk,
    },
    /// A person is in a named group, or no longer (task T520).
    PeopleGroup {
        name: String,
        person: String,
        on: bool,
    },
    /// `post`, a `Post`, asks `poll` (task T488).
    Poll {
        poll: crewcraft_proto::polls::NewPoll,
        post: Box<Op>,
    },
    /// What `user` chose in the poll at `cursor`, from here on.
    Vote {
        slug: String,
        user: String,
        cursor: u64,
        choices: u16,
    },
    /// Nobody can choose in the poll at `cursor` any more.
    ClosePoll {
        slug: String,
        user: String,
        cursor: u64,
    },
    /// A message waits to be sent, as `kept` from here on (task T487).
    Later {
        number: u64,
        kept: crate::later::Kept,
    },
    /// The service at `by` suggests a message to a person, who may send it (task T553).
    Suggest {
        number: u64,
        by: String,
        suggest: crewcraft_proto::suggestions::Suggest,
        now_ms: u64,
    },
    /// An uploaded file that no message carries is gone (task T530).
    DropFile {
        file: [u8; 16],
    },
    /// A waiting message is not sent.
    LaterEnded {
        number: u64,
    },
    /// The waiting message `number` is sent, by `post`.
    SentLater {
        number: u64,
        post: Box<Op>,
    },
    /// A message is reported to the moderators (task T486).
    Report(crate::reports::Reported),
    /// The moderator `actor` closes the reports of a message.
    CloseReports {
        slug: String,
        actor: String,
        target: u64,
    },
    /// The moderator `actor` deletes a reported message, which closes its reports. They need not be in the room.
    DeleteReported {
        slug: String,
        actor: String,
        target: u64,
    },
    /// Whether a person shows others what they read, and sees what others did, from here on (task T485).
    Receipts {
        user: String,
        on: bool,
    },
    /// A `Post`, `PostFiles`, `Reply` or `Quote` whose message is important or urgent (task T441).
    Marked {
        importance: crewcraft_proto::importance::Importance,
        post: Box<Op>,
    },
    /// `author` forwarded a message to `slug` (task T440). `html` is what it said then. Each file is a new id, and the file
    /// it is a copy of.
    Forward {
        slug: String,
        author: String,
        origin: crewcraft_proto::forward::Origin,
        html: String,
        now_ms: u64,
        files: Vec<([u8; 16], [u8; 16])>,
    },
    /// The archive room `slug` was a one-to-one conversation in its source (task T352).
    ArchiveDirect {
        slug: String,
    },
    /// `actor` continued the archive room `archive` (task T352): in the direct message of the two `people` when
    /// `direct`, otherwise in the archive's own continuation room, making sure `people` are members of it. `direct`
    /// with one person: they are outside the pair, and go to a group room apart from the pair's.
    Continue {
        archive: String,
        actor: String,
        direct: bool,
        people: Vec<String>,
        now_ms: u64,
    },
}

/// `FieldLength` if a string is longer than `MAX_STR` bytes. (Strings may be empty here: `Server` decides what is
/// valid, and only changes it accepted are ever recorded.)
pub fn encode_op(op: &Op) -> Result<Vec<u8>, CodecError> {
    let mut out = Vec::new();
    match op {
        Op::MarkActivitySeen { user, through } => {
            out.push(MARK_ACTIVITY_SEEN);
            encode_str(&mut out, user)?;
            out.extend_from_slice(&through.to_be_bytes());
        }
        Op::CreateRoom { owner, name } => {
            out.push(1);
            encode_str(&mut out, owner)?;
            encode_str(&mut out, name)?;
        }
        Op::AddMember { slug, actor, user, role } => {
            out.push(2);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            encode_str(&mut out, user)?;
            let role_byte = match role {
                Role::Guest => 0,
                Role::Member => 1,
                Role::Admin => 2,
                Role::Owner => 3,
            };
            out.push(role_byte);
        }
        Op::RemoveMember { slug, actor, user } => {
            out.push(3);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            encode_str(&mut out, user)?;
        }
        Op::Post { slug, author, text, now_ms } => {
            out.push(4);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, author)?;
            encode_str(&mut out, text)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::Edit { slug, actor, target, text, now_ms } => {
            out.push(5);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&target.to_be_bytes());
            encode_str(&mut out, text)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::Delete { slug, actor, target } => {
            out.push(6);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&target.to_be_bytes());
        }
        Op::MarkRead { slug, user, cursor } => {
            out.push(7);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, user)?;
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Op::RoomSetting { slug, user, setting, on } => {
            out.push(ROOM_SETTING);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, user)?;
            out.push(setting.code());
            out.push(u8::from(*on));
        }
        Op::Sections { user, sections } => {
            out.push(SECTIONS);
            encode_str(&mut out, user)?;
            crewcraft_proto::sections::write(&mut out, sections)?;
        }
        Op::Status { user, choice, text, until_ms } => {
            out.push(STATUS);
            encode_str(&mut out, user)?;
            crewcraft_proto::presence::write_choice(&mut out, *choice, text)?;
            out.extend_from_slice(&until_ms.to_be_bytes());
        }
        Op::WorkHours { user, hours } => {
            out.push(WORK_HOURS);
            encode_str(&mut out, user)?;
            crewcraft_proto::work_hours::write_hours(&mut out, hours.as_ref())?;
        }
        Op::CallReport { day, report } => {
            out.push(CALL_REPORT);
            out.extend_from_slice(&day.to_be_bytes());
            crewcraft_proto::call_report::write_report(&mut out, report)?;
        }
        Op::Card { person, by_operator, details } => {
            out.push(CARD);
            encode_str(&mut out, person)?;
            out.push(u8::from(*by_operator));
            crewcraft_proto::directory::write_details(&mut out, details)?;
        }
        Op::Sticker { file, actor, now_ms, kept } => {
            out.push(STICKER);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, actor)?;
            out.extend_from_slice(file);
            out.push(u8::from(kept.is_some()));
            if let Some(kept) = kept {
                encode_str(&mut out, &kept.by)?;
                encode_str(&mut out, &kept.name)?;
                out.push(kept.kind as u8);
                out.extend_from_slice(&kept.sha256);
                for number in [kept.size, kept.width, kept.height] {
                    out.extend_from_slice(&number.to_be_bytes());
                }
            }
        }
        Op::Venue { venue, actor, now_ms, kept } => {
            out.push(VENUE);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&venue.to_be_bytes());
            out.push(u8::from(kept.is_some()));
            if let Some(kept) = kept {
                encode_str(&mut out, &kept.name)?;
                out.extend_from_slice(&kept.seats.to_be_bytes());
            }
        }
        Op::Tab { slug, actor, now_ms, change } => {
            out.push(TAB);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            crewcraft_proto::tabs::write_ask(&mut out, change)?;
        }
        Op::Picture { person, sha256 } => {
            out.push(PICTURE);
            encode_str(&mut out, person)?;
            out.push(u8::from(sha256.is_some()));
            out.extend_from_slice(sha256.as_ref().map(<[u8; 32]>::as_slice).unwrap_or_default());
        }
        Op::Absence { user, absence } => {
            out.push(ABSENCE);
            encode_str(&mut out, user)?;
            crewcraft_proto::presence::write_absence(&mut out, absence.as_ref())?;
        }
        Op::PeopleGroup { name, person, on } => {
            out.push(PEOPLE_GROUP);
            encode_str(&mut out, name)?;
            encode_str(&mut out, person)?;
            out.push(u8::from(*on));
        }
        Op::Later { number, kept: crate::later::Kept { author, draft, repeat, stopped } } => {
            let count = u8::try_from(draft.files.len()).map_err(|_| CodecError::FieldLength)?;
            out.push(if repeat.is_some() { REPEATING } else { LATER });
            out.extend_from_slice(&number.to_be_bytes());
            encode_str(&mut out, author)?;
            encode_str(&mut out, &draft.room)?;
            out.extend_from_slice(&draft.at_ms.to_be_bytes());
            out.push(crewcraft_proto::later::importance_code(draft.importance));
            out.extend_from_slice(&draft.quoted.unwrap_or(0).to_be_bytes());
            encode_str(&mut out, &draft.text)?;
            out.push(count);
            out.extend(draft.files.iter().flatten());
            out.push(stopped.map_or(0, crewcraft_proto::later::Stopped::code));
            if let Some(repeat) = repeat {
                out.push(repeat.every.code());
                out.extend_from_slice(&u16::try_from(repeat.times.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
                out.extend(repeat.times.iter().flat_map(|at_ms| at_ms.to_be_bytes()));
            }
        }
        Op::Poll { poll, post } => {
            let post = encode_op(post)?;
            if post.first() != Some(&POST) {
                return Err(CodecError::FieldLength);
            }
            out.push(POLL);
            encode_str(&mut out, &poll.question)?;
            out.extend_from_slice(&[u8::from(poll.several), u8::from(poll.named)]);
            out.push(u8::try_from(poll.choices.len()).map_err(|_| CodecError::FieldLength)?);
            poll.choices.iter().try_for_each(|choice| encode_str(&mut out, choice))?;
            out.extend_from_slice(&post);
        }
        Op::Vote { slug, user, cursor, choices } => {
            out.push(VOTE);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, user)?;
            out.extend_from_slice(&cursor.to_be_bytes());
            out.extend_from_slice(&choices.to_be_bytes());
        }
        Op::ClosePoll { slug, user, cursor } => {
            out.push(CLOSE_POLL);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, user)?;
            out.extend_from_slice(&cursor.to_be_bytes());
        }
        Op::DropFile { file } => {
            out.push(DROP_FILE);
            out.extend_from_slice(file);
        }
        Op::Suggest { number, by, suggest, now_ms } => {
            out.push(SUGGEST);
            out.extend_from_slice(&number.to_be_bytes());
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.extend_from_slice(&suggest.quoted.unwrap_or(0).to_be_bytes());
            [by, &suggest.person, &suggest.room, &suggest.key, &suggest.text, &suggest.note]
                .into_iter()
                .try_for_each(|field| encode_str(&mut out, field))?;
        }
        Op::LaterEnded { number } => {
            out.push(LATER_ENDED);
            out.extend_from_slice(&number.to_be_bytes());
        }
        Op::SentLater { number, post } => {
            let post = encode_op(post)?;
            can_be_late(&post)?;
            out.push(SENT_LATER);
            out.extend_from_slice(&number.to_be_bytes());
            out.extend_from_slice(&post);
        }
        Op::Report(report) => {
            out.push(REPORT);
            encode_str(&mut out, &report.slug)?;
            out.extend_from_slice(&report.target.to_be_bytes());
            for text in [&report.reporter, &report.author, &report.text, &report.reason] {
                encode_str(&mut out, text)?;
            }
            out.extend_from_slice(&report.at_ms.to_be_bytes());
        }
        Op::CloseReports { slug, actor, target } | Op::DeleteReported { slug, actor, target } => {
            out.push(if matches!(op, Op::DeleteReported { .. }) { DELETE_REPORTED } else { CLOSE_REPORTS });
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&target.to_be_bytes());
        }
        Op::Receipts { user, on } => {
            out.push(RECEIPTS);
            encode_str(&mut out, user)?;
            out.push(u8::from(*on));
        }
        Op::MarkUnread { slug, user, target } => {
            out.push(MARK_UNREAD);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, user)?;
            out.extend_from_slice(&target.to_be_bytes());
        }
        Op::FileStored { slug, uploader, file, sha256, size, name, image } => {
            out.push(FILE_STORED);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, uploader)?;
            out.extend_from_slice(file);
            out.extend_from_slice(sha256);
            out.extend_from_slice(&size.to_be_bytes());
            encode_str(&mut out, name)?;
            match image {
                None => out.push(0),
                Some((width, height)) => {
                    out.push(1);
                    out.extend_from_slice(&width.to_be_bytes());
                    out.extend_from_slice(&height.to_be_bytes());
                }
            }
        }
        Op::PostFiles { slug, author, text, now_ms, files } => {
            out.push(POST_FILES);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, author)?;
            encode_str(&mut out, text)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.push(u8::try_from(files.len()).map_err(|_| CodecError::FieldLength)?);
            for file in files {
                out.extend_from_slice(file);
            }
        }
        Op::CallStart { slug, call, actor, video, now_ms } => {
            out.push(CALL_START);
            encode_str(&mut out, slug)?;
            out.extend_from_slice(&call.to_be_bytes());
            encode_str(&mut out, actor)?;
            out.push(u8::from(*video));
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::CallJoin { slug, call, actor, now_ms } | Op::CallLeave { slug, call, actor, now_ms } => {
            out.push(if matches!(op, Op::CallJoin { .. }) { CALL_JOIN } else { CALL_LEAVE });
            encode_str(&mut out, slug)?;
            out.extend_from_slice(&call.to_be_bytes());
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::CallEnd { slug, call, ended_ms } => {
            out.push(CALL_END);
            encode_str(&mut out, slug)?;
            out.extend_from_slice(&call.to_be_bytes());
            out.extend_from_slice(&ended_ms.to_be_bytes());
        }
        Op::CallRoles { slug, call, actor, only, presenters, now_ms } => {
            out.push(CALL_ROLES);
            encode_str(&mut out, slug)?;
            out.extend_from_slice(&call.to_be_bytes());
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_roles(&mut out, *only, presenters)?;
        }
        Op::Rule { doing, who } => {
            out.extend_from_slice(&[RULE, doing.code()]);
            write_who(&mut out, who).map_err(|_| CodecError::FieldLength)?;
        }
        Op::CallGroups { slug, call, actor, ends_ms, places, now_ms } => {
            out.push(CALL_GROUPS);
            encode_str(&mut out, slug)?;
            out.extend_from_slice(&call.to_be_bytes());
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.extend_from_slice(&ends_ms.to_be_bytes());
            out.extend_from_slice(&u32::try_from(places.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
            for (person, group) in places {
                encode_str(&mut out, person)?;
                out.push(*group);
            }
        }
        Op::ImportRoom { key, name } => {
            out.push(IMPORT_ROOM);
            encode_str(&mut out, key)?;
            encode_str(&mut out, name)?;
        }
        Op::ImportMessage { slug, key, author, sent_ms, text, deleted, parent } => {
            out.push(IMPORT_MESSAGE);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, key)?;
            encode_str(&mut out, author)?;
            out.extend_from_slice(&sent_ms.to_be_bytes());
            encode_str(&mut out, text)?;
            out.push(u8::from(*deleted));
            out.extend_from_slice(&parent.to_be_bytes());
        }
        Op::ImportEdit { slug, key, text, edited_ms } => {
            out.push(IMPORT_EDIT);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, key)?;
            encode_str(&mut out, text)?;
            out.extend_from_slice(&edited_ms.to_be_bytes());
        }
        Op::ImportDelete { slug, key } => {
            out.push(IMPORT_DELETE);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, key)?;
        }
        Op::ImportFiles { slug, key, files } => {
            out.push(IMPORT_FILES);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, key)?;
            out.push(u8::try_from(files.len()).map_err(|_| CodecError::FieldLength)?);
            for (name, size, id) in files {
                encode_str(&mut out, name)?;
                out.extend_from_slice(&size.to_be_bytes());
                match id {
                    Some(id) => {
                        out.push(1);
                        out.extend_from_slice(id);
                    }
                    None => out.push(0),
                }
            }
        }
        Op::ImportDetails { slug, key, quoted, reactions } => {
            out.push(IMPORT_DETAILS);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, key)?;
            out.extend_from_slice(&quoted.to_be_bytes());
            out.extend_from_slice(&u16::try_from(reactions.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
            for (reaction, person) in reactions {
                reaction.write(&mut out)?;
                encode_str(&mut out, person)?;
            }
        }
        Op::React { slug, actor, target, reaction, on, now_ms } => {
            out.push(REACT);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&target.to_be_bytes());
            reaction.write(&mut out)?;
            out.push(u8::from(*on));
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::Pin { slug, actor, target, on, now_ms } => {
            out.push(PIN);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&target.to_be_bytes());
            out.push(u8::from(*on));
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::SaveMessage { slug, actor, target, on } => {
            out.push(SAVE_MESSAGE);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            out.extend_from_slice(&target.to_be_bytes());
            out.push(u8::from(*on));
        }
        Op::Meeting(record) => encode_meeting(&mut out, record)?,
        Op::Guest(record) => encode_guest(&mut out, record)?,
        Op::Reply { slug, author, parent, text, now_ms } => {
            out.push(REPLY);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, author)?;
            out.extend_from_slice(&parent.to_be_bytes());
            encode_str(&mut out, text)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::Quote { slug, author, quoted, text, now_ms, files } => {
            out.push(QUOTE);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, author)?;
            out.extend_from_slice(&quoted.to_be_bytes());
            encode_str(&mut out, text)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.push(u8::try_from(files.len()).map_err(|_| CodecError::FieldLength)?);
            files.iter().for_each(|file| out.extend_from_slice(file));
        }
        Op::Marked { importance, post } => {
            let post = encode_op(post)?;
            can_be_marked(&post)?;
            out.extend_from_slice(&[MARKED, importance.code()]);
            out.extend_from_slice(&post);
        }
        Op::Forward { slug, author, origin, html, now_ms, files } => {
            out.push(FORWARD);
            encode_str(&mut out, slug)?;
            encode_str(&mut out, author)?;
            encode_str(&mut out, &origin.author)?;
            out.push(u8::from(origin.sent_ms.is_some()));
            out.extend_from_slice(&origin.sent_ms.unwrap_or(0).to_be_bytes());
            encode_str(&mut out, html)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.push(u8::try_from(files.len()).map_err(|_| CodecError::FieldLength)?);
            files.iter().for_each(|(file, source)| out.extend_from_slice(&[*file, *source].concat()));
        }
        Op::CreateGroup { owner, name, people, now_ms }
        | Op::Team { owner, name, people, now_ms }
        | Op::TeamLike { owner, name, people, now_ms, .. } => {
            out.push(match op {
                Op::Team { .. } => TEAM,
                Op::TeamLike { .. } => TEAM_LIKE,
                _ => CREATE_GROUP,
            });
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, owner)?;
            encode_str(&mut out, name)?;
            out.extend_from_slice(&u32::try_from(people.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
            for person in people {
                encode_str(&mut out, person)?;
            }
            if let Op::TeamLike { channels, .. } = op {
                out.extend_from_slice(&u32::try_from(channels.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
                for text in channels.iter().flat_map(|channel| [&channel.name, &channel.topic, &channel.posting]) {
                    encode_str(&mut out, text)?;
                }
            }
        }
        Op::ShareChannel { room, team, actor, on, now_ms } => {
            out.push(SHARE_CHANNEL);
            out.extend_from_slice(&now_ms.to_be_bytes());
            for text in [room, team, actor] {
                encode_str(&mut out, text)?;
            }
            out.push(u8::from(*on));
        }
        Op::Library { room, actor, now_ms, change, file } => {
            out.push(LIBRARY);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, room)?;
            encode_str(&mut out, actor)?;
            crewcraft_proto::library::write_change(&mut out, change)?;
            out.push(u8::from(file.is_some()));
            out.extend_from_slice(file.as_ref().map_or(&[][..], |file| file));
        }
        Op::LibraryShare { room, actor, now_ms, share, what } => {
            out.push(LIBRARY_SHARE);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, room)?;
            encode_str(&mut out, actor)?;
            out.extend_from_slice(share);
            match what {
                Sharing::Make { entry, may_save, days } => {
                    out.push(1);
                    out.extend_from_slice(&entry.to_be_bytes());
                    out.extend_from_slice(&[u8::from(*may_save), *days]);
                }
                Sharing::End => out.push(2),
                Sharing::Open => out.push(3),
                Sharing::Save { seen, source, file } => {
                    out.push(4);
                    out.extend_from_slice(&seen.to_be_bytes());
                    out.extend_from_slice(source);
                    out.extend_from_slice(file);
                }
            }
        }
        Op::LibraryDrop { room, entry } => {
            out.push(LIBRARY_DROP);
            encode_str(&mut out, room)?;
            out.extend_from_slice(&entry.to_be_bytes());
        }
        Op::TeamChannel { team, actor, name, now_ms }
        | Op::PrivateChannel { team, actor, name, now_ms }
        | Op::TeamName { team, actor, name, now_ms } => {
            out.push(match op {
                Op::TeamName { .. } => TEAM_NAME,
                Op::PrivateChannel { .. } => PRIVATE_CHANNEL,
                _ => TEAM_CHANNEL,
            });
            out.extend_from_slice(&now_ms.to_be_bytes());
            for text in [team, actor, name] {
                encode_str(&mut out, text)?;
            }
        }
        Op::Direct { actor, person, now_ms } => {
            out.push(DIRECT);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, actor)?;
            encode_str(&mut out, person)?;
        }
        Op::Member { slug, actor, person, change, now_ms } | Op::LookedAfter { slug, actor, person, change, now_ms } => {
            out.push(if matches!(op, Op::Member { .. }) { MEMBER } else { LOOKED_AFTER });
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            encode_str(&mut out, person)?;
            out.push(change.code());
        }
        Op::Keep { room, period, now_ms } => {
            out.push(KEEP);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, room)?;
            let days = match period {
                Some(Period::Forever) => 0,
                Some(Period::Days(days)) => *days,
                None => u32::MAX,
            };
            out.extend_from_slice(&days.to_be_bytes());
        }
        Op::Hold { case, what, now_ms } => {
            out.push(HOLD);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, case)?;
            let (code, which) = match what {
                None => (0, ""),
                Some(Held::Person(person)) => (1, person.as_str()),
                Some(Held::Room(room)) => (2, room.as_str()),
                Some(Held::Everything) => (3, ""),
            };
            out.push(code);
            encode_str(&mut out, which)?;
        }
        Op::Old { slug, messages, told } => {
            out.push(OLD);
            encode_str(&mut out, slug)?;
            out.extend_from_slice(&told.to_be_bytes());
            out.extend_from_slice(&u32::try_from(messages.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
            messages.iter().for_each(|cursor| out.extend_from_slice(&cursor.to_be_bytes()));
        }
        Op::Describe { slug, actor, what, text, now_ms } => {
            out.push(DESCRIBE);
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_str(&mut out, slug)?;
            encode_str(&mut out, actor)?;
            out.push(what.code());
            encode_str(&mut out, text)?;
        }
        Op::ServicePost { slug, author, key, text, now_ms } => {
            out.push(SERVICE_POST);
            for field in [slug, author, key, text] {
                encode_str(&mut out, field)?;
            }
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::ServiceReads { slug, owner, service, on, now_ms } => {
            out.push(SERVICE_READS);
            out.extend_from_slice(&now_ms.to_be_bytes());
            for field in [slug, owner, service] {
                encode_str(&mut out, field)?;
            }
            out.push(u8::from(*on));
        }
        Op::ServiceReply { slug, author, key, quoted, text, now_ms } => {
            out.push(SERVICE_REPLY);
            for field in [slug, author, key] {
                encode_str(&mut out, field)?;
            }
            out.extend_from_slice(&quoted.to_be_bytes());
            encode_str(&mut out, text)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        Op::ServicePostFiles { slug, author, key, text, now_ms, files } => {
            out.push(SERVICE_POST_FILES);
            for field in [slug, author, key, text] {
                encode_str(&mut out, field)?;
            }
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.push(u8::try_from(files.len()).map_err(|_| CodecError::FieldLength)?);
            for file in files {
                out.extend_from_slice(file);
            }
        }
        Op::NoticeRoom { service, person, name } => {
            out.push(NOTICE_ROOM);
            for field in [service, person, name] {
                encode_str(&mut out, field)?;
            }
        }
        Op::LinkedRoom { service, record, name, people, now_ms } => {
            out.push(LINKED_ROOM);
            out.extend_from_slice(&now_ms.to_be_bytes());
            for field in [service, record, name] {
                encode_str(&mut out, field)?;
            }
            out.extend_from_slice(&u32::try_from(people.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
            for person in people {
                encode_str(&mut out, person)?;
            }
        }
        Op::ArchiveDirect { slug } => {
            out.extend_from_slice(&[CONTINUATION, ARCHIVE_DIRECT]);
            encode_str(&mut out, slug)?;
        }
        Op::Continue { archive, actor, direct, people, now_ms } => {
            out.extend_from_slice(&[CONTINUATION, CONTINUE]);
            encode_str(&mut out, archive)?;
            encode_str(&mut out, actor)?;
            out.push(u8::from(*direct));
            out.extend_from_slice(&u32::try_from(people.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
            for person in people {
                encode_str(&mut out, person)?;
            }
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
    }
    Ok(out)
}

/// Decode exactly one record. Errors in the order the bytes are read: the tag (`Truncated`, or `BadKind(tag)` for any
/// other tag), then each field in order (a string's length is checked against `MAX_STR`, `FieldLength`, before its
/// bytes are read; `Truncated` when bytes run out; `BadUtf8`; a role byte above 3 is `BadKind(byte)`), then
/// `TrailingBytes`.
pub fn decode_op(bytes: &[u8]) -> Result<Op, CodecError> {
    let mut pos: usize = 0;

    if pos + 1 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let tag = bytes[pos];
    pos += 1;

    match tag {
        1 => {
            let owner = decode_str(bytes, &mut pos)?;
            let name = decode_str(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::CreateRoom { owner, name })
        }
        2 => {
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let user = decode_str(bytes, &mut pos)?;
            if pos + 1 > bytes.len() {
                return Err(CodecError::Truncated);
            }
            let role_byte = bytes[pos];
            pos += 1;
            let role = match role_byte {
                0 => Role::Guest,
                1 => Role::Member,
                2 => Role::Admin,
                3 => Role::Owner,
                _ => return Err(CodecError::BadKind(role_byte)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::AddMember { slug, actor, user, role })
        }
        3 => {
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let user = decode_str(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::RemoveMember { slug, actor, user })
        }
        4 => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Post { slug, author, text, now_ms })
        }
        5 => {
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let target = decode_u64(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Edit { slug, actor, target, text, now_ms })
        }
        6 => {
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let target = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Delete { slug, actor, target })
        }
        7 => {
            let slug = decode_str(bytes, &mut pos)?;
            let user = decode_str(bytes, &mut pos)?;
            let cursor = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::MarkRead { slug, user, cursor })
        }
        ROOM_SETTING => {
            let slug = decode_str(bytes, &mut pos)?;
            let user = decode_str(bytes, &mut pos)?;
            let [code, on] = decode_array::<2>(bytes, &mut pos)?;
            let setting = crewcraft_proto::room_settings::RoomSetting::from_code(code).ok_or(CodecError::BadKind(code))?;
            let on = match on {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::RoomSetting { slug, user, setting, on })
        }
        SECTIONS => {
            let user = decode_str(bytes, &mut pos)?;
            let sections = crewcraft_proto::sections::read(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Sections { user, sections })
        }
        STATUS => {
            let user = decode_str(bytes, &mut pos)?;
            let (choice, text) = crewcraft_proto::presence::read_choice(bytes, &mut pos)?;
            let until_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Status { user, choice, text, until_ms })
        }
        WORK_HOURS => {
            let user = decode_str(bytes, &mut pos)?;
            let hours = crewcraft_proto::work_hours::read_hours(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::WorkHours { user, hours })
        }
        CALL_REPORT => {
            let day = u32::from_be_bytes(decode_array(bytes, &mut pos)?);
            let report = crewcraft_proto::call_report::read_report(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::CallReport { day, report })
        }
        CARD => {
            let person = decode_str(bytes, &mut pos)?;
            let by_operator = match bytes.get(pos) {
                None => return Err(CodecError::Truncated),
                Some(0) => false,
                Some(1) => true,
                Some(other) => return Err(CodecError::BadKind(*other)),
            };
            pos += 1;
            let details = crewcraft_proto::directory::read_details(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Card { person, by_operator, details })
        }
        PICTURE => {
            let person = decode_str(bytes, &mut pos)?;
            let sha256 = match bytes.get(pos..) {
                None | Some([]) => return Err(CodecError::Truncated),
                Some([0]) => None,
                Some([1, rest @ ..]) if rest.len() < 32 => return Err(CodecError::Truncated),
                Some([1, rest @ ..]) => Some(rest.try_into().map_err(|_| CodecError::TrailingBytes)?),
                Some([0, ..]) => return Err(CodecError::TrailingBytes),
                Some([other, ..]) => return Err(CodecError::BadKind(*other)),
            };
            Ok(Op::Picture { person, sha256 })
        }
        ABSENCE => {
            let user = decode_str(bytes, &mut pos)?;
            let absence = crewcraft_proto::presence::read_absence(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Absence { user, absence })
        }
        PEOPLE_GROUP => {
            let (name, person) = (decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?);
            let on = match bytes.get(pos..) {
                Some([]) | None => return Err(CodecError::Truncated),
                Some([0]) => false,
                Some([1]) => true,
                Some([other]) => return Err(CodecError::BadKind(*other)),
                Some(_) => return Err(CodecError::TrailingBytes),
            };
            Ok(Op::PeopleGroup { name, person, on })
        }
        tag @ (LATER | REPEATING) => {
            let number = decode_u64(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let room = decode_str(bytes, &mut pos)?;
            let at_ms = decode_u64(bytes, &mut pos)?;
            let [importance] = decode_array::<1>(bytes, &mut pos)?;
            let importance = crewcraft_proto::later::importance_from(importance)?;
            let quoted = Some(decode_u64(bytes, &mut pos)?).filter(|quoted| *quoted != 0);
            let text = decode_str(bytes, &mut pos)?;
            let [count] = decode_array::<1>(bytes, &mut pos)?;
            let files = (0..count).map(|_| decode_array::<16>(bytes, &mut pos)).collect::<Result<_, _>>()?;
            let [stopped] = decode_array::<1>(bytes, &mut pos)?;
            let stopped = if stopped == 0 { None } else { Some(crewcraft_proto::later::Stopped::from_code(stopped)?) };
            let repeat = if tag == REPEATING {
                let every = crewcraft_proto::later::Every::from_code(decode_array::<1>(bytes, &mut pos)?[0])?;
                let count = u16::from_be_bytes(decode_array::<2>(bytes, &mut pos)?);
                let times = (0..count).map(|_| decode_u64(bytes, &mut pos)).collect::<Result<_, _>>()?;
                Some(crewcraft_proto::later::Repeat { every, times })
            } else {
                None
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            let draft = crewcraft_proto::later::Draft { room, at_ms, importance, quoted, text, files };
            Ok(Op::Later { number, kept: crate::later::Kept { author, draft, repeat, stopped } })
        }
        POLL => {
            let question = decode_str(bytes, &mut pos)?;
            let [several, named, count] = decode_array::<3>(bytes, &mut pos)?;
            let choices = (0..count).map(|_| decode_str(bytes, &mut pos)).collect::<Result<_, _>>()?;
            let post = &bytes[pos..];
            if post.first() != Some(&POST) {
                return Err(CodecError::FieldLength);
            }
            let poll = crewcraft_proto::polls::NewPoll { question, choices, several: several != 0, named: named != 0 };
            Ok(Op::Poll { poll, post: Box::new(decode_op(post)?) })
        }
        VOTE => {
            let slug = decode_str(bytes, &mut pos)?;
            let user = decode_str(bytes, &mut pos)?;
            let cursor = decode_u64(bytes, &mut pos)?;
            let choices = u16::from_be_bytes(decode_array(bytes, &mut pos)?);
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Vote { slug, user, cursor, choices })
        }
        CLOSE_POLL => {
            let slug = decode_str(bytes, &mut pos)?;
            let user = decode_str(bytes, &mut pos)?;
            let cursor = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ClosePoll { slug, user, cursor })
        }
        DROP_FILE => {
            let file = decode_array::<16>(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::DropFile { file })
        }
        LATER_ENDED => {
            let number = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::LaterEnded { number })
        }
        SENT_LATER => {
            let number = decode_u64(bytes, &mut pos)?;
            let post = &bytes[pos..];
            can_be_late(post)?;
            Ok(Op::SentLater { number, post: Box::new(decode_op(post)?) })
        }
        REPORT => {
            let slug = decode_str(bytes, &mut pos)?;
            let target = decode_u64(bytes, &mut pos)?;
            let mut text = || decode_str(bytes, &mut pos);
            let (reporter, author, text, reason) = (text()?, text()?, text()?, text()?);
            let at_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Report(crate::reports::Reported { slug, target, reporter, author, text, reason, at_ms }))
        }
        CLOSE_REPORTS | DELETE_REPORTED => {
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let target = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(if tag == DELETE_REPORTED { Op::DeleteReported { slug, actor, target } } else { Op::CloseReports { slug, actor, target } })
        }
        RECEIPTS => {
            let user = decode_str(bytes, &mut pos)?;
            let on = match bytes.get(pos..) {
                Some([0]) => false,
                Some([1]) => true,
                Some([]) | None => return Err(CodecError::Truncated),
                Some([other]) => return Err(CodecError::BadKind(*other)),
                Some(_) => return Err(CodecError::TrailingBytes),
            };
            Ok(Op::Receipts { user, on })
        }
        MARK_ACTIVITY_SEEN => {
            let user = decode_str(bytes, &mut pos)?;
            let through = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::MarkActivitySeen { user, through })
        }
        MARK_UNREAD => {
            let slug = decode_str(bytes, &mut pos)?;
            let user = decode_str(bytes, &mut pos)?;
            let target = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::MarkUnread { slug, user, target })
        }
        FILE_STORED => {
            let slug = decode_str(bytes, &mut pos)?;
            let uploader = decode_str(bytes, &mut pos)?;
            let file = decode_array::<16>(bytes, &mut pos)?;
            let sha256 = decode_array::<32>(bytes, &mut pos)?;
            let size = decode_u64(bytes, &mut pos)?;
            let name = decode_str(bytes, &mut pos)?;
            let [has_image] = decode_array::<1>(bytes, &mut pos)?;
            let image = match has_image {
                0 => None,
                1 => {
                    let [w0, w1, w2, w3] = decode_array::<4>(bytes, &mut pos)?;
                    let [h0, h1, h2, h3] = decode_array::<4>(bytes, &mut pos)?;
                    Some((u32::from_be_bytes([w0, w1, w2, w3]), u32::from_be_bytes([h0, h1, h2, h3])))
                }
                other => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::FileStored { slug, uploader, file, sha256, size, name, image })
        }
        POST_FILES => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            let [count] = decode_array::<1>(bytes, &mut pos)?;
            let mut files = Vec::with_capacity(usize::from(count));
            for _ in 0..count {
                files.push(decode_array::<16>(bytes, &mut pos)?);
            }
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::PostFiles { slug, author, text, now_ms, files })
        }
        MEETING => {
            let op = decode_meeting(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Meeting(op))
        }
        GUEST => {
            let op = decode_guest(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Guest(op))
        }
        REPLY => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let parent = decode_u64(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Reply { slug, author, parent, text, now_ms })
        }
        QUOTE => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let quoted = decode_u64(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            let [count] = decode_array::<1>(bytes, &mut pos)?;
            let files = (0..count).map(|_| decode_array::<16>(bytes, &mut pos)).collect::<Result<_, _>>()?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Quote { slug, author, quoted, text, now_ms, files })
        }
        MARKED => {
            let [importance] = decode_array::<1>(bytes, &mut pos)?;
            let post = &bytes[pos..];
            can_be_marked(post)?;
            Ok(Op::Marked { importance: crewcraft_proto::importance::Importance::from_code(importance)?, post: Box::new(decode_op(post)?) })
        }
        FORWARD => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let origin_author = decode_str(bytes, &mut pos)?;
            let [has_time] = decode_array::<1>(bytes, &mut pos)?;
            let time = decode_u64(bytes, &mut pos)?;
            let sent_ms = match has_time {
                0 if time == 0 => None,
                1 => Some(time),
                _ => return Err(CodecError::BadKind(has_time)),
            };
            let html = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            let [count] = decode_array::<1>(bytes, &mut pos)?;
            let files = (0..count)
                .map(|_| Ok((decode_array::<16>(bytes, &mut pos)?, decode_array::<16>(bytes, &mut pos)?)))
                .collect::<Result<_, CodecError>>()?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Forward { slug, author, origin: crewcraft_proto::forward::Origin { author: origin_author, sent_ms }, html, now_ms, files })
        }
        REACT => {
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let target = decode_u64(bytes, &mut pos)?;
            let reaction = Reaction::read(bytes, &mut pos)?;
            let [on] = decode_array::<1>(bytes, &mut pos)?;
            let on = match on {
                0 => false,
                1 => true,
                other => return Err(CodecError::BadKind(other)),
            };
            let now_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::React { slug, actor, target, reaction, on, now_ms })
        }
        PIN | SAVE_MESSAGE => {
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let target = decode_u64(bytes, &mut pos)?;
            let on = match decode_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            let op = if tag == PIN {
                Op::Pin { slug, actor, target, on, now_ms: decode_u64(bytes, &mut pos)? }
            } else {
                Op::SaveMessage { slug, actor, target, on }
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(op)
        }
        CALL_START => {
            let slug = decode_str(bytes, &mut pos)?;
            let call = decode_u64(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let video = match decode_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            let now_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::CallStart { slug, call, actor, video, now_ms })
        }
        CALL_JOIN | CALL_LEAVE => {
            let slug = decode_str(bytes, &mut pos)?;
            let call = decode_u64(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(if tag == CALL_JOIN { Op::CallJoin { slug, call, actor, now_ms } } else { Op::CallLeave { slug, call, actor, now_ms } })
        }
        CALL_END => {
            let slug = decode_str(bytes, &mut pos)?;
            let call = decode_u64(bytes, &mut pos)?;
            let ended_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::CallEnd { slug, call, ended_ms })
        }
        CALL_ROLES => {
            let slug = decode_str(bytes, &mut pos)?;
            let call = decode_u64(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            let (only, presenters) = decode_roles(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::CallRoles { slug, call, actor, only, presenters, now_ms })
        }
        RULE => {
            let [code] = decode_array::<1>(bytes, &mut pos)?;
            let doing = Doing::from_code(code).ok_or(CodecError::BadKind(code))?;
            let who = read_who(bytes, &mut pos).map_err(|_| CodecError::BadKind(code))?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Rule { doing, who })
        }
        CALL_GROUPS => {
            let (slug, call) = (decode_str(bytes, &mut pos)?, decode_u64(bytes, &mut pos)?);
            let (actor, now_ms) = (decode_str(bytes, &mut pos)?, decode_u64(bytes, &mut pos)?);
            let ends_ms = decode_u64(bytes, &mut pos)?;
            let count = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
            let mut place = || Ok((decode_str(bytes, &mut pos)?, u8::from_be_bytes(decode_array::<1>(bytes, &mut pos)?)));
            let places = (0..count).map(|_| place()).collect::<Result<_, CodecError>>()?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::CallGroups { slug, call, actor, ends_ms, places, now_ms })
        }
        IMPORT_ROOM => {
            let key = decode_str(bytes, &mut pos)?;
            let name = decode_str(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ImportRoom { key, name })
        }
        IMPORT_MESSAGE => {
            let slug = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let sent_ms = decode_u64(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let deleted = match decode_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            let parent = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ImportMessage { slug, key, author, sent_ms, text, deleted, parent })
        }
        IMPORT_EDIT => {
            let slug = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let edited_ms = decode_u64(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ImportEdit { slug, key, text, edited_ms })
        }
        IMPORT_DELETE => {
            let slug = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ImportDelete { slug, key })
        }
        IMPORT_FILES => {
            let slug = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            let [count] = decode_array::<1>(bytes, &mut pos)?;
            let mut files = Vec::with_capacity(usize::from(count));
            for _ in 0..count {
                let name = decode_str(bytes, &mut pos)?;
                let size = decode_u64(bytes, &mut pos)?;
                let id = match decode_array::<1>(bytes, &mut pos)? {
                    [0] => None,
                    [1] => Some(decode_array::<16>(bytes, &mut pos)?),
                    [other] => return Err(CodecError::BadKind(other)),
                };
                files.push((name, size, id));
            }
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ImportFiles { slug, key, files })
        }
        IMPORT_DETAILS => {
            let slug = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            let quoted = decode_u64(bytes, &mut pos)?;
            let count = u16::from_be_bytes(decode_array::<2>(bytes, &mut pos)?);
            let mut reactions = Vec::new();
            for _ in 0..count {
                let reaction = Reaction::read(bytes, &mut pos)?;
                reactions.push((reaction, decode_str(bytes, &mut pos)?));
            }
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ImportDetails { slug, key, quoted, reactions })
        }
        CREATE_GROUP | TEAM | TEAM_LIKE => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let owner = decode_str(bytes, &mut pos)?;
            let name = decode_str(bytes, &mut pos)?;
            let count = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
            // Each person takes at least four bytes, so the count cannot ask for more than the record holds.
            let mut people = Vec::new();
            for _ in 0..count {
                people.push(decode_str(bytes, &mut pos)?);
            }
            let mut channels = Vec::new();
            if tag == TEAM_LIKE {
                for _ in 0..u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?) {
                    let (name, topic) = (decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?);
                    channels.push(NewChannel { name, topic, posting: decode_str(bytes, &mut pos)? });
                }
            }
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(match tag {
                TEAM => Op::Team { owner, name, people, now_ms },
                TEAM_LIKE => Op::TeamLike { owner, name, people, channels, now_ms },
                _ => Op::CreateGroup { owner, name, people, now_ms },
            })
        }
        SHARE_CHANNEL => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let (room, team, actor) = (decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?);
            let on = match decode_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ShareChannel { room, team, actor, on, now_ms })
        }
        LIBRARY => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let (room, actor) = (decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?);
            let change = crewcraft_proto::library::read_change(bytes, &mut pos)?;
            let file = match decode_array::<1>(bytes, &mut pos)? {
                [0] => None,
                [1] => Some(decode_array::<16>(bytes, &mut pos)?),
                [other] => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Library { room, actor, now_ms, change, file })
        }
        SUGGEST => {
            let [number, now_ms, quoted] = [decode_u64(bytes, &mut pos)?, decode_u64(bytes, &mut pos)?, decode_u64(bytes, &mut pos)?];
            let mut field = || decode_str(bytes, &mut pos);
            let (by, person, room, key, text, note) = (field()?, field()?, field()?, field()?, field()?, field()?);
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            let quoted = Some(quoted).filter(|quoted| *quoted != 0);
            Ok(Op::Suggest { number, by, suggest: crewcraft_proto::suggestions::Suggest { person, room, quoted, key, text, note }, now_ms })
        }
        LIBRARY_SHARE => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let (room, actor) = (decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?);
            let share = decode_array::<16>(bytes, &mut pos)?;
            let what = match decode_array::<1>(bytes, &mut pos)? {
                [1] => {
                    let entry = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
                    match decode_array::<2>(bytes, &mut pos)? {
                        [may_save @ (0 | 1), days] => Sharing::Make { entry, may_save: may_save == 1, days },
                        [other, _] => return Err(CodecError::BadKind(other)),
                    }
                }
                [2] => Sharing::End,
                [3] => Sharing::Open,
                [4] => Sharing::Save {
                    seen: u16::from_be_bytes(decode_array::<2>(bytes, &mut pos)?),
                    source: decode_array::<16>(bytes, &mut pos)?,
                    file: decode_array::<16>(bytes, &mut pos)?,
                },
                [other] => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::LibraryShare { room, actor, now_ms, share, what })
        }
        LIBRARY_DROP => {
            let (room, entry) = (decode_str(bytes, &mut pos)?, u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?));
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::LibraryDrop { room, entry })
        }
        TEAM_CHANNEL | TEAM_NAME | PRIVATE_CHANNEL => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let (team, actor, name) = (decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?, decode_str(bytes, &mut pos)?);
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(match tag {
                TEAM_NAME => Op::TeamName { team, actor, name, now_ms },
                PRIVATE_CHANNEL => Op::PrivateChannel { team, actor, name, now_ms },
                _ => Op::TeamChannel { team, actor, name, now_ms },
            })
        }
        DIRECT => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let actor = decode_str(bytes, &mut pos)?;
            let person = decode_str(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Direct { actor, person, now_ms })
        }
        MEMBER | LOOKED_AFTER => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let person = decode_str(bytes, &mut pos)?;
            let [code] = decode_array::<1>(bytes, &mut pos)?;
            let change = crewcraft_proto::members::MemberChange::from_code(code).ok_or(CodecError::BadKind(code))?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(match tag {
                MEMBER => Op::Member { slug, actor, person, change, now_ms },
                _ => Op::LookedAfter { slug, actor, person, change, now_ms },
            })
        }
        KEEP => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let room = decode_str(bytes, &mut pos)?;
            let period = match u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?) {
                0 => Some(Period::Forever),
                u32::MAX => None,
                days => Some(Period::Days(days)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Keep { room, period, now_ms })
        }
        HOLD => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let case = decode_str(bytes, &mut pos)?;
            let [code] = decode_array::<1>(bytes, &mut pos)?;
            let which = decode_str(bytes, &mut pos)?;
            let what = match code {
                0 => None,
                1 => Some(Held::Person(which)),
                2 => Some(Held::Room(which)),
                3 => Some(Held::Everything),
                _ => return Err(CodecError::BadKind(code)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Hold { case, what, now_ms })
        }
        OLD => {
            let slug = decode_str(bytes, &mut pos)?;
            let told = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
            let count = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
            let messages: Vec<u64> = (0..count).map(|_| decode_u64(bytes, &mut pos)).collect::<Result<_, _>>()?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Old { slug, messages, told })
        }
        DESCRIBE => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let [code] = decode_array::<1>(bytes, &mut pos)?;
            let what = crewcraft_proto::room_details::Detail::from_code(code).ok_or(CodecError::BadKind(code))?;
            let text = decode_str(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Describe { slug, actor, what, text, now_ms })
        }
        SERVICE_POST => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ServicePost { slug, author, key, text, now_ms })
        }
        SERVICE_READS => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let slug = decode_str(bytes, &mut pos)?;
            let owner = decode_str(bytes, &mut pos)?;
            let service = decode_str(bytes, &mut pos)?;
            let on = match decode_array::<1>(bytes, &mut pos)? {
                [0] => false,
                [1] => true,
                [other] => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ServiceReads { slug, owner, service, on, now_ms })
        }
        SERVICE_REPLY => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            let quoted = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ServiceReply { slug, author, key, quoted, text, now_ms })
        }
        SERVICE_POST_FILES => {
            let slug = decode_str(bytes, &mut pos)?;
            let author = decode_str(bytes, &mut pos)?;
            let key = decode_str(bytes, &mut pos)?;
            let text = decode_str(bytes, &mut pos)?;
            let now_ms = decode_u64(bytes, &mut pos)?;
            let [count] = decode_array::<1>(bytes, &mut pos)?;
            let files = (0..count).map(|_| decode_array::<16>(bytes, &mut pos)).collect::<Result<Vec<_>, _>>()?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::ServicePostFiles { slug, author, key, text, now_ms, files })
        }
        STICKER => {
            let now_ms = decode_u64(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let file = decode_array(bytes, &mut pos)?;
            let kept = match decode_array(bytes, &mut pos)? {
                [0] => None,
                [1] => {
                    let by = decode_str(bytes, &mut pos)?;
                    let name = decode_str(bytes, &mut pos)?;
                    let [kind] = decode_array(bytes, &mut pos)?;
                    let kind = crewcraft_proto::stickers::Kind::from_number(kind).ok_or(CodecError::BadKind(kind))?;
                    let sha256 = decode_array(bytes, &mut pos)?;
                    let mut number = || Ok(u32::from_be_bytes(decode_array(bytes, &mut pos)?));
                    let (size, width, height) = (number()?, number()?, number()?);
                    Some(crate::stickers::Kept { by, name, kind, sha256, size, width, height })
                }
                [other] => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Sticker { file, actor, now_ms, kept })
        }
        VENUE => {
            let now_ms = decode_u64(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let venue = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
            let kept = match decode_array::<1>(bytes, &mut pos)? {
                [0] => None,
                [1] => {
                    Some(crate::venues::Kept { name: decode_str(bytes, &mut pos)?, seats: u16::from_be_bytes(decode_array::<2>(bytes, &mut pos)?) })
                }
                [other] => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Venue { venue, actor, now_ms, kept })
        }
        TAB => {
            let now_ms = decode_u64(bytes, &mut pos)?;
            let slug = decode_str(bytes, &mut pos)?;
            let actor = decode_str(bytes, &mut pos)?;
            let change = crewcraft_proto::tabs::read_ask(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::Tab { slug, actor, now_ms, change })
        }
        NOTICE_ROOM => {
            let service = decode_str(bytes, &mut pos)?;
            let person = decode_str(bytes, &mut pos)?;
            let name = decode_str(bytes, &mut pos)?;
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::NoticeRoom { service, person, name })
        }
        LINKED_ROOM => {
            let now_ms = u64::from_be_bytes(decode_array::<8>(bytes, &mut pos)?);
            let service = decode_str(bytes, &mut pos)?;
            let record = decode_str(bytes, &mut pos)?;
            let name = decode_str(bytes, &mut pos)?;
            let count = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
            let mut people = Vec::new();
            for _ in 0..count {
                people.push(decode_str(bytes, &mut pos)?);
            }
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(Op::LinkedRoom { service, record, name, people, now_ms })
        }
        CONTINUATION => {
            let op = match decode_array::<1>(bytes, &mut pos)? {
                [ARCHIVE_DIRECT] => Op::ArchiveDirect { slug: decode_str(bytes, &mut pos)? },
                [CONTINUE] => {
                    let archive = decode_str(bytes, &mut pos)?;
                    let actor = decode_str(bytes, &mut pos)?;
                    let direct = match decode_array::<1>(bytes, &mut pos)? {
                        [0] => false,
                        [1] => true,
                        [other] => return Err(CodecError::BadKind(other)),
                    };
                    let count = u32::from_be_bytes(decode_array::<4>(bytes, &mut pos)?);
                    // Each person takes at least four bytes, so the count cannot ask for more than the record holds.
                    let mut people = Vec::new();
                    for _ in 0..count {
                        people.push(decode_str(bytes, &mut pos)?);
                    }
                    let now_ms = decode_u64(bytes, &mut pos)?;
                    Op::Continue { archive, actor, direct, people, now_ms }
                }
                [other] => return Err(CodecError::BadKind(other)),
            };
            if pos != bytes.len() {
                return Err(CodecError::TrailingBytes);
            }
            Ok(op)
        }
        _ => Err(CodecError::BadKind(tag)),
    }
}

/// The tag of the continuation records (task T352), and the kinds that follow it.
const CONTINUATION: u8 = 34;
const ARCHIVE_DIRECT: u8 = 1;
const CONTINUE: u8 = 2;

/// The tag of `Op::FileStored` (task T330a).
const FILE_STORED: u8 = 16;
/// The tag of `Op::PostFiles` (task T330c).
const POST_FILES: u8 = 17;
/// The tag of `Op::Reply` (task T340a).
const REPLY: u8 = 18;
/// The tag of `Op::React` (task T341a).
const REACT: u8 = 19;
/// The tags of the import records (task T350a).
const IMPORT_ROOM: u8 = 20;
const IMPORT_MESSAGE: u8 = 21;
const IMPORT_EDIT: u8 = 22;
const IMPORT_DELETE: u8 = 23;
const IMPORT_FILES: u8 = 24;
/// The tags of the call records (task T360a1).
const CALL_START: u8 = 25;
const CALL_JOIN: u8 = 26;
const CALL_LEAVE: u8 = 27;
const CALL_END: u8 = 28;
const PIN: u8 = 29;
const SAVE_MESSAGE: u8 = 30;
const MARK_UNREAD: u8 = 31;
const ROOM_SETTING: u8 = 32;
const MARK_ACTIVITY_SEEN: u8 = 41;
/// The tag of `Op::Meeting` (task T370a).
const MEETING: u8 = 40;
const GUEST: u8 = 42;
/// The tag of `Op::CreateGroup` (task T317).
const CREATE_GROUP: u8 = 43;
/// The tag of `Op::Direct` (task T318).
const DIRECT: u8 = 44;
/// The tag of `Op::Member` (task T319a).
const MEMBER: u8 = 45;
/// The tag of `Op::Describe` (task T319c).
const DESCRIBE: u8 = 46;
/// A service account's post with its key (task T620f; 45 and 46 are taken by changes not merged yet).
const SERVICE_POST: u8 = 47;
/// The tag of `Op::NoticeRoom` (task T621).
const NOTICE_ROOM: u8 = 48;
/// The tag of `Op::Quote` (task T342a).
const QUOTE: u8 = 49;
/// The tag of `Op::Forward` (task T440).
const FORWARD: u8 = 53;
/// The tag of `Op::Sections` (task T447).
const SECTIONS: u8 = 55;
/// The tag of `Op::Status` (task T481).
const STATUS: u8 = 56;
/// The tag of `Op::Receipts` (task T485).
const RECEIPTS: u8 = 57;
/// The tags of `Op::Report`, `Op::CloseReports` and `Op::DeleteReported` (task T486).
const REPORT: u8 = 58;
const CLOSE_REPORTS: u8 = 59;
const DELETE_REPORTED: u8 = 60;
/// The tags of `Op::Later`, `Op::LaterEnded` and `Op::SentLater` (task T487).
const LATER: u8 = 61;
const LATER_ENDED: u8 = 62;
const SENT_LATER: u8 = 63;
/// The tag of `Op::Post`, with which the record of a poll ends.
const POST: u8 = 4;
/// The tags of `Op::Poll`, `Op::Vote` and `Op::ClosePoll` (task T488).
const POLL: u8 = 64;
const VOTE: u8 = 65;
const CLOSE_POLL: u8 = 66;
/// The tag of `Op::LinkedRoom` (task T494).
const LINKED_ROOM: u8 = 67;
/// The tag of `Op::Absence` (task T513).
const ABSENCE: u8 = 68;
/// The tag of `Op::PeopleGroup` (task T520).
const PEOPLE_GROUP: u8 = 69;
/// The tag of `Op::DropFile` (task T530).
const DROP_FILE: u8 = 70;
/// The tags of `Op::Team`, `Op::TeamChannel` and `Op::TeamName` (task T533).
const TEAM: u8 = 71;
const TEAM_CHANNEL: u8 = 72;
const TEAM_NAME: u8 = 73;
/// The tag of `Op::PrivateChannel` (task T536).
const PRIVATE_CHANNEL: u8 = 74;
/// The tag of `Op::ShareChannel` (task T539).
const SHARE_CHANNEL: u8 = 75;
/// The tags of `Op::Library` and `Op::LibraryDrop` (task T541).
const LIBRARY: u8 = 76;
const LIBRARY_DROP: u8 = 77;
/// The tag of `Op::LibraryShare` (task T544).
const LIBRARY_SHARE: u8 = 78;
/// The tag of `Op::Suggest` (task T553).
const SUGGEST: u8 = 79;
/// The tag of `Op::TeamLike` (task T556).
const TEAM_LIKE: u8 = 80;
/// The tag of `Op::WorkHours` (task T559).
const WORK_HOURS: u8 = 81;
/// The tag of `Op::Card` (task T560).
const CARD: u8 = 82;
/// The tag of `Op::Picture` (task T561).
const PICTURE: u8 = 83;
const REPEATING: u8 = 84;
/// The tag of `Op::CallRoles` (task T565).
const CALL_ROLES: u8 = 85;
/// The tag of `Op::LookedAfter` (task T574).
const LOOKED_AFTER: u8 = 86;
/// The tags of `Op::Keep`, `Op::Hold` and `Op::Old` (task T577).
const KEEP: u8 = 87;
const HOLD: u8 = 88;
const OLD: u8 = 89;
/// The tag of `Op::CallReport` (task T580).
const CALL_REPORT: u8 = 90;
/// The tag of `Op::ServicePostFiles` (task T635).
const SERVICE_POST_FILES: u8 = 91;
/// The tag of `Op::Sticker` (task T641).
const STICKER: u8 = 92;
/// The tag of `Op::Tab` (task T645).
const TAB: u8 = 93;
/// The tag of `Op::Venue` (task T648).
const VENUE: u8 = 94;
/// The tag of `Op::CallGroups` (task T652).
const CALL_GROUPS: u8 = 95;
/// The tag of `Op::Rule` (task T656).
const RULE: u8 = 96;
/// The tag of `Op::Marked` (task T441).
const MARKED: u8 = 54;

/// Whether the record that starts with these bytes is one a message sent later has: a post, or one with a mark, in which no
/// other can stand.
fn can_be_late(post: &[u8]) -> Result<(), CodecError> {
    if post.first() == Some(&MARKED) { Ok(()) } else { can_be_marked(post) }
}

/// Whether the record that starts with these bytes posts a message, which a mark can go on. Asked before it is decoded, so
/// a record cannot nest.
fn can_be_marked(post: &[u8]) -> Result<(), CodecError> {
    match post.first() {
        Some(&(4 | POST_FILES | REPLY | QUOTE)) => Ok(()),
        Some(&other) => Err(CodecError::BadKind(other)),
        None => Err(CodecError::Truncated),
    }
}
/// The tags of `Op::ServiceReads` and `Op::ServiceReply` (task T622a).
const SERVICE_READS: u8 = 50;
const SERVICE_REPLY: u8 = 51;
/// The tag of `Op::ImportDetails` (task T350g).
const IMPORT_DETAILS: u8 = 52;

fn encode_guest(out: &mut Vec<u8>, record: &crate::guests::GuestOp) -> Result<(), CodecError> {
    use crate::guests::GuestOp;
    use crewcraft_proto::guest::GuestDecision;
    out.push(GUEST);
    match record {
        GuestOp::Create { meeting, owner, draft, code, now_ms } => {
            out.push(1);
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, owner)?;
            encode_str(out, &draft.room)?;
            out.extend_from_slice(&draft.start_ms.to_be_bytes());
            out.extend_from_slice(&draft.duration.to_be_bytes());
            encode_str(out, &draft.title)?;
            encode_str(out, &draft.agenda)?;
            encode_str(out, &draft.host_name)?;
            out.extend_from_slice(&draft.expires_ms.to_be_bytes());
            out.extend_from_slice(&[u8::from(draft.lobby), u8::from(draft.confirm_direct)]);
            out.extend_from_slice(code);
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        GuestOp::Lobby { meeting, actor, revision, lobby, now_ms } => {
            out.push(2);
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&revision.to_be_bytes());
            out.push(u8::from(*lobby));
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        GuestOp::Knock { meeting, guest, name, digest, now_ms } => {
            out.push(3);
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&guest.to_be_bytes());
            encode_str(out, name)?;
            out.extend_from_slice(digest);
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        GuestOp::Decide { meeting, guest, actor, revision, decision, now_ms } => {
            out.push(4);
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&guest.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&revision.to_be_bytes());
            out.push(match decision {
                GuestDecision::Admit => 1,
                GuestDecision::Decline => 2,
                GuestDecision::Remove => 3,
            });
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        GuestOp::Close { meeting, actor, revision, now_ms, cancel } => {
            out.push(5);
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&revision.to_be_bytes());
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.push(u8::from(*cancel));
        }
        GuestOp::Bind { meeting, call, actor, now_ms } => {
            out.push(6);
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
        GuestOp::Leave { meeting, guest, now_ms } => {
            out.push(7);
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&guest.to_be_bytes());
            out.extend_from_slice(&now_ms.to_be_bytes());
        }
    }
    Ok(())
}

fn guest_bool(bytes: &[u8], pos: &mut usize) -> Result<bool, CodecError> {
    match decode_array::<1>(bytes, pos)? {
        [0] => Ok(false),
        [1] => Ok(true),
        [other] => Err(CodecError::BadKind(other)),
    }
}

fn decode_guest(bytes: &[u8], pos: &mut usize) -> Result<crate::guests::GuestOp, CodecError> {
    use crate::guests::GuestOp;
    use crewcraft_proto::guest::{GuestDecision, GuestMeetingDraft};
    let [kind] = decode_array::<1>(bytes, pos)?;
    if !(1..=7).contains(&kind) {
        return Err(CodecError::BadKind(kind));
    }
    let meeting = decode_u64(bytes, pos)?;
    Ok(match kind {
        1 => {
            let owner = decode_str(bytes, pos)?;
            let room = decode_str(bytes, pos)?;
            let start_ms = decode_u64(bytes, pos)?;
            let duration = u16::from_be_bytes(decode_array::<2>(bytes, pos)?);
            let title = decode_str(bytes, pos)?;
            let agenda = decode_str(bytes, pos)?;
            let host_name = decode_str(bytes, pos)?;
            let expires_ms = decode_u64(bytes, pos)?;
            let lobby = guest_bool(bytes, pos)?;
            let confirm_direct = guest_bool(bytes, pos)?;
            let code = decode_array::<32>(bytes, pos)?;
            let now_ms = decode_u64(bytes, pos)?;
            GuestOp::Create {
                meeting,
                owner,
                draft: GuestMeetingDraft { room, start_ms, duration, title, agenda, host_name, expires_ms, lobby, confirm_direct },
                code,
                now_ms,
            }
        }
        2 => {
            let actor = decode_str(bytes, pos)?;
            let revision = decode_u64(bytes, pos)?;
            let lobby = guest_bool(bytes, pos)?;
            let now_ms = decode_u64(bytes, pos)?;
            GuestOp::Lobby { meeting, actor, revision, lobby, now_ms }
        }
        3 => {
            let guest = decode_u64(bytes, pos)?;
            let name = decode_str(bytes, pos)?;
            let digest = decode_array::<32>(bytes, pos)?;
            let now_ms = decode_u64(bytes, pos)?;
            GuestOp::Knock { meeting, guest, name, digest, now_ms }
        }
        4 => {
            let guest = decode_u64(bytes, pos)?;
            let actor = decode_str(bytes, pos)?;
            let revision = decode_u64(bytes, pos)?;
            let decision = match decode_array::<1>(bytes, pos)? {
                [1] => GuestDecision::Admit,
                [2] => GuestDecision::Decline,
                [3] => GuestDecision::Remove,
                [other] => return Err(CodecError::BadKind(other)),
            };
            let now_ms = decode_u64(bytes, pos)?;
            GuestOp::Decide { meeting, guest, actor, revision, decision, now_ms }
        }
        5 => {
            let actor = decode_str(bytes, pos)?;
            let revision = decode_u64(bytes, pos)?;
            let now_ms = decode_u64(bytes, pos)?;
            let cancel = guest_bool(bytes, pos)?;
            GuestOp::Close { meeting, actor, revision, now_ms, cancel }
        }
        6 => {
            let call = decode_u64(bytes, pos)?;
            let actor = decode_str(bytes, pos)?;
            let now_ms = decode_u64(bytes, pos)?;
            GuestOp::Bind { meeting, call, actor, now_ms }
        }
        _ => GuestOp::Leave { meeting, guest: decode_u64(bytes, pos)?, now_ms: decode_u64(bytes, pos)? },
    })
}

fn encode_meeting(out: &mut Vec<u8>, record: &MeetingOp) -> Result<(), CodecError> {
    out.push(MEETING);
    match record {
        MeetingOp::Scheduled { slug, meeting, actor, now_ms, start_ms, duration, title, agenda } => {
            out.push(1);
            encode_str(out, slug)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.extend_from_slice(&start_ms.to_be_bytes());
            out.extend_from_slice(&duration.to_be_bytes());
            encode_str(out, title)?;
            encode_str(out, agenda)?;
        }
        MeetingOp::Edited { slug, meeting, actor, now_ms, version, start_ms, duration, title, agenda } => {
            out.push(2);
            encode_str(out, slug)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.extend_from_slice(&version.to_be_bytes());
            out.extend_from_slice(&start_ms.to_be_bytes());
            out.extend_from_slice(&duration.to_be_bytes());
            encode_str(out, title)?;
            encode_str(out, agenda)?;
        }
        MeetingOp::Cancelled { slug, meeting, actor, now_ms, version } => {
            out.push(3);
            encode_str(out, slug)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.extend_from_slice(&version.to_be_bytes());
        }
        MeetingOp::Call { slug, meeting, call } => {
            out.push(4);
            encode_str(out, slug)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            out.extend_from_slice(&call.to_be_bytes());
        }
        MeetingOp::Notes { slug, meeting, actor, now_ms, version, text } => {
            out.push(5);
            encode_str(out, slug)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            out.extend_from_slice(&version.to_be_bytes());
            encode_str(out, text)?;
        }
        MeetingOp::Roles { slug, meeting, actor, now_ms, only, presenters } => {
            out.push(6);
            encode_str(out, slug)?;
            out.extend_from_slice(&meeting.to_be_bytes());
            encode_str(out, actor)?;
            out.extend_from_slice(&now_ms.to_be_bytes());
            encode_roles(out, *only, presenters)?;
        }
        MeetingOp::SeriesMade { slug, meeting, actor, now_ms, every, about, starts } => {
            encode_series_head(out, 7, (slug, *meeting, actor, *now_ms))?;
            out.push(every.code());
            encode_about(out, about)?;
            encode_numbers(out, starts.iter().map(|start_ms| [*start_ms]))?;
        }
        MeetingOp::SeriesChanged { slug, meeting, actor, now_ms, about, meetings } => {
            encode_series_head(out, 8, (slug, *meeting, actor, *now_ms))?;
            encode_about(out, about)?;
            encode_numbers(out, meetings.iter().map(|(meeting, start_ms)| [*meeting, *start_ms]))?;
        }
        MeetingOp::SeriesCancelled { slug, meeting, actor, now_ms, meetings } => {
            encode_series_head(out, 9, (slug, *meeting, actor, *now_ms))?;
            encode_numbers(out, meetings.iter().map(|meeting| [*meeting]))?;
        }
        MeetingOp::Answered { slug, meeting, actor, now_ms, answer, meetings } => {
            encode_series_head(out, 10, (slug, *meeting, actor, *now_ms))?;
            out.push(answer.map_or(0, Answer::code));
            encode_numbers(out, meetings.iter().map(|meeting| [*meeting]))?;
        }
        MeetingOp::SeriesPlanned { slug, meeting, actor, now_ms, every, about, meetings, cancelled, starts } => {
            encode_series_head(out, 11, (slug, *meeting, actor, *now_ms))?;
            out.push(every.code());
            encode_about(out, about)?;
            encode_numbers(out, meetings.iter().map(|(meeting, start_ms)| [*meeting, *start_ms]))?;
            encode_numbers(out, cancelled.iter().map(|meeting| [*meeting]))?;
            encode_numbers(out, starts.iter().map(|start_ms| [*start_ms]))?;
        }
        MeetingOp::Proposed { slug, meeting, actor, now_ms, start_ms } => {
            encode_series_head(out, 12, (slug, *meeting, actor, *now_ms))?;
            out.extend_from_slice(&start_ms.to_be_bytes());
        }
        MeetingOp::Venue { slug, meeting, actor, now_ms, venue, how, meetings } => {
            encode_series_head(out, 13, (slug, *meeting, actor, *now_ms))?;
            out.extend_from_slice(&venue.to_be_bytes());
            out.push(how.code());
            encode_numbers(out, meetings.iter().map(|meeting| [*meeting]))?;
        }
    }
    Ok(())
}

fn encode_series_head(out: &mut Vec<u8>, kind: u8, (slug, meeting, actor, now_ms): (&str, u64, &str, u64)) -> Result<(), CodecError> {
    out.push(kind);
    encode_str(out, slug)?;
    out.extend_from_slice(&meeting.to_be_bytes());
    encode_str(out, actor)?;
    out.extend_from_slice(&now_ms.to_be_bytes());
    Ok(())
}

/// `u16 duration | str title | str agenda`.
fn encode_about(out: &mut Vec<u8>, about: &About) -> Result<(), CodecError> {
    out.extend_from_slice(&about.duration.to_be_bytes());
    encode_str(out, &about.title)?;
    encode_str(out, &about.agenda)
}

fn decode_about(bytes: &[u8], pos: &mut usize) -> Result<About, CodecError> {
    let duration = u16::from_be_bytes(decode_array::<2>(bytes, pos)?);
    Ok(About { duration, title: decode_str(bytes, pos)?, agenda: decode_str(bytes, pos)? })
}

/// `u32 count | count x N numbers`.
fn encode_numbers<const N: usize>(out: &mut Vec<u8>, all: impl ExactSizeIterator<Item = [u64; N]>) -> Result<(), CodecError> {
    out.extend_from_slice(&u32::try_from(all.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    all.flatten().for_each(|number| out.extend_from_slice(&number.to_be_bytes()));
    Ok(())
}

fn decode_numbers<T>(bytes: &[u8], pos: &mut usize, one: impl Fn(&[u8], &mut usize) -> Result<T, CodecError>) -> Result<Vec<T>, CodecError> {
    let count = u32::from_be_bytes(decode_array::<4>(bytes, pos)?);
    (0..count).map(|_| one(bytes, pos)).collect()
}

/// `u8 only | u32 count | count x str`.
fn encode_roles(out: &mut Vec<u8>, only: u8, presenters: &[String]) -> Result<(), CodecError> {
    out.push(only);
    out.extend_from_slice(&u32::try_from(presenters.len()).map_err(|_| CodecError::FieldLength)?.to_be_bytes());
    presenters.iter().try_for_each(|person| encode_str(out, person))
}

fn decode_roles(bytes: &[u8], pos: &mut usize) -> Result<(u8, Vec<String>), CodecError> {
    let [only] = decode_array::<1>(bytes, pos)?;
    let count = u32::from_be_bytes(decode_array::<4>(bytes, pos)?);
    Ok((only, (0..count).map(|_| decode_str(bytes, pos)).collect::<Result<_, _>>()?))
}

fn decode_meeting(bytes: &[u8], pos: &mut usize) -> Result<MeetingOp, CodecError> {
    let [kind] = decode_array::<1>(bytes, pos)?;
    if !(1..=13).contains(&kind) {
        return Err(CodecError::BadKind(kind));
    }
    let slug = decode_str(bytes, pos)?;
    let meeting = decode_u64(bytes, pos)?;
    if kind == 4 {
        let call = decode_u64(bytes, pos)?;
        return Ok(MeetingOp::Call { slug, meeting, call });
    }
    let actor = decode_str(bytes, pos)?;
    let now_ms = decode_u64(bytes, pos)?;
    if kind == 6 {
        let (only, presenters) = decode_roles(bytes, pos)?;
        return Ok(MeetingOp::Roles { slug, meeting, actor, now_ms, only, presenters });
    }
    match kind {
        7 => {
            let [every] = decode_array::<1>(bytes, pos)?;
            let (every, about) = (Every::from_code(every)?, decode_about(bytes, pos)?);
            return Ok(MeetingOp::SeriesMade { slug, meeting, actor, now_ms, every, about, starts: decode_numbers(bytes, pos, decode_u64)? });
        }
        8 => {
            let about = decode_about(bytes, pos)?;
            let meetings = decode_numbers(bytes, pos, |bytes, pos| Ok((decode_u64(bytes, pos)?, decode_u64(bytes, pos)?)))?;
            return Ok(MeetingOp::SeriesChanged { slug, meeting, actor, now_ms, about, meetings });
        }
        9 => return Ok(MeetingOp::SeriesCancelled { slug, meeting, actor, now_ms, meetings: decode_numbers(bytes, pos, decode_u64)? }),
        10 => {
            let [answer] = decode_array::<1>(bytes, pos)?;
            let answer = Answer::from_code(answer)?;
            return Ok(MeetingOp::Answered { slug, meeting, actor, now_ms, answer, meetings: decode_numbers(bytes, pos, decode_u64)? });
        }
        11 => {
            let [every] = decode_array::<1>(bytes, pos)?;
            let (every, about) = (Every::from_code(every)?, decode_about(bytes, pos)?);
            let meetings = decode_numbers(bytes, pos, |bytes, pos| Ok((decode_u64(bytes, pos)?, decode_u64(bytes, pos)?)))?;
            let (cancelled, starts) = (decode_numbers(bytes, pos, decode_u64)?, decode_numbers(bytes, pos, decode_u64)?);
            return Ok(MeetingOp::SeriesPlanned { slug, meeting, actor, now_ms, every, about, meetings, cancelled, starts });
        }
        12 => return Ok(MeetingOp::Proposed { slug, meeting, actor, now_ms, start_ms: decode_u64(bytes, pos)? }),
        13 => {
            let venue = u32::from_be_bytes(decode_array::<4>(bytes, pos)?);
            let [how] = decode_array::<1>(bytes, pos)?;
            let how = crate::venues::Booked::from_code(how).ok_or(CodecError::BadKind(how))?;
            return Ok(MeetingOp::Venue { slug, meeting, actor, now_ms, venue, how, meetings: decode_numbers(bytes, pos, decode_u64)? });
        }
        _ => {}
    }
    let version = if kind == 1 { 1 } else { decode_u64(bytes, pos)? };
    if kind == 3 {
        return Ok(MeetingOp::Cancelled { slug, meeting, actor, now_ms, version });
    }
    if kind == 5 {
        return Ok(MeetingOp::Notes { slug, meeting, actor, now_ms, version, text: decode_str(bytes, pos)? });
    }
    let start_ms = decode_u64(bytes, pos)?;
    let duration = u16::from_be_bytes(decode_array::<2>(bytes, pos)?);
    let title = decode_str(bytes, pos)?;
    let agenda = decode_str(bytes, pos)?;
    Ok(if kind == 1 {
        MeetingOp::Scheduled { slug, meeting, actor, now_ms, start_ms, duration, title, agenda }
    } else {
        MeetingOp::Edited { slug, meeting, actor, now_ms, version, start_ms, duration, title, agenda }
    })
}

fn decode_array<const N: usize>(bytes: &[u8], pos: &mut usize) -> Result<[u8; N], CodecError> {
    let end = pos.checked_add(N).ok_or(CodecError::Truncated)?;
    let array: [u8; N] = bytes.get(*pos..end).ok_or(CodecError::Truncated)?.try_into().map_err(|_| CodecError::Truncated)?;
    *pos = end;
    Ok(array)
}

fn encode_str(out: &mut Vec<u8>, s: &str) -> Result<(), CodecError> {
    let bytes = s.as_bytes();
    if bytes.len() > MAX_STR {
        return Err(CodecError::FieldLength);
    }
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn decode_str(bytes: &[u8], pos: &mut usize) -> Result<String, CodecError> {
    if *pos + 4 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let len = u32::from_be_bytes([bytes[*pos], bytes[*pos + 1], bytes[*pos + 2], bytes[*pos + 3]]) as usize;
    *pos += 4;
    if len > MAX_STR {
        return Err(CodecError::FieldLength);
    }
    if *pos + len > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let s = match std::str::from_utf8(&bytes[*pos..*pos + len]) {
        Ok(s) => s.to_owned(),
        Err(_) => return Err(CodecError::BadUtf8),
    };
    *pos += len;
    Ok(s)
}

fn decode_u64(bytes: &[u8], pos: &mut usize) -> Result<u64, CodecError> {
    if *pos + 8 > bytes.len() {
        return Err(CodecError::Truncated);
    }
    let val = u64::from_be_bytes([
        bytes[*pos],
        bytes[*pos + 1],
        bytes[*pos + 2],
        bytes[*pos + 3],
        bytes[*pos + 4],
        bytes[*pos + 5],
        bytes[*pos + 6],
        bytes[*pos + 7],
    ]);
    *pos += 8;
    Ok(val)
}

#[cfg(test)]
mod guest_tests {
    use super::*;
    use crate::guests::GuestOp;

    #[test]
    fn old_guest_binding_bytes_still_decode_and_leave_has_its_own_kind() -> Result<(), CodecError> {
        let actor = b"host@example.org";
        let mut old = vec![42, 6];
        old.extend_from_slice(&1_u64.to_be_bytes());
        old.extend_from_slice(&2_u64.to_be_bytes());
        old.extend_from_slice(&16_u32.to_be_bytes());
        old.extend_from_slice(actor);
        old.extend_from_slice(&3_u64.to_be_bytes());
        let bind = Op::Guest(GuestOp::Bind { meeting: 1, call: 2, actor: "host@example.org".into(), now_ms: 3 });
        assert_eq!(decode_op(&old)?, bind);
        assert_eq!(encode_op(&bind)?, old);

        let leave = Op::Guest(GuestOp::Leave { meeting: 1, guest: 2, now_ms: 3 });
        let mut bytes = encode_op(&leave)?;
        assert!(bytes.starts_with(&[42, 7]));
        assert_eq!(decode_op(&bytes)?, leave);
        for end in 0..bytes.len() {
            assert!(decode_op(&bytes[..end]).is_err());
        }
        bytes.push(0);
        assert_eq!(decode_op(&bytes), Err(CodecError::TrailingBytes));
        assert_eq!(decode_op(&[42, 8]), Err(CodecError::BadKind(8)));
        Ok(())
    }
}

#[cfg(test)]
mod continuation_tests {
    use super::*;

    #[test]
    fn continuation_records_round_trip_and_refuse_partial_bytes_and_unknown_kinds() -> Result<(), CodecError> {
        let records = [
            Op::ArchiveDirect { slug: "ana-and-bo".into() },
            Op::Continue {
                archive: "old-team".into(),
                actor: "ana@example.org".into(),
                direct: false,
                people: vec!["ana@example.org".into(), "bo@example.org".into()],
                now_ms: 7,
            },
        ];
        for op in records {
            let bytes = encode_op(&op)?;
            assert_eq!(decode_op(&bytes)?, op);
            for end in 0..bytes.len() {
                assert!(decode_op(&bytes[..end]).is_err());
            }
            let mut unknown = bytes.clone();
            unknown[1] = 9;
            assert_eq!(decode_op(&unknown), Err(CodecError::BadKind(9)));
            let mut trailing = bytes;
            trailing.push(0);
            assert_eq!(decode_op(&trailing), Err(CodecError::TrailingBytes));
        }
        Ok(())
    }
}

#[cfg(test)]
mod read_state_tests {
    use super::*;

    #[test]
    fn private_activity_seen_records_refuse_truncation_and_trailing_bytes() -> Result<(), CodecError> {
        let op = Op::MarkActivitySeen { user: "reader@example.org".into(), through: 18 };
        let bytes = encode_op(&op)?;
        assert_eq!(decode_op(&bytes)?, op);
        for end in 0..bytes.len() {
            assert!(decode_op(&bytes[..end]).is_err());
        }
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(decode_op(&trailing), Err(CodecError::TrailingBytes));
        Ok(())
    }

    #[test]
    fn resolved_unread_records_refuse_truncated_and_trailing_bytes() -> Result<(), CodecError> {
        let op = Op::MarkUnread { slug: "room".into(), user: "reader".into(), target: u64::MAX };
        let bytes = encode_op(&op)?;
        assert_eq!(bytes[0], 31);
        assert_eq!(decode_op(&bytes)?, op);
        for end in 0..bytes.len() {
            assert!(decode_op(&bytes[..end]).is_err());
        }
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(decode_op(&trailing), Err(CodecError::TrailingBytes));
        Ok(())
    }
}

#[cfg(test)]
mod room_settings_tests {
    use super::*;
    use crewcraft_proto::room_settings::RoomSetting;

    #[test]
    fn room_setting_records_refuse_unknown_settings_booleans_and_cut_or_extra_bytes() -> Result<(), CodecError> {
        for setting in [RoomSetting::Pinned, RoomSetting::Muted, RoomSetting::Hidden] {
            let op = Op::RoomSetting { slug: "room".into(), user: "reader".into(), setting, on: true };
            let bytes = encode_op(&op)?;
            assert_eq!(decode_op(&bytes)?, op);
            for end in 0..bytes.len() {
                assert!(decode_op(&bytes[..end]).is_err());
            }
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert_eq!(decode_op(&trailing), Err(CodecError::TrailingBytes));
            let mut bad = bytes;
            let last = bad.len() - 1;
            bad[last] = 2;
            assert_eq!(decode_op(&bad), Err(CodecError::BadKind(2)));
            bad[last] = 1;
            bad[last - 1] = 0;
            assert_eq!(decode_op(&bad), Err(CodecError::BadKind(0)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod new_room_tests {
    use super::*;

    fn suggestion() -> crewcraft_proto::suggestions::Suggest {
        crewcraft_proto::suggestions::Suggest {
            person: "ana@example.org".into(),
            room: "plans".into(),
            quoted: Some(3),
            key: "k".into(),
            text: "Yes, Friday".into(),
            note: "They asked twice".into(),
        }
    }

    #[test]
    fn records_of_new_rooms_round_trip_and_refuse_partial_and_trailing_bytes() -> Result<(), CodecError> {
        let people = vec!["bo@example.org".into(), "cy@example.org".into()];
        let group = Op::CreateGroup { owner: "ana@example.org".into(), name: "Plans".into(), people, now_ms: 7 };
        let team = Op::Team { owner: "ana@example.org".into(), name: "Crew".into(), people: vec!["bo@example.org".into()], now_ms: 7 };
        let like = Op::TeamLike {
            owner: "ana@example.org".into(),
            name: "Crew".into(),
            people: vec!["bo@example.org".into()],
            channels: vec![NewChannel { name: "General".into(), topic: "All of us".into(), posting: String::new() }],
            now_ms: 7,
        };
        let channel = Op::TeamChannel { team: "crew".into(), actor: "ana@example.org".into(), name: "Site".into(), now_ms: 7 };
        let private = Op::PrivateChannel { team: "crew".into(), actor: "ana@example.org".into(), name: "Pay".into(), now_ms: 7 };
        let shared = Op::ShareChannel { room: "crew-site".into(), team: "office".into(), actor: "ana@example.org".into(), on: true, now_ms: 7 };
        let library = |change, file| Op::Library { room: "plans".into(), actor: "ana@example.org".into(), now_ms: 7, change, file };
        let put = library(crewcraft_proto::library::Change::NewVersion { entry: 3, seen: 1, file: [1; 16] }, Some([2; 16]));
        let deleted = library(crewcraft_proto::library::Change::Delete { entry: 3 }, None);
        let dropped = Op::LibraryDrop { room: "plans".into(), entry: 3 };
        let link = |what| Op::LibraryShare { room: "plans".into(), actor: "ana@example.org".into(), now_ms: 7, share: [4; 16], what };
        let linked = link(Sharing::Make { entry: 3, may_save: true, days: 9 });
        let saved = link(Sharing::Save { seen: 1, source: [1; 16], file: [2; 16] });
        let (opened, ended) = (link(Sharing::Open), link(Sharing::End));
        let hours = crewcraft_proto::work_hours::Hours { days: 3, from: 480, to: 1020, offset: -90 };
        let works = |hours| Op::WorkHours { user: "ana@example.org".into(), hours };
        let mut details = crewcraft_proto::directory::Details::default();
        details.set(crewcraft_proto::directory::Field::Title, "Dispatcher");
        let card = |by_operator| Op::Card { person: "ana@example.org".into(), by_operator, details: details.clone() };
        let sticker = |kept: bool| Op::Sticker {
            file: [3; 16],
            actor: "ana@example.org".into(),
            now_ms: 7,
            kept: kept.then(|| crate::stickers::Kept {
                by: "ana@example.org".into(),
                name: "Party".into(),
                kind: crewcraft_proto::stickers::Kind::Gif,
                sha256: [7; 32],
                size: 9,
                width: 8,
                height: 6,
            }),
        };
        let venue = |kept: bool| Op::Venue {
            venue: 4,
            actor: "ana@example.org".into(),
            now_ms: 7,
            kept: kept.then(|| crate::venues::Kept { name: "North room".into(), seats: 8 }),
        };
        let tab = |change| Op::Tab { slug: "plans".into(), actor: "ana@example.org".into(), now_ms: 7, change };
        let suggested = Op::Suggest { number: 4, by: "service:helper".into(), suggest: suggestion(), now_ms: 7 };
        let named = Op::TeamName { team: "crew".into(), actor: "ana@example.org".into(), name: "Field crew".into(), now_ms: 7 };
        let direct = Op::Direct { actor: "bo@example.org".into(), person: "ana@example.org".into(), now_ms: 7 };
        let service_post =
            Op::ServicePost { slug: "invoices".into(), author: "service:billing".into(), key: "inv-1".into(), text: "Invoice 1".into(), now_ms: 9 };
        let notice_room = Op::NoticeRoom { service: "service:billing".into(), person: "ana@example.org".into(), name: "Notices".into() };
        let quote = Op::Quote {
            slug: "plans".into(),
            author: "bo@example.org".into(),
            quoted: 3,
            text: "yes".into(),
            now_ms: 7,
            files: vec![[1; 16], [2; 16]],
        };
        let service_reads =
            Op::ServiceReads { slug: "hours".into(), owner: "ana@example.org".into(), service: "service:billing".into(), on: true, now_ms: 9 };
        let service_reply = Op::ServiceReply {
            slug: "hours".into(),
            author: "service:billing".into(),
            key: "bill-1".into(),
            quoted: 3,
            text: "Billed".into(),
            now_ms: 9,
        };
        let service_files = Op::ServicePostFiles {
            slug: "invoices".into(),
            author: "service:billing".into(),
            key: "inv-2".into(),
            text: "Invoice 2".into(),
            now_ms: 9,
            files: vec![[1; 16], [2; 16]],
        };
        let linked_room = Op::LinkedRoom {
            service: "service:tickets".into(),
            record: "ticket-118".into(),
            name: "Ticket 118".into(),
            people: vec!["ana@example.org".into(), "bo@example.org".into()],
            now_ms: 9,
        };
        let drop_file = Op::DropFile { file: [7; 16] };
        let keep = Op::Keep { room: "hours".into(), period: Some(Period::Days(30)), now_ms: 9 };
        let hold = Op::Hold { case: "2026-7".into(), what: Some(Held::Person("ana@example.org".into())), now_ms: 9 };
        let old = Op::Old { slug: "hours".into(), messages: vec![2, 5], told: 1 };
        let report = crewcraft_proto::call_report::CallReport {
            reached: crewcraft_proto::call_report::Reached::Connected,
            waited_ms: 700,
            connected_s: 60,
            poor_s: 5,
            cuts: 1,
            microphone: crewcraft_proto::call_report::Worked::Denied,
            speaker: crewcraft_proto::call_report::Worked::Yes,
        };
        for op in [
            Op::CallReport { day: 20_000, report },
            Op::Rule { doing: Doing::CreateRooms, who: Who::Only(vec!["leads".into()]) },
            keep,
            hold,
            old,
            group,
            team,
            like,
            channel,
            private,
            shared,
            put,
            deleted,
            dropped,
            linked,
            saved,
            opened,
            ended,
            named,
            direct,
            drop_file,
            service_post,
            notice_room,
            linked_room,
            quote,
            service_reads,
            service_reply,
            service_files,
            suggested,
            works(Some(hours)),
            works(None),
            card(true),
            card(false),
            sticker(true),
            venue(true),
            venue(false),
            tab(crewcraft_proto::tabs::TabAsk::Save { tab: 3, version: 8, text: "Hinge".into() }),
            sticker(false),
            Op::Picture { person: "ana@example.org".into(), sha256: Some([7; 32]) },
            Op::Picture { person: "ana@example.org".into(), sha256: None },
        ] {
            let mut bytes = encode_op(&op)?;
            assert_eq!(decode_op(&bytes)?, op);
            assert!((0..bytes.len()).all(|end| decode_op(&bytes[..end]).is_err()));
            bytes.push(0);
            assert_eq!(decode_op(&bytes), Err(CodecError::TrailingBytes));
        }
        Ok(())
    }
}
