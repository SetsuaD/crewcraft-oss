//! What a CrewCraft client shows and what it asks the connection to do, with no drawing and no I/O.
//!
//! Owns: the room list (`room_list`, T300), the composer's drafts (`composer`, T301) and the feed rows a conversation
//! is drawn from (`feed`, T302), plus the contract types below. Called by: the desktop client (egui), and later the
//! web client and the phone shells. Calls: `crewcraft-client-core` for `room_view::Shown`.
//!
//! The UI thread owns these values. It hands each `Command` to the connection worker, which owns the chat session,
//! and gets back room snapshots (`Vec<Shown>`) and unread counts. Nothing here blocks, draws or touches the network,
//! so all of it is tested without a window.

pub mod administration;
pub mod composer;
pub mod feed;
pub mod guest;
pub mod library;
pub mod notes;
pub mod pictures;
pub mod room_list;
pub mod stickers;
pub mod tabs;

pub use crewcraft_client_core::reaction::Reaction;
pub use pictures::{
    CallPicture, CallPicturesState, CallStage, PictureImage, PictureOf, ScreenChoice, ScreenSource, ScreensOffered, StageOfCall, StagePicture,
};

/// Longest message the composer submits, in characters (`char`s) after trimming. It matches the server's limit
/// (`crewcraft_server_core::room_service::MAX_TEXT_CHARS`), so a draft the composer accepts is never refused for length.
pub const MAX_DRAFT_CHARS: usize = 4000;

/// Whether the call this app is in has sound (task T451).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundLink {
    /// On the way to the media server, for the first time or again.
    Connecting,
    Connected,
    /// The server has no media server: its calls carry no sound.
    NotOffered,
    /// This app cannot use the device's microphone and speaker.
    NotHere,
}

/// Why a microphone, a speaker or a camera cannot be used (task T451).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceTrouble {
    NoSoundSystem,
    /// There is none, or it went away.
    Missing,
    /// The system does not let this app use it.
    Denied,
    /// The system is asking the person whether this app may use it.
    Asking,
    /// The chosen one, of this name, cannot be used, so the system's is (task T452).
    Instead(String),
    Other(String),
}

/// A microphone, speaker or camera (task T462), as the system knows it and as it is called for people (task T452).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundDevice {
    pub id: String,
    pub name: String,
}

/// The microphones, speakers and cameras there are (tasks T452 and T462).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoundDevices {
    pub microphones: Vec<SoundDevice>,
    pub speakers: Vec<SoundDevice>,
    pub cameras: Vec<SoundDevice>,
}

/// The microphone, speaker and camera a person chose for calls on this computer; `None` is the system's own (tasks T452
/// and T462). And whether a call may ring there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceChoice {
    pub microphone: Option<SoundDevice>,
    pub speaker: Option<SoundDevice>,
    pub camera: Option<SoundDevice>,
    /// A call that rings makes no sound here (task T476).
    pub no_tone: bool,
    /// Neither a call that rings nor a notification makes a sound here (task T490). A call the person is in is heard.
    pub silent: bool,
}

/// What is wrong with a call's connection though there is one (task T581).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoorConnection {
    /// Not all this person says reaches the media server, and the others.
    pub said: bool,
    /// Not all the others say is here in time.
    pub heard: bool,
    /// What is said arrives so late that people talk over each other.
    pub late: bool,
}

/// How the call this app is in sounds (task T451).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSoundState {
    pub link: SoundLink,
    pub muted: bool,
    /// Why nobody can hear this person, and why this person can hear nobody.
    pub microphone: Option<DeviceTrouble>,
    pub speaker: Option<DeviceTrouble>,
    /// Who of the others is speaking.
    pub speaking: Vec<String>,
    pub poor: PoorConnection,
}

impl CallSoundState {
    /// A call that only has `link` to say.
    pub fn only(link: SoundLink) -> Self {
        Self { link, muted: false, microphone: None, speaker: None, speaking: Vec::new(), poor: PoorConnection::default() }
    }
}

/// What came of `Command::CallRing` (task T650).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RingOutcome {
    /// Their apps ring.
    Rings,
    /// They are not in the room of the call. It can go on in a new one.
    NotInRoom,
    /// The call goes on in the new room, and they are rung there.
    GoesOnIn(String),
    /// They rang, and the person did not join.
    NoAnswer,
    /// Nobody rings, and why.
    Not(String),
}

/// Something the UI asks the connection worker to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Fetch the room's current messages (a snapshot), for example when the room is opened.
    Sync { room: String },
    /// A deliberate room-open or Mark as read action. Background sync never clears another device's rewind (T344).
    Read { room: String },
    /// Load more of `room`'s messages from `range`, which it has not loaded: the oldest there, or the newest (T353).
    LoadOlder { room: String, range: crewcraft_client_core::room_view::Unloaded, oldest: bool },
    /// Load the message at `target` with those around it, if it is not loaded yet: a search result, a pin or a saved
    /// message being opened (T353).
    LoadAround { room: String, target: u64 },
    /// Mark unread from a message, or from the newest other author's message for target zero (T344).
    MarkUnread { room: String, target: u64 },
    /// Turn one of the person's own settings for a room (pin to top, mute, hide) on or off (T346).
    SetRoomSetting { room: String, setting: crewcraft_client_core::room_view::RoomSetting, on: bool },
    /// Change the person's own sections of their room list (task T447).
    EditSections { edit: crewcraft_client_core::sections::Edit },
    /// List the person's own devices (task T469).
    ListDevices,
    /// Sign out or remove devices of the person (task T469).
    EndDevice { end: crewcraft_client_core::devices::EndDevice },
    /// Make an invitation for another device of the person, with what their authenticator shows when that is asked (task T630).
    InviteDevice { code: Option<crewcraft_client_core::devices::AuthenticatorCode> },
    /// Read what a message said before it was edited, `target` being its cursor (task T479).
    ListVersions { room: String, target: u64 },
    /// The person uses the app: sent now and then while they do, so that others see them there (task T481).
    InUse,
    /// The end of this room's conversation is in front of the person, up to the message with this cursor; or of no room. What
    /// arrives there is read (task T484).
    Looking { at: Option<(String, u64)> },
    /// The conversations of these rooms are in windows of their own (task T634). They are kept as up to date as the open
    /// room's.
    Beside { rooms: Vec<String> },
    /// The person writes a message in the room, sent every few seconds while they do, so that others see it (task T483).
    Writing { room: String },
    /// Ask `poll` in `room` (task T488).
    PostPoll { room: String, poll: crewcraft_client_core::polls::NewPoll },
    /// Choose `choices` in the poll at `cursor`, and none of the others (task T488).
    Vote { room: String, cursor: u64, choices: u16 },
    /// End the poll at `cursor` (task T488).
    ClosePoll { room: String, cursor: u64 },
    /// Say with the polls of `room` who chose what in the one at `cursor`; `None`: in none (task T488).
    PollNames { room: String, cursor: Option<u64> },
    /// Hand `draft` to the server, which sends it at its time (task T487).
    SendLater { draft: crewcraft_client_core::later::Draft },
    /// Hand `draft` to the server, which sends it at its time and again at those of `repeat` (task T563).
    SendRepeatedly { draft: crewcraft_client_core::later::Draft, repeat: crewcraft_client_core::later::Repeat },
    /// Do this with a message that waits to be sent (task T487).
    Waiting { act: crewcraft_client_core::later::Act },
    /// Report the message at `target` to the moderators, with what the person writes about it (task T486).
    Report { room: String, target: u64, reason: String },
    /// Close the report of this number, or delete the message it is of (task T486). For a moderator.
    HandleReport { handle: crewcraft_client_core::reports::Handle, number: u64 },
    /// Show others what the person reads, and them what others did, or neither (task T485).
    SetReceipts { on: bool },
    /// Show others this from now on, for `minutes` or, with 0, until it is changed (task T481).
    SetStatus { choice: crewcraft_client_core::presence::Choice, text: String, minutes: u32 },
    /// The person is out of office then, or, with `None`, is not (task T513).
    SetAbsence { absence: Option<crewcraft_client_core::presence::Absence> },
    /// Say when the person works, or, with `None`, that they do not say (task T559).
    SetWorkHours { hours: Option<crewcraft_client_core::work_hours::Hours> },
    /// Find people, read a person's card, or give the person's own details (task T560).
    Directory(crewcraft_client_core::directory::DirectoryAsk),
    /// Read the profile picture of `person` (task T561).
    ShowPicture { person: String },
    /// Make this image file the person's own profile picture, or take it away (task T561).
    SetPicture { path: Option<std::path::PathBuf> },
    /// Read this theme file, to try it before the server gets it (task T654).
    ReadTheme { path: std::path::PathBuf },
    /// Make a logo for the server of this image file (task T655).
    ReadLogo { path: std::path::PathBuf },
    /// One page of a search over all messages (task T492).
    Find(crewcraft_client_core::find::Ask),
    /// One page of the files in all rooms (task T493).
    FindFiles(crewcraft_client_core::file_pages::Ask),
    /// Show, read or change a room's library (task T542).
    Library(library::Ask),
    /// List or change the server's stickers (task T641).
    Stickers(stickers::Ask),
    /// Change the tabs of a room, or read or write the notes of one (task T645).
    Tabs(tabs::Ask),
    /// The server's rooms, or what is written in one, for a moderator (task T495).
    LookInto(crewcraft_client_core::look_into::Ask),
    /// Look after the people of the server, as an administrator (task T572).
    Administer(crewcraft_client_core::administration::AdminAct),
    /// List the calls the person had or missed, or only the missed ones, that started before call `before` (0: the newest;
    /// task T480).
    ListCalls { missed: bool, before: u64 },
    /// Post `text` to `room`. `text` is already trimmed and within `MAX_DRAFT_CHARS`.
    Post { room: String, text: String },
    /// Replace the text of one of the person's own messages, `target` being its cursor (task T316). `text` is trimmed
    /// and within `MAX_DRAFT_CHARS`, as for `Post`.
    Edit { room: String, target: u64, text: String },
    /// Delete one of the person's own messages, `target` being its cursor (task T316).
    Delete { room: String, target: u64 },
    /// Find messages in every room the person is in (task T320c). `query` is trimmed, 1 to 200 bytes.
    Search { query: String },
    /// Reply to the message at `parent` in `room`, in its thread (task T340b). `text` is trimmed and within
    /// `MAX_DRAFT_CHARS`.
    Reply { room: String, parent: u64, text: String },
    /// Post `text` (may be empty with files) and `files` in `room`, quoting the message at `quoted` there (task T342b).
    /// `text` is trimmed and within `MAX_DRAFT_CHARS`.
    Quote { room: String, quoted: u64, text: String, files: Vec<[u8; 16]> },
    /// Do what `post` says (a `Post`, `PostFiles` or `Quote`), with the message marked important or urgent (task T441).
    Marked { importance: crewcraft_client_core::room_view::Importance, post: Box<Command> },
    /// Forward the message at `cursor` in the room `from` to the room `to`, with its files (task T440).
    Forward { from: String, cursor: u64, to: String },
    /// List the files in the person's rooms (task T331b).
    ListFiles,
    /// Fetch an image file's bytes to show it: under its message (task T333), which is asked for up to `MAX_PREVIEW_BYTES`, or
    /// as large as the window (task T644); at most `MAX_VIEW_BYTES`.
    Preview { file: [u8; 16], size: u64 },
    /// Give up the `Transfer` with this `id` (task T528).
    StopTransfer { transfer: u64 },
    /// Start a call in `room` (with video or not), or join its open one (task T360a2).
    CallStart { room: String, video: bool },
    /// Join the open call `call` of `room` (task T360a2).
    CallJoin { room: String, call: u64 },
    /// Leave call `call` of `room` (task T360a2).
    CallLeave { room: String, call: u64 },
    /// Put the call this app is in on hold (task T649), and join the call `then`, `(room, call)`, if there is one. `CallJoin`
    /// takes it up again.
    CallHold { then: Option<(String, u64)> },
    /// Ring `person` into the call this app is in (task T650). With `new_room`, for somebody who is not in its room, the call
    /// goes on in a new one: with them and everybody who is in the call, who are rung there. With `leave` the person leaves
    /// once `person` and somebody else are in it.
    CallRing { person: String, new_room: bool, leave: bool },
    /// Mute the microphone in the call this app is in, or unmute it (task T451).
    CallMute { on: bool },
    /// Turn the camera on or off in the call this app is in (task T458). It is off when a call begins.
    CallCamera { on: bool },
    /// Change to the camera on the other side of the phone (task T461). A computer's is chosen in its settings.
    CallOtherCamera,
    /// Share this screen or window with the call this app is in, or stop (task T460).
    CallScreen { share: Option<ScreenChoice> },
    /// Raise a hand, react and the like in the call this app is in (task T510).
    CallAct { act: crewcraft_client_core::call_acts::CallAct },
    /// Add (`on`) or take back `reaction` (see `crewcraft_proto::reaction`) on the message
    /// at `target` in `room` (task T341b).
    React { room: String, target: u64, reaction: Reaction, on: bool },
    /// Pin a message, or conditionally unpin this same message (T343).
    Pin { room: String, target: u64, on: bool },
    /// Add or remove a personal saved message (T343).
    SaveMessage { room: String, target: u64, on: bool },
    /// Fetch the person's saved messages in their current state (T343).
    ListSaved,
    /// Refresh Activity, or monitor only its counters after leaving the pane (T347).
    ListActivity { filter: crewcraft_client_core::client::ActivityFilter },
    /// Acknowledge only the Activity head the person actually saw; room read positions are independent (T347).
    MarkActivitySeen { through: u64 },
    /// Upload the file at `path` to `room`, to attach to the next post there (task T330e).
    Attach { room: String, path: std::path::PathBuf },
    /// Post `text` (may be empty) with `files`, uploads made with `Attach` (task T330e).
    PostFiles { room: String, text: String, files: Vec<[u8; 16]> },
    /// Continue the archive room `archive` as an active conversation (task T352); the window opens the room it
    /// continues in.
    Continue { archive: String },
    /// Find people with an account here to put in a new room (task T317). `query` is trimmed, 0 to 200 bytes.
    FindPeople { query: String },
    /// Make a group room named `name` with `people`, and open it (task T317).
    CreateRoom { name: String, people: Vec<String> },
    /// Make a team named `name` with `people`, answered as `CreateRoom` is, with its General room (task T534).
    CreateTeam { name: String, people: Vec<String> },
    /// The same, with channels like those the team `like`, by its short name, has (T556).
    CreateTeamLike { name: String, people: Vec<String>, like: String },
    /// Make a channel named `name` in `team`, answered as `CreateRoom` is (task T534). In a `private` one is only the person,
    /// who then adds others of the team (T536).
    AddChannel { team: String, name: String, private: bool },
    /// Let everyone in `team` into the channel `room` of another team, or no longer (task T539).
    ShareChannel { room: String, team: String, on: bool },
    /// Open the direct message with `person`, or, when it is empty, the person's own notes (task T318).
    OpenDirect { person: String },
    /// Say who is in `room`, and again whenever that changes, until another room or `None` is named: the Members pane
    /// shows that room, or is closed (task T319b).
    ShowMembers { room: Option<String> },
    /// Say once who is in `room`, to offer them while the person writes a mention (task T442).
    ListMentionable { room: String },
    /// Make one `change` to `person` in `room`, who had the role `seen` when the person chose it (task T319b). One's
    /// own address with `Remove` leaves the room.
    ChangeMember {
        room: String,
        person: String,
        change: crewcraft_client_core::client::MemberChange,
        seen: crewcraft_client_core::client::MemberRole,
    },
    /// Give `room` the name or the topic `text`; an empty topic removes it (task T319c).
    DescribeRoom { room: String, what: crewcraft_client_core::client::Detail, text: String },
    /// Show the calendar's week `weeks` after this one (negative: before it), and keep it current after each
    /// change (task T370b).
    ListMeetings { weeks: i64 },
    /// Schedule a meeting in `room` (`meeting` and `version` 0) or save an edit of meeting `meeting` last seen at
    /// `version` (task T370b). `start_ms` is UTC; `duration` in minutes. A conflict is reported, never resent.
    SaveMeeting { room: String, meeting: u64, version: u64, start_ms: u64, duration: u16, title: String, agenda: String },
    /// Cancel meeting `meeting` of `room`, last seen at `version` (task T370b).
    CancelMeeting { room: String, meeting: u64, version: u64 },
    /// Join meeting `meeting` of `room`: its room's call (task T370b).
    JoinMeeting { room: String, meeting: u64 },
    /// Schedule a meeting in `room` that starts now, then join it (task T370b).
    StartMeetingNow { room: String, title: String, duration: u16, agenda: String },
    /// Write a meeting as a calendar file, for a calendar of the person's own (task T532): to `to`, or, with `None`, to a new file
    /// in their Downloads folder. `place` is the room as they know it.
    MeetingFile { meeting: crewcraft_client_core::meeting::Meeting, place: String, to: Option<std::path::PathBuf> },
    /// The same for a meeting that repeats and those after it, as the server has them then, in one file (task T646).
    SeriesFile { meeting: crewcraft_client_core::meeting::Meeting, place: String, to: Option<std::path::PathBuf> },
    /// Read the notes of meeting `meeting`, and again when somebody changes them, until `CloseNotes` (task T558).
    Notes { meeting: u64 },
    /// Save `text` as the notes of meeting `meeting`, in the place of version `version`.
    SaveNotes { meeting: u64, version: u64, text: String },
    /// Stop reading them.
    CloseNotes,
    /// Tell who will do what in meeting `meeting` of `room`, after doing `act`, one about roles; `Look` only asks, and also who
    /// is in the room (task T566).
    MeetingRoles { room: String, meeting: u64, act: crewcraft_client_core::call_acts::CallAct },
    /// Make, look for, change or cancel meetings that repeat (task T569). `Between` goes with every `ListMeetings` by itself.
    Series { act: crewcraft_client_core::series::SeriesAct },
    /// Ask when the people of a room are taken, to find a time for a meeting.
    FreeTimes { ask: crewcraft_client_core::free_times::TimesAsk },
    /// Say whether the person comes to meetings, or ask who does.
    Answers { act: crewcraft_client_core::answers::AnswerAct },
    /// List or change the places to meet, or book one for meetings (task T648).
    Venues { ask: crewcraft_client_core::venues::VenueAsk },
    /// Tell who came to meeting `meeting` (task T557).
    Attendance { meeting: u64 },
    /// Write who came to the meeting called `title` as a file for a spreadsheet (task T557): to `to`, or, with `None`, to a new
    /// file in the person's Downloads folder.
    AttendanceFile { title: String, attendance: crewcraft_client_core::attendance::Attendance, to: Option<std::path::PathBuf> },
    /// Manage a guest meeting through the signed-in staff session (T370d).
    GuestLobby(guest::GuestCommand),
    /// Save file `file` (`size` bytes, named `name`) to `to`, or, with `None`, to a new file in the person's
    /// Downloads folder (task T330e).
    Save { file: [u8; 16], size: u64, name: String, to: Option<std::path::PathBuf> },
}

/// Why the composer did not submit. The draft is kept unchanged in every case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftError {
    /// Nothing but whitespace.
    Empty,
    /// Longer than `MAX_DRAFT_CHARS` after trimming.
    TooLong,
}

/// One row of a conversation feed, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedRow {
    /// A message from the server's timeline.
    Message {
        /// The cursor of the event that posted it (stable across edits; the key for edit and delete).
        cursor: u64,
        author: String,
        /// The message's sanitised HTML, unchanged from the timeline.
        html: String,
        edited: bool,
        /// Whether this row starts a new run of messages, so the author's name and picture are drawn above it: true
        /// unless the row directly above is a `Message` from the same author.
        first_of_group: bool,
    },
    /// The user's own message that the server has not acknowledged yet. `failed` when sending gave up.
    Pending { id: u64, body: String, failed: bool },
}

/// One entry of the room list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomRow {
    pub name: String,
    /// What to show: the other person in a direct message (T318), else the name.
    pub label: String,
    /// Messages from other people the user has not seen. Always 0 for the selected room.
    pub unread: u32,
    pub selected: bool,
}

/// Who reacted to one message (task T341b): each reaction, in order, with the people, sorted.
pub type MessageReactions = Vec<(Reaction, Vec<String>)>;

/// Who reacted to the messages of a room (task T341b), by cursor.
pub type RoomReactions = Vec<(u64, MessageReactions)>;

/// A file being sent to the server or saved from it (task T528).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub id: u64,
    pub name: String,
    /// Whether it is saved on this device; else it is sent.
    pub saving: bool,
    /// How much of it is through, in percent. None while it waits for its turn.
    pub percent: Option<u8>,
}

/// The largest image file shown as a preview (task T333): 8 MiB. Larger images stay file chips.
pub const MAX_PREVIEW_BYTES: u64 = 8 * 1024 * 1024;

/// The largest image file that is fetched to be looked at in full (task T644): 32 MiB, more than a phone's photo has.
pub const MAX_VIEW_BYTES: u64 = 32 * 1024 * 1024;
