//! The connection worker: the chat session on its own thread, so the window never waits on the network. Task T303.
//!
//! Owns: the thread, the one signed-in session, which rooms are followed and which is open, polling them, unread
//! counts, and finding the server again after the connection is lost. Called by the window: it sends sign-ins and
//! `crewcraft_ui_model::Command`s through `Worker`'s methods and reads `Event`s from the channel `Worker::start`
//! returns. Calls `server_endpoint` and `signed_in`.
//!
//! Every sign-in needs a fresh authenticator code, so the worker cannot sign in again by itself. What it can do is
//! resume (task T240): a sign-in returns a resume ticket, which the worker keeps (and hands to its `TicketKeeper` to
//! keep between runs), and which reopens the same session from this device without a code for up to 12 hours. After a
//! lost connection it reports `Failed`, retries the mutual TLS connection with exponential backoff and, holding a
//! ticket, resumes and reports `SignedIn` again; the window stays where it was. If that attempt breaks too, it tries again
//! with the same ticket (T526). Without a ticket, or when the server refuses it (`SessionEnded`), it reports `Disconnected`, then `Connected` once the server answers; the window then
//! asks for a new code and calls `sign_in`. Signing out asks the server to end the session and forgets the ticket.
//!
//! Live updates: the server answers requests and does not push between them, so the worker polls each followed room
//! every `WorkerConfig::poll_interval`.
//!
//! The person's rooms: right after a sign-in the worker asks the server which rooms the person is a member of
//! (`ListRooms`, task T233) and follows exactly those, so `Event::SignedIn` lists them and each gets an unread count.
//! A server too old to list rooms is still used: the worker then keeps the rooms it already followed.
//!
//! The device's certificate (task T242b): once signed in, the worker asks its `CertificateKeeper` every hour whether
//! the certificate is due for renewal. When it is, the worker asks the server for the next one, the keeper checks and
//! saves it, and the worker reopens its session on a new connection that presents it (the server stops accepting the
//! earlier one from that connection on). The window sees this as a short reconnection. A refusal changes nothing,
//! and the worker asks again a day later.
//!
//! Sign-in through an organization's identity provider (task T611h): `sign_in_external` runs `external_flow` on this
//! thread. The provider's page opens in the system browser (`Event::WaitingForBrowser`); the wait for it ends when the
//! browser comes back, on `cancel_sign_in`, at `external_flow::BROWSER_TIMEOUT`, or when the worker is dropped. The
//! session it opens is kept and resumed exactly like one from a password sign-in.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::answers::{AnswerAct, Answered};
use crewcraft_client_core::call_acts::{CallAct, CallNow};
use crewcraft_client_core::call_history::PastCall;
use crewcraft_client_core::call_roles;
use crewcraft_client_core::call_roles::MeetingRoles;
use crewcraft_client_core::devices::{AuthenticatorCode, EndDevice, OwnDevice};
use crewcraft_client_core::free_times::{Everybody, TimesAsk};
use crewcraft_client_core::guest::GuestReply;
use crewcraft_client_core::invitation::Person;
use crewcraft_client_core::presence::{Absence, Choice, Presence};
use crewcraft_client_core::room_view::{GapNotice, GuestLobbyState, Importance, Origin, PinnedMessage, QuoteLine, ReadState, Shown, Unloaded};
use crewcraft_client_core::sections::Section;
use crewcraft_client_core::series::{Occurrence, SeriesAct};
use crewcraft_client_core::timeline::Line;
use crewcraft_client_core::versions::EarlierVersion;
use crewcraft_desktop_ui::link_cards::LinkCard;
use crewcraft_desktop_ui::pasted::ColorImage;
use crewcraft_proto::activity::{ActivityFilter, ActivitySnapshot};
use crewcraft_proto::directory::{DirectoryAnswer, DirectoryAsk};
use crewcraft_proto::feedback::{Answer, Feedback, MAX_PICTURE};
use crewcraft_proto::find::Ask;
use crewcraft_proto::later::{Act, Draft, MAX_WAITING, Repeat, Waiting};
use crewcraft_proto::library_shares;
use crewcraft_proto::meeting_notes::Notes;
use crewcraft_proto::members::{Changes, MemberChange, MemberRole, Members};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::people_groups::Group;
use crewcraft_proto::pictures::{PictureAnswer, PictureAsk};
use crewcraft_proto::polls::{NewPoll, Polls};
use crewcraft_proto::receipts::Receipts;
use crewcraft_proto::reports::{Handle, Reports};
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::rules::Barred;
use crewcraft_proto::server_look::{LookAct, LookHash, ServerLook};
use crewcraft_proto::suggestions::Suggested;
use crewcraft_proto::teams::{ChannelKind, SharedChannel, Team, TeamAsk};
use crewcraft_proto::work_hours::{AllHours, Hours};
use crewcraft_ui_model::administration::{Administered, Invited, NotInvited};
use crewcraft_ui_model::guest::{GuestCommand, GuestMeetingChange, GuestUpdate};
use crewcraft_ui_model::library::{self, News, NotPut, Put};
use crewcraft_ui_model::stickers;
use crewcraft_ui_model::tabs;
use crewcraft_ui_model::{CallPicturesState, CallSoundState, Command, DeviceTrouble, RingOutcome, ScreensOffered, SoundLink, Transfer};
use rand_core::{OsRng, RngCore};
use rustls::client::ResolvesClientCert;

use crate::app_package::{Fetch, PackageNews, Place, Stop};
use crate::call_sound::{CallDesk, CallSound, Order, Report};
use crate::chat_session::{ChatError, ExternalStart};
use crate::connect::{Connection, interrupt};
use crate::external_flow::{BROWSER_TIMEOUT, ExternalServer, FlowError, run_unless};
use crate::file_manager::{FileManager, Folders};
use crate::lab_client::LabError;
use crate::library_tree::{self, Job};
use crate::link_previews::Links;
use crate::loopback::LoopbackError;
use crate::pictures::picture_at;
use crate::rule_commands::{E_NOT_BY_RULE, NOT_BY_RULE};
use crate::server_endpoint::ServerEndpoint;
use crate::signed_in::{
    Credentials, E_BAD_TEXT, E_CONFLICT, E_NO_SUCH_DEVICE, E_NOT_ALLOWED, FileOpError, MeetingSave, ResumeTicket, SignedInSession, valid_room,
};
use crate::transfers::{For, From, Outcome, OwnCopy, Transfers};
use crewcraft_proto::call_report::CallReport;
use crewcraft_proto::venues::{VenueAnswer, VenueAsk};

/// The most rooms one worker follows on a server that cannot say which rooms changed (task T354): each of them is
/// asked for in every poll. On a server that can, the worker follows every room the server lists
/// (`crewcraft_proto::request::MAX_ROOMS`).
pub const MAX_FOLLOWED: usize = 64;
/// The server is asked which rooms the person is in once in this many polls: every ten seconds (task T317).
const LIST_EVERY: u32 = 5;
const NOT_THERE: &str = "This server has no libraries.";
/// How often the server is told that the person is here, and asked who else is (task T481).
const HERE_EVERY: Duration = Duration::from_secs(20);
/// An app nobody used for this long does not ask who is writing in its open room (task T483), and what arrives there is not
/// read (T484).
const WATCHED_FOR: Duration = Duration::from_secs(60);
/// How often the app asks when people work (task T559).
const HOURS_EVERY: Duration = Duration::from_secs(60);
/// How often the worker asks who has which profile picture (task T561).
const PICTURES_EVERY: Duration = Duration::from_secs(60);
/// How often the notes on the screen are asked for again (task T558).
const NOTES_EVERY: Duration = Duration::from_secs(3);

/// Opens a URL (the provider's https sign-in page) in the system browser (task T611h): `loopback::open_browser`, or a
/// test's or a phone's own.
pub type Browser = Arc<dyn Fn(&str) -> io::Result<()> + Send + Sync>;

/// A room's open call and its call history lines by cursor (task T360a2).
type RoomCalls = (Option<crewcraft_client_core::room_view::OpenCall>, Vec<(u64, String)>);

/// How often a call heartbeat is sent (REQUIREMENTS 2.5).
pub const CALL_HEARTBEAT: Duration = Duration::from_secs(20);
/// How often the room of the call this app is in is read, when that is sooner than the poll (task T451).
const CALL_TURN: Duration = Duration::from_millis(500);
/// How long until a lost session with the media server is tried again: the first time, and at most.
const SOUND_RETRY: Duration = Duration::from_secs(1);
const SOUND_RETRY_MAX: Duration = Duration::from_secs(15);
/// The most reports of calls that wait for a connection; the oldest go first (task T580).
const MAX_CALL_REPORTS: usize = 20;
/// The most characters in the name of a room (`E_BAD_NAME`).
const ROOM_NAME_CHARS: usize = 64;

/// How often the worker polls, and how it backs off while the server cannot be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerConfig {
    /// Time between polls of the followed rooms while signed in.
    pub poll_interval: Duration,
    /// Wait before the first reconnection attempt; it doubles after each failure.
    pub first_retry: Duration,
    /// The longest wait between reconnection attempts.
    pub max_retry: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self { poll_interval: Duration::from_secs(2), first_retry: Duration::from_secs(1), max_retry: Duration::from_secs(60) }
    }
}

/// What the worker tells the window. Sign-in credentials stay on the worker. The guest creation reply can carry
/// the new link code for display and deliberate copy. Its Debug implementation redacts the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Mutual TLS with the server succeeded: during a sign-in, or when the server answers again after a lost
    /// connection (then sign in again with a fresh code).
    Connected,
    /// The sign-in was accepted for `email`. `rooms` are the rooms the person is a member of, as the server listed
    /// them (at most `MAX_FOLLOWED`), sorted; they are followed, synced and polled from now on. From a server too old
    /// to list rooms, `rooms` are the rooms this worker already follows (opened or posted to earlier).
    SignedIn {
        email: String,
        rooms: Vec<String>,
    },
    Activity {
        filter: ActivityFilter,
        snapshot: ActivitySnapshot,
    },
    ActivityFailed {
        problem: Problem,
        refresh: bool,
    },
    ActivityReset,
    /// The open room as it is drawn now. Sent when the room is opened and whenever it changes.
    Room {
        room: String,
        shown: Vec<Shown>,
    },
    /// The newest message of a followed room, open or not, each time a newer one arrives (T348). What a room the
    /// person already had holds when the worker first reads it is where that room starts, and is not sent.
    Newest {
        room: String,
        line: Line,
    },
    /// A call began in a room the worker had read before, so it rings (T476); after its `Calls`.
    Ring {
        room: String,
        call: u64,
    },
    /// The newest message that mentions the person, in a room that tells them only of those (T443); before `Newest`, and
    /// like it only for what arrived meanwhile.
    Mention {
        room: String,
        line: Line,
    },
    /// An atomic recovered window replaced this room's side metadata, including empty lists (T345).
    Recovered {
        room: String,
    },
    Gap {
        room: String,
        notice: GapNotice,
    },
    /// The ranges of `room` whose messages can be loaded on request, oldest first, whenever they change (task T353).
    Unloaded {
        room: String,
        ranges: Vec<Unloaded>,
    },
    /// A `LoadOlder` ended, after the room's new snapshot: how many messages it added, or `None` when it did not work,
    /// which `Failed` has then explained (task T353).
    LoadedOlder {
        room: String,
        added: Option<usize>,
    },
    /// A `LoadAround` ended, after the room's new snapshot: whether the room holds the message now, or `None` when it did
    /// not work, which `Failed` has then explained (task T353).
    LoadedAround {
        room: String,
        target: u64,
        found: Option<bool>,
    },
    /// A followed room's count. With personal read-state support, a remote rewind can leave an open room unread.
    Unread {
        room: String,
        count: u32,
    },
    /// Authoritative personal state, including a rewind made on another device (T344).
    ReadState {
        room: String,
        state: ReadState,
    },
    /// The confirmed unread action leaves its room's conversation without clearing the count (T344).
    MarkedUnread {
        room: String,
    },
    /// The server acknowledged a post at `cursor`.
    Posted {
        room: String,
        cursor: u64,
    },
    /// The server accepted an edit or a deletion, recorded at `cursor` (task T316). The room's next snapshot shows it.
    Changed {
        room: String,
        cursor: u64,
    },
    /// What a search for `query` found, newest first (task T320c).
    SearchResults {
        query: String,
        hits: Vec<Found>,
    },
    /// A file uploaded to `room`, ready to attach to the next post there (task T330e).
    Uploaded {
        room: String,
        file: [u8; 16],
        name: String,
        size: u64,
    },
    /// A file to attach in `room` will not be uploaded: it failed, or was cancelled (task T528).
    NotAdded {
        room: String,
    },
    /// The files being sent or saved that take a while, whenever that changes (task T528).
    Transfers(Vec<Transfer>),
    /// The files each message of `room` carries, by cursor, whenever they change (task T330e).
    Attachments {
        room: String,
        files: Vec<(u64, Vec<crewcraft_proto::push::AttachedFile>)>,
    },
    /// A file was saved at `path` (task T330e); `opens` when the app offers to open it (task T514).
    Saved {
        path: std::path::PathBuf,
        opens: bool,
    },
    /// A meeting was written as a calendar file at `path` (task T532).
    MeetingFile {
        path: std::path::PathBuf,
    },
    /// An invitation for guests was written as an email at `path` (task T370r).
    InvitationFile {
        path: std::path::PathBuf,
    },
    /// Each reply's parent in `room`, by the reply's cursor, whenever they change (task T340b).
    Threads {
        room: String,
        parents: Vec<(u64, u64)>,
    },
    /// `room` is an archive room, with its imported messages' original times by cursor (task T350d2).
    Archive {
        room: String,
        times: Vec<(u64, u64)>,
    },
    /// When each loaded message of `room` was sent, by cursor, whenever that changes (task T439). An archive's times come
    /// with `Archive`.
    Times {
        room: String,
        times: Vec<(u64, u64)>,
    },
    /// The archive room `archive` continues in `room`, which is followed from now on (task T352).
    Continued {
        archive: String,
        room: String,
    },
    /// Whether the server takes quote replies, before every `SignedIn` (task T342b).
    QuotesOffered(bool),
    /// Whether people can be offered while a mention is written, before every `SignedIn` (task T442).
    MentionsOffered(bool),
    /// Whether a room can notify only of what mentions the person (task T443).
    MentionsOnlyOffered(bool),
    /// The person's own sections of their room list, before every `SignedIn` and when they changed on any of their devices;
    /// not `offered` by a server that keeps none (task T447).
    Sections {
        offered: bool,
        sections: Vec<Section>,
    },
    /// Whether the person can see and end their own devices, before every `SignedIn` (task T469).
    OwnDevicesOffered(bool),
    /// Whether the person can make an invitation for another device of theirs, before every `SignedIn` (task T630).
    DeviceCodesOffered(bool),
    /// It, or why there is none, after `InviteDevice`.
    DeviceInvited(Result<Invited, NotInvited>),
    /// Whether the server tells what a message said before it was edited, before every `SignedIn` (task T479).
    VersionsOffered(bool),
    /// What the message at `target` said before each edit, newest first, and whether there are older ones than these; or why
    /// that cannot be read. After `ListVersions`.
    Versions {
        room: String,
        target: u64,
        answer: Result<(Vec<EarlierVersion>, bool), String>,
    },
    /// Whether the server says who is there, before every `SignedIn` (task T481).
    PresenceOffered(bool),
    /// Who is there and what the person chose to show, whenever it changed; `None` once the connection is gone.
    Presence(Option<Presence>),
    /// Whether the server says who is out of office, before every `SignedIn` (task T513).
    AbsencesOffered(bool),
    /// What `SetAbsence` said holds, or why it does not.
    AbsenceSet(Result<(), String>),
    /// Whether the server keeps when people work, before every `SignedIn` (task T559).
    WorkHoursOffered(bool),
    /// When the person and those around them work. After `SignedIn`, and when it changed.
    WorkHours(AllHours),
    /// What `SetWorkHours` said holds, or why it does not.
    WorkHoursSet(Result<(), String>),
    /// Whether the server has a directory of its people, before every `SignedIn` (task T560).
    DirectoryOffered(bool),
    /// The answer to `Command::Directory`; `None`: the person's details are kept.
    Directory {
        ask: DirectoryAsk,
        answer: Result<Option<DirectoryAnswer>, String>,
    },
    /// Whether the server has profile pictures, before every `SignedIn` (task T561).
    PicturesOffered(bool),
    /// Who has a profile picture, each with a mark that changes with it, when that is another list than before.
    Pictures(Vec<(String, u64)>),
    /// The answer to `Command::ShowPicture`; empty when it could not be read.
    Picture {
        person: String,
        bytes: Vec<u8>,
    },
    /// The theme file of `Command::ReadTheme`, which checked out, or what is wrong with it.
    ThemeRead(Result<Vec<u8>, String>),
    /// The logo made from the file of `Command::ReadLogo`, or why there is none.
    LogoRead(Result<Vec<u8>, String>),
    /// What `Command::SetPicture` said holds, or why it does not.
    PictureSet(Result<(), String>),
    /// Whether the server says who writes a message, before every `SignedIn` (task T483).
    WritingOffered(bool),
    /// Whether the server lets moderators look into rooms, before every `SignedIn` (task T495).
    LookIntoOffered(bool),
    /// A service may read rooms it is not in, or none may (task T554).
    ServiceLooks(bool),
    /// Whether a new team can start with the channels of another (task T556).
    TeamsLike(bool),
    /// Whether the person was an administrator of the server when they signed in (task T572).
    AdministrationOffered(bool),
    /// Whether the server says how the apps look (task T654).
    LookOffered(bool),
    /// Whether the server can have rules about what people may do (task T656).
    RulesOffered(bool),
    /// Whether an administrator can change the groups of people (task T657).
    GroupChangesOffered(bool),
    /// What the organization does not let the person do, after every `SignedIn` and when it changes (task T656).
    Barred(Barred),
    /// The answer to `act`, after `Command::Administer`, or why it was not done.
    Administered {
        act: AdminAct,
        answer: Result<Administered, String>,
    },
    /// The page `Command::LookInto` asked for and whether there are more; or why there is none.
    Looked {
        ask: crewcraft_proto::look_into::Ask,
        answer: Result<(crewcraft_proto::look_into::Page, bool), String>,
    },
    /// What came of a `Command::Library`; `News::Offered` before every `SignedIn` (task T542).
    Library(News),
    /// What came of a `Command::Stickers`; `News::Offered` before every `SignedIn` (task T641).
    Stickers(stickers::News),
    /// The tabs of the open room, and what came of a `Command::Tabs`; `News::Offered` before every `SignedIn` (task T645).
    Tabs(tabs::News),
    /// Whether a message can get any emoji as a reaction (task T643).
    AnyReaction(bool),
    /// Whether the server lists files page after page, before every `SignedIn` (task T493).
    FilePagesOffered(bool),
    /// The page `Command::FindFiles` asked for and whether there are more; or why there is none.
    FilePage {
        ask: crewcraft_proto::file_pages::Ask,
        answer: Result<(Vec<crewcraft_proto::file_pages::PagedFile>, bool), String>,
    },
    /// Whether the server searches page after page, before every `SignedIn` (task T492).
    FindOffered(bool),
    /// The page `Command::Find` asked for and whether there are more; or why there is none.
    Found {
        ask: Ask,
        answer: Result<(Vec<crewcraft_proto::find::Found>, bool), String>,
    },
    /// Whether rooms can have polls, before every `SignedIn` (task T488).
    PollsOffered(bool),
    /// The poll is asked, or why not. After `PostPoll`.
    PollPosted(Result<(), String>),
    /// The polls of a room, whenever they changed while it is open, and after a refusal.
    Polls {
        room: String,
        polls: Polls,
    },
    /// Why `Vote` or `ClosePoll` did nothing.
    PollFailed(String),
    /// What is behind the links in the open room's messages, whenever that changed (task T579).
    LinkCards {
        room: String,
        cards: Vec<(u64, LinkCard)>,
    },
    /// Whether the server sends messages later, before every `SignedIn` (task T487).
    LaterOffered(bool),
    /// Whether it sends one again and again, before every `SignedIn` (task T563).
    RepeatsOffered(bool),
    /// The server keeps the message until its time, or why not. After `SendLater` and `SendRepeatedly`.
    KeptForLater(Result<(), String>),
    /// The person's messages that wait to be sent, whenever they changed and after `Waiting`.
    Waiting(Vec<Waiting>),
    /// The messages that services suggest to the person (task T553), whenever they changed.
    Suggestions(Vec<Suggested>),
    /// Why `Waiting` did nothing.
    WaitingFailed(String),
    /// Whether messages can be reported to the server's moderators, before every `SignedIn` (task T486).
    ReportsOffered(bool),
    /// Whether the server passes on what people say about the app (task T506), on every connection.
    FeedbackOffered(bool),
    /// The number the feedback was given where it arrived, or why it did not arrive.
    FeedbackAnswered(Result<String, String>),
    /// The message is reported, or why not. After `Report`.
    Reported(Result<(), String>),
    /// The open reports, whenever they changed and after `HandleReport`; `None` when the person is no moderator any more.
    Reports(Option<Reports>),
    /// Why `HandleReport` did nothing.
    ReportsFailed(String),
    /// Whether the server says who has read how far, before every `SignedIn` (task T485).
    ReceiptsOffered(bool),
    /// How far the others in `room`, the open one, have read, and whether the person shows and sees that, whenever it changed.
    Receipts {
        room: String,
        receipts: Receipts,
    },
    /// Who else writes a message in the open room now, whenever it changed.
    Writing {
        room: String,
        people: Vec<String>,
    },
    /// The status of `SetStatus` holds, or why it was not set.
    StatusSet(Result<(), String>),
    /// Whether the server keeps notes for meetings, before every `SignedIn` (task T558).
    NotesOffered(bool),
    /// The notes of meeting `meeting` as they are now, or why they cannot be read. After `Notes`, and whenever they changed
    /// until `CloseNotes`.
    Notes {
        meeting: u64,
        answer: Result<Notes, String>,
    },
    /// The notes as `SaveNotes` saved them, or why it did not; `None` when somebody else saved first, and a `Notes` follows.
    NotesSaved {
        meeting: u64,
        answer: Result<Notes, Option<String>>,
    },
    /// Whether who will do what in a meeting can be chosen beforehand, before every `SignedIn` (task T566).
    MeetingRolesOffered(bool),
    /// Whether meetings can repeat (T569).
    SeriesOffered(bool),
    /// Whether a series can go on differently from one of its meetings on (T646).
    SeriesPlansOffered(bool),
    /// Whether the server tells when the people of a room are taken (task T571).
    FreeTimesOffered(bool),
    /// When they are, or why that is not known.
    FreeTimes {
        ask: TimesAsk,
        answer: Result<Everybody, String>,
    },
    /// Whether the server asks people whether they come to a meeting (task T570).
    AnswersOffered(bool),
    /// Whether another time can be proposed for a meeting (T647).
    ProposedTimesOffered(bool),
    /// Whether the server has places to meet (task T648).
    VenuesOffered(bool),
    /// The places to meet, or which meetings have one.
    Venues {
        ask: VenueAsk,
        answer: Result<VenueAnswer, String>,
    },
    /// How it went to say whether the person comes to meetings, or to ask who does.
    Answers {
        act: AnswerAct,
        answer: Result<Answered, String>,
    },
    /// The meetings that `act` made, changed or asked for; or whether it was refused because somebody else was first, and why.
    Series {
        act: SeriesAct,
        answer: Result<Vec<Occurrence>, (bool, String)>,
    },
    /// The roles of meeting `meeting` after `MeetingRoles`, or why they are not changed or cannot be read; and who is in its
    /// room, when that only asked.
    MeetingRoles {
        meeting: u64,
        answer: Result<MeetingRoles, String>,
        members: Option<Members>,
    },
    /// Whether the server tells who came to a meeting, before every `SignedIn` (task T557).
    AttendanceOffered(bool),
    /// Who came to meeting `meeting`, or why that cannot be read. After `Attendance`.
    Attendance {
        meeting: u64,
        answer: Result<crewcraft_proto::attendance::Attendance, String>,
    },
    /// Whether the server lists the calls the person had or missed, before every `SignedIn` (task T480).
    CallHistoryOffered(bool),
    /// The calls that started before call `before` (0: the newest), newest first, and whether there are older ones; or why they
    /// cannot be listed. After `ListCalls`, whose fields it repeats.
    PastCalls {
        missed: bool,
        before: u64,
        answer: Result<(Vec<PastCall>, bool), String>,
    },
    /// The person's own devices, after `ListDevices` and after a change.
    OwnDevices(Vec<OwnDevice>),
    /// They could not be listed, or the change was not made: why. The list follows it when it can be read.
    OwnDevicesFailed(String),
    /// The groups a message in `room` can mention, all those of the person among them, when the room is opened and before
    /// `Mentionable` (task T520).
    Groups {
        room: String,
        groups: Vec<Group>,
    },
    /// Who is in `room`, after `ListMentionable`; nothing comes when it could not be read (task T442).
    Mentionable {
        room: String,
        members: Members,
    },
    /// Whether a message can be marked important or urgent, before every `SignedIn` (task T441).
    MarksOffered(bool),
    /// The important and urgent messages in `room`, by cursor, whenever they change (task T441).
    Marks {
        room: String,
        marks: Vec<(u64, Importance)>,
    },
    /// The newest urgent message in `room` that someone else sent and the person has not read, whenever that changes (task
    /// T441): new since they signed in, or sent in the last `URGENT_MS`. In the open room, `read` cannot be told from having
    /// the room open, so the window decides.
    Urgent {
        room: String,
        line: Option<Line>,
    },
    /// A marked message was not sent (task T441). Its text came back before this.
    MarkBack {
        room: String,
        importance: Importance,
    },
    /// Whether the server forwards messages, before every `SignedIn` (task T440).
    ForwardOffered(bool),
    /// Where each forwarded message in `room` comes from, by its cursor, whenever that changes (task T440).
    Origins {
        room: String,
        origins: Vec<(u64, Origin)>,
    },
    /// The answer to `Command::Forward` (task T440).
    Forwarded {
        from: String,
        cursor: u64,
        to: String,
    },
    NotForwarded {
        from: String,
        cursor: u64,
        to: String,
        reason: String,
    },
    /// The newer version of the app the server has, or `None` when this one is the newest (task T413b): once for each
    /// session, before `SignedIn`, and when the answer changes.
    AppVersion(Option<crewcraft_proto::app_update::Offer>),
    /// How the organization wants the app to look (task T653): once for each session with a server that says so, and when it changes.
    ServerLook(Box<ServerLook>),
    /// What there is of the package of the version `AppVersion` named last, whenever that changes (task T599).
    AppPackage(PackageNews),
    /// The last moment of the device's certificate, in Unix seconds, and whether the worker can still hope to renew it:
    /// false once it asked and got none it could keep, or the server renews none (task T242d). When the worker starts, if
    /// its `CertificateKeeper` knows, and whenever it changes.
    CertificateEnds {
        runs_out: i64,
        renewable: bool,
    },
    /// What each quote reply in `room` quotes, by the reply's cursor, whenever that changes (task T342b).
    Quotes {
        room: String,
        quotes: Vec<(u64, QuoteLine)>,
    },
    /// Whether the server lets people make rooms, before every `SignedIn` (task T317).
    CreateRoomsOffered(bool),
    /// The people whose address contains `query`; `None` when they could not be read (task T317).
    People {
        query: String,
        found: Option<FoundPeople>,
    },
    /// The person made `room`, which is followed from now on (task T317).
    RoomMade {
        room: String,
    },
    /// No room was made, or the app cannot tell; `reason` says which and why (task T317).
    RoomNotMade {
        reason: String,
    },
    /// Rooms the person was put in since the last look, followed from now on (task T317).
    RoomsAdded {
        rooms: Vec<String>,
    },
    /// Rooms the person was in all along that are followed from now on, because one of the `MAX_FOLLOWED` places came
    /// free (task T319a).
    RoomsShown {
        rooms: Vec<String>,
    },
    /// The person is no longer in `room`: they left it or were taken out of it. It is not followed any more (task
    /// T319a).
    RoomGone {
        room: String,
    },
    /// Whether the server says and changes who is in a room, before every `SignedIn` (task T319b).
    MembersOffered(bool),
    /// Whether the person may delete what others wrote in `room`, the open one: when it is opened, and when that changed
    /// (task T477).
    Moderates {
        room: String,
        may: bool,
    },
    /// The members of `room` who can post though only admins may, before each `Members`, where the server has that (task
    /// T540).
    Posters {
        room: String,
        people: Vec<String>,
    },
    /// Who is in `room`, whose Members pane is open: after `ShowMembers`, and whenever it changed (task T319b).
    Members {
        room: String,
        members: Members,
    },
    /// Who is in `room` could not be read, and why (task T319b).
    MembersFailed {
        room: String,
        reason: String,
    },
    /// The change the person asked for was made (task T319b). After their own leaving, `RoomGone` follows.
    MemberChanged {
        room: String,
        person: String,
        change: MemberChange,
    },
    /// The change was not made, or the app cannot tell; `reason` says which and why (task T319b).
    MemberNotChanged {
        room: String,
        person: String,
        change: MemberChange,
        reason: String,
    },
    /// Whether the server has teams, and those the person is in with their channels. Before every `SignedIn` and the
    /// `RoomDetails` with it, and whenever it changes (task T534).
    Teams {
        offered: bool,
        teams: Vec<Team>,
    },
    /// Whether a channel can be shared by several teams, and the person's channels that are. Before `Teams` with them, and
    /// whenever it changes (task T539).
    SharedChannels {
        offered: bool,
        channels: Vec<SharedChannel>,
    },
    /// The channel `room` is shared with `team` now, or, without `on`, no longer, as the person asked (task T539).
    /// `SharedChannels` has it already.
    ChannelShared {
        room: String,
        team: String,
        on: bool,
    },
    /// That was not done, or the app cannot tell; `reason` says which and why (task T539).
    ChannelNotShared {
        room: String,
        team: String,
        on: bool,
        reason: String,
    },
    /// Whether the server names rooms and takes a new name or topic for one, and each followed room's name and topic
    /// (empty: none), by room. Before every `SignedIn`, and whenever it changes (task T319c).
    RoomDetails {
        offered: bool,
        details: BTreeMap<String, (String, String)>,
    },
    /// Whether rooms can be archived and restored, and the followed rooms that somebody archived. Before every
    /// `SignedIn`, and whenever it changes (task T509).
    ArchivedRooms {
        offered: bool,
        rooms: BTreeSet<String>,
    },
    /// Whether a room can say who writes in it, and the followed rooms where not everyone can. Before every `SignedIn`,
    /// and whenever it changes (task T521).
    Posting {
        offered: bool,
        rules: BTreeMap<String, crewcraft_proto::posting::Rule>,
    },
    /// Whether the server says how long rooms keep their messages, and the followed rooms that do for some days only, with how
    /// many. Before every `SignedIn`, and whenever a room list has it changed (task T639).
    KeptRooms {
        offered: bool,
        rooms: BTreeMap<String, u32>,
    },
    /// The room's name or topic was changed as the person asked (task T319c). `RoomDetails` has it already, and
    /// `ArchivedRooms` that it was archived or restored, or `Posting` who can write in it.
    RoomDescribed {
        room: String,
        what: Detail,
    },
    /// It was not changed, or the app cannot tell; `reason` says which and why (task T319c).
    RoomNotDescribed {
        room: String,
        what: Detail,
        reason: String,
    },
    /// Whether the server opens direct messages, and what to show for each of the person's instead of its name: by room,
    /// the other person's address. Before every `SignedIn`, and whenever it changes (task T318).
    Directs {
        offered: bool,
        labels: BTreeMap<String, String>,
    },
    /// The direct message the person asked for is `room`, which is followed from now on (task T318).
    DirectOpened {
        room: String,
    },
    /// No direct message was opened; `reason` says why (task T318).
    DirectNotOpened {
        reason: String,
    },
    /// The lines in `room` that link back to the archives it continues, `(cursor, archive, text)`, whenever they
    /// change (task T352).
    Continuations {
        room: String,
        lines: Vec<(u64, String, String)>,
    },
    /// The calendar's week (task T370b): its UTC window, when the worker read it, and the meetings in my rooms
    /// that overlap it, cancelled ones included; `more` when the server had more than it sent.
    Meetings {
        from_ms: u64,
        to_ms: u64,
        now_ms: u64,
        meetings: Vec<crewcraft_proto::meeting::Meeting>,
        more: bool,
    },
    /// A meeting was saved, scheduled or edited (task T370b).
    MeetingSaved {
        meeting: crewcraft_proto::meeting::Meeting,
    },
    /// Saving or cancelling meeting `meeting` (0: a new one) was refused; `conflict` when someone changed it since it
    /// was read (task T370b). Nothing was resent.
    MeetingRefused {
        meeting: u64,
        conflict: bool,
        reason: String,
    },
    GuestLobby(GuestUpdate),
    /// The files in the person's rooms, newest message first (task T331b).
    Files {
        files: Vec<crewcraft_proto::request::ListedFile>,
    },
    /// The bytes the person's files take, and their quota (task T332b).
    Storage {
        used: u64,
        quota: u64,
    },
    /// An image file's bytes for its preview (task T333); empty when it could not be fetched.
    Preview {
        file: [u8; 16],
        bytes: Vec<u8>,
    },
    /// `room`'s open call (or none) and its call history lines by cursor, whenever they change (task T360a2).
    Calls {
        room: String,
        open: Option<crewcraft_client_core::room_view::OpenCall>,
        lines: Vec<(u64, String)>,
    },
    /// What the guests in `room`'s open call are called, by who they are in it, whenever that changes (task T370k2). It comes
    /// after that call's `Calls`.
    CallGuests {
        room: String,
        guests: BTreeMap<String, String>,
    },
    /// This app is now in call `call` of `room` (task T360a2).
    InCall {
        room: String,
        call: u64,
    },
    /// This app's call in `room` is end-to-end encrypted: it sends under key id `kid`, and the sender keys of `from` have
    /// reached it (task T360d3).
    CallSecurity {
        room: String,
        call: u64,
        kid: u64,
        from: Vec<String>,
    },
    /// How the call this app is in sounds, when that changed (task T451).
    CallSound(CallSoundState),
    /// Which pictures there are in the call this app is in, when that changed (task T458).
    CallPictures(CallPicturesState),
    /// Whose hand is up in the call this app is in, and the rest of `call_acts`, first after `InCall` and then when that
    /// changed (task T510). Never from a server that does not know them.
    CallNow(CallNow),
    /// `by` rings this person into the open call of `room` (task T650).
    Rung {
        room: String,
        call: u64,
        by: String,
    },
    /// What came of ringing `person` into the call (task T650).
    CallRing {
        person: String,
        outcome: RingOutcome,
    },
    /// Whether a call can be put on hold (task T649), and somebody be rung into one (task T650).
    CallHoldOffered(bool),
    /// Whether a call can be split into small groups (T652).
    CallGroupsOffered(bool),
    /// The calls this app has on hold, `(room, call)`, whenever that changes (task T649). One that `over` names, by its room,
    /// is not among them any more without the person's doing. `LeftCall` follows for the call just put on hold.
    HeldCalls {
        calls: Vec<(String, u64)>,
        over: Option<String>,
    },
    /// This app left its call in `room`; `reason` says why when it did not choose to (task T360a2).
    LeftCall {
        room: String,
        reason: Option<String>,
    },
    /// Who reacted to each message in `room` with what, whenever it changes (task T341b).
    Reactions {
        room: String,
        reactions: crewcraft_ui_model::RoomReactions,
    },
    /// The person's own settings for a room (pinned, muted, hidden), at sign-in and whenever they change, including a
    /// change made on another of the person's devices (T346).
    RoomSettings {
        room: String,
        settings: crewcraft_proto::room_settings::RoomSettings,
    },
    /// The authoritative room pin, including a body outside the current history page (T343).
    Pin {
        room: String,
        pinned: Option<PinnedMessage>,
    },
    /// The person's readable saved messages in their current state (T343).
    SavedMessages {
        messages: Vec<crewcraft_proto::request::SavedMessage>,
    },
    /// A post that was not acknowledged; `text` is returned so the window can restore the draft. After
    /// `Problem::Lost` the post may still have arrived: the room's next snapshot shows it if so.
    PostFailed {
        room: String,
        text: String,
        problem: Problem,
    },
    /// As `PostFailed`, for a reply in the thread of `parent` (task T436). A reply to a room the person is no longer in
    /// comes as `PostFailed`: its thread is gone with the room.
    ReplyFailed {
        room: String,
        parent: u64,
        text: String,
        problem: Problem,
    },
    /// As `PostFailed`, for the new `text` of the message at `target` (task T437).
    EditFailed {
        room: String,
        target: u64,
        text: String,
        problem: Problem,
    },
    /// Something the window can show. See `Problem`.
    Failed(Problem),
    /// The signed-in session ended (lost, or signed out).
    Disconnected,
    /// The person signed out (`Worker::sign_out`), and the session has ended here and, if it could be reached, on the
    /// server.
    SignedOut,
    /// The server no longer accepts the resume ticket (more than 12 hours since the sign-in, signed out elsewhere, or
    /// the device was revoked): sign in again with a new code (task T240).
    SessionEnded,
    /// An external sign-in opened the provider's page in the browser and waits for the person there (task T611h).
    WaitingForBrowser,
}

/// One message a search found (task T320c): its room, its cursor, its author and the start of its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub room: String,
    pub cursor: u64,
    pub author: String,
    pub snippet: String,
}

/// Where the worker keeps its session's resume ticket between runs (task T240). The app keeps it next to the device
/// record; `Worker::start` keeps it in memory only.
pub trait TicketKeeper: Send {
    /// The ticket saved by an earlier run, if any.
    fn load(&self) -> Option<ResumeTicket>;
    /// Keep `ticket`, replacing any earlier one.
    fn save(&self, ticket: &ResumeTicket);
    /// Forget the ticket.
    fn clear(&self);
}

/// Where the worker gets the device's next certificate and keeps it (task T242b). The app passes
/// `renewal::SavedCertificate`; the other ways to start a worker renew nothing.
pub trait CertificateKeeper: Send {
    /// A certificate request signed with the device's key, when its certificate is due for renewal at `now_secs`
    /// (Unix seconds). `None` when it is not due yet, or no request can be made.
    fn request(&mut self, now_secs: i64) -> Option<Vec<u8>>;
    /// Keep the certificate the server answered with. Returns the identity to connect with from now on, and only
    /// after the certificate was checked and saved; `None` leaves the device as it was.
    fn renewed(&mut self, leaf: Vec<u8>, issuer: Vec<u8>) -> Option<Arc<dyn ResolvesClientCert>>;
    /// The last moment of the certificate the device has now, in Unix seconds, when it is known (task T242d).
    fn runs_out(&mut self) -> Option<i64> {
        None
    }
}

/// Renews nothing.
struct NoRenewal;

impl CertificateKeeper for NoRenewal {
    fn request(&mut self, _: i64) -> Option<Vec<u8>> {
        None
    }

    fn renewed(&mut self, _: Vec<u8>, _: Vec<u8>) -> Option<Arc<dyn ResolvesClientCert>> {
        None
    }
}

/// How often a signed-in worker looks whether the device's certificate is due for renewal.
const RENEWAL_CHECK: Duration = Duration::from_secs(60 * 60);

/// How often a signed-in worker asks whether there is a newer version of the app (task T413b).
const APP_CHECK: Duration = Duration::from_secs(10 * 60);
/// How often in a row the connection may be lost while the app's newer version comes, before it waits for that again.
const FETCH_TRIES: u32 = 3;
/// How long the worker waits after asking for a certificate before it asks again. The server gives a device one a
/// day, so sooner would only be refused.
const RENEWAL_RETRY: Duration = Duration::from_secs(24 * 60 * 60);

/// Keeps nothing between runs.
struct MemoryOnly;

impl TicketKeeper for MemoryOnly {
    fn load(&self) -> Option<ResumeTicket> {
        None
    }

    fn save(&self, _: &ResumeTicket) {}

    fn clear(&self) {}
}

/// Why something did not work, without detail that could identify a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The command needs a signed-in session.
    NotSignedIn,
    /// The room name is empty, too long, or contains spaces or control characters.
    InvalidRoom,
    /// The worker already follows as many rooms as it can (`Worker::room_limit`).
    TooManyRooms,
    /// This many of the person's rooms are not followed, because the server cannot say which rooms changed
    /// (`Worker::room_limit`, task T354).
    RoomsLeftOut(usize),
    /// The request could not be encoded, for example a message too long for the protocol.
    InvalidRequest,
    /// The server could not be reached (the address did not resolve or the connection failed).
    Unreachable(io::ErrorKind),
    /// The TLS handshake failed: the server's certificate is not the pinned one, or the server refused this device.
    Handshake,
    /// The stored device identity is unusable.
    Device,
    /// Email, password or code not accepted. Ask for a fresh code.
    SignInRefused,
    /// The server refused one request with this status (for example 404 for a room the person is not in).
    Refused(u16),
    /// The connection failed or closed.
    Lost(io::ErrorKind),
    /// The server's reply did not follow the protocol; the connection was closed.
    Protocol,
    /// The server does not offer sign-in through an organization's identity provider (task T611h).
    ExternalNotOffered,
    /// The server did not accept the organization's sign-in for this device's person.
    ExternalRefused,
    /// The system browser could not be opened at the sign-in page.
    Browser,
    /// The app could not listen on this computer for the browser to come back.
    NoRedirect,
    /// The sign-in was not finished in the browser in time.
    BrowserTimedOut,
    /// The organization's sign-in page ended the sign-in without signing in (the person declined, for example).
    ProviderRefused,
    /// The person cancelled the sign-in.
    Cancelled,
    /// The server does not offer message search (task T320c).
    SearchNotOffered,
    /// The server does not keep files (task T330e).
    FilesNotOffered,
    /// The server did not negotiate pins and saved messages (T343).
    PinsSavedNotOffered,
    /// The server supplied current pin metadata while its retained history could not replay this room (T343).
    HistoryGap,
    ReadStateNotOffered,
    /// The server does not offer continuing archived conversations (task T352).
    ContinueNotOffered,
    /// The server does not let people make rooms (task T317).
    CreateRoomsNotOffered,
    /// The server does not open direct messages (task T318).
    DirectsNotOffered,
    /// The person is no longer in the room (task T319a).
    NotInRoom,
    /// The server does not take quote replies (task T342b).
    QuotesNotOffered,
    /// The server does not know raised hands, reactions and the like in a call (task T510).
    CallActsNotOffered,
    /// The server does not know presenters in a call (task T565).
    CallRolesNotOffered,
    /// This server does not know calls on hold (task T649).
    CallHoldNotOffered,
    /// This server does not know small groups in a call (task T652).
    CallGroupsNotOffered,
    /// Only presenters may do this in the call: a bit of `call_roles` (task T565).
    OnlyPresenters(u8),
    /// The server does not mark messages, or the person sent all the urgent ones they can for now (task T441).
    MarksNotOffered,
    TooManyUrgent,
    /// The message has as many different reactions as one can have (task T643).
    TooManyReactions,
    /// The message to quote was deleted meanwhile (task T342b).
    QuotedGone,
    /// The server does not offer meetings (task T370b).
    MeetingsNotOffered,
    /// The server does not keep personal room settings (T346).
    RoomSettingsNotOffered,
    /// The server does not tell mentions from other messages in a room's notifications (T443).
    MentionsOnlyNotOffered,
    /// The server does not keep sections of the room list, or the change to them cannot be made (T447).
    SectionsNotOffered,
    Sections(crewcraft_client_core::sections::Refused),
    TooFast,
    ActivityNotOffered,
    /// A file on this computer could not be read or written (task T330e).
    LocalFile(io::ErrorKind),
}

/// A short sentence for the window, with no detail about which credential failed.
impl std::fmt::Display for Problem {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::RoomsLeftOut(rooms) = self {
            let (rooms, are) = if *rooms == 1 { ("1 room".to_owned(), "is") } else { (format!("{rooms} rooms"), "are") };
            return write!(output, "{rooms} you are in {are} not shown. An update of the server shows every room.");
        }
        if let Self::Sections(refused) = self {
            return refused.fmt(output);
        }
        if let Self::OnlyPresenters(what) = self {
            return write!(output, "Only presenters may {} in this call. Raise your hand to ask.", call_roles::in_words(*what));
        }
        output.write_str(match self {
            Self::RoomsLeftOut(_) | Self::Sections(_) | Self::OnlyPresenters(_) => "",
            Self::NotSignedIn => "Sign in first.",
            Self::InvalidRoom => "That room name is not valid.",
            Self::TooManyRooms => "Too many rooms are open.",
            Self::InvalidRequest => "That message cannot be sent.",
            Self::Unreachable(_) => "The server cannot be reached.",
            Self::Handshake => "The server's identity could not be verified, or it did not accept this device.",
            Self::Device => "This device's saved identity cannot be used. Enroll it again.",
            Self::SignInRefused => "Email, password or code not accepted. Wait for a new code and try again.",
            Self::Refused(E_NOT_BY_RULE) => NOT_BY_RULE,
            Self::Refused(404) => "That room was not found.",
            Self::Refused(_) => "The server refused that request.",
            Self::Lost(_) => "The connection to the server was lost.",
            Self::Protocol => "The server's reply could not be understood.",
            Self::ExternalNotOffered => "This server does not offer sign-in with your organization.",
            Self::ExternalRefused => "The server did not accept that sign-in: another person's account, or no access to this chat.",
            Self::Browser => "The browser could not be opened for the sign-in.",
            Self::NoRedirect => "CrewCraft could not wait for the sign-in to come back from the browser.",
            Self::BrowserTimedOut => "The sign-in in the browser was not finished in time. Try again.",
            Self::ProviderRefused => "The sign-in page did not sign you in. Try again.",
            Self::Cancelled => "Sign-in cancelled.",
            Self::SearchNotOffered => "This server does not offer message search.",
            Self::FilesNotOffered => "This server does not keep files.",
            Self::PinsSavedNotOffered => "This server does not offer pins and saved messages.",
            Self::HistoryGap => "Some earlier messages are outside the server's retained history.",
            Self::ReadStateNotOffered => "This server does not offer shared unread positions.",
            Self::ContinueNotOffered => "This server does not offer continuing archived conversations.",
            Self::CreateRoomsNotOffered => "This server does not offer making rooms.",
            Self::DirectsNotOffered => "This server does not offer direct messages.",
            Self::NotInRoom => "You are no longer in this room.",
            Self::QuotesNotOffered => "This server does not offer quoting messages.",
            Self::QuotedGone => "The message it quotes was deleted.",
            Self::CallActsNotOffered => "This server does not know raised hands and reactions in a call.",
            Self::CallRolesNotOffered => "This server does not know presenters in a call.",
            Self::CallHoldNotOffered => "This server cannot put a call on hold.",
            Self::CallGroupsNotOffered => "This server cannot split a call into small groups.",
            Self::MarksNotOffered => "This server does not offer important and urgent messages.",
            Self::TooManyReactions => crate::reaction_commands::TOO_MANY,
            Self::TooManyUrgent => "You have sent as many urgent messages as you can in an hour. Mark it important instead, or send it later.",
            Self::MeetingsNotOffered => "This server does not offer meetings.",
            Self::RoomSettingsNotOffered => "This server does not keep pinned, muted or hidden rooms.",
            Self::MentionsOnlyNotOffered => "This server cannot notify you of mentions only.",
            Self::SectionsNotOffered => "This server does not keep sections of the room list.",
            Self::TooFast => "Too many changes at once. Try again in a moment.",
            Self::ActivityNotOffered => "This server does not offer Activity.",
            Self::LocalFile(_) => "CrewCraft could not read or write that file on this device.",
        })
    }
}

impl Problem {
    /// Whether the connection is gone after this problem.
    fn ends_session(self) -> bool {
        !matches!(
            self,
            Self::NotSignedIn
                | Self::InvalidRoom
                | Self::TooManyRooms
                | Self::RoomsLeftOut(_)
                | Self::InvalidRequest
                | Self::Refused(_)
                | Self::ExternalNotOffered
                | Self::Browser
                | Self::NoRedirect
                | Self::BrowserTimedOut
                | Self::ProviderRefused
                | Self::Cancelled
                | Self::SearchNotOffered
                | Self::FilesNotOffered
                | Self::PinsSavedNotOffered
                | Self::HistoryGap
                | Self::ReadStateNotOffered
                | Self::ContinueNotOffered
                | Self::CreateRoomsNotOffered
                | Self::DirectsNotOffered
                | Self::NotInRoom
                | Self::QuotesNotOffered
                | Self::QuotedGone
                | Self::CallActsNotOffered
                | Self::CallRolesNotOffered
                | Self::CallHoldNotOffered
                | Self::CallGroupsNotOffered
                | Self::OnlyPresenters(_)
                | Self::MarksNotOffered
                | Self::TooManyUrgent
                | Self::TooManyReactions
                | Self::MeetingsNotOffered
                | Self::RoomSettingsNotOffered
                | Self::MentionsOnlyNotOffered
                | Self::SectionsNotOffered
                | Self::Sections(_)
                | Self::TooFast
                | Self::ActivityNotOffered
                | Self::LocalFile(_)
        )
    }

    /// Whether trying the connection again later can help.
    fn retryable(self) -> bool {
        matches!(self, Self::Unreachable(_) | Self::Lost(_) | Self::Protocol)
    }
}

/// The system this app runs on, as feedback says it (T506).
pub(crate) fn platform() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The number the feedback was given where it arrived, or in words why it did not arrive (T506).
pub(crate) fn feedback_words(answer: Answer) -> Result<String, String> {
    match answer {
        Answer::Taken { number } => Ok(number),
        Answer::TooMany => Err("You have sent a lot of feedback in the last hour. Try again later.".to_owned()),
        Answer::Refused { why } if why.is_empty() => Err("It was not accepted.".to_owned()),
        Answer::Refused { why } => Err(format!("It was not accepted: {why}")),
        Answer::Unreachable => Err("The server could not pass it on. Try again later, or tell whoever runs the server.".to_owned()),
    }
}

const NOT_CONNECTED: &str = "The app is not connected to the server right now. Try again once it is.";
/// No such room, or the person is not in it.
const E_NO_SUCH_ROOM: u16 = 1;
const E_RATE_LIMITED: u16 = 2;
/// The person's files would take more storage than they have.
const E_OVER_QUOTA: u16 = 12;
/// The message is not a live one in the room.
const E_NO_SUCH_MESSAGE: u16 = 5;
/// Why a room was not made (task T317).
const E_NO_SUCH_PERSON: u16 = 20;

/// Why the server refused what `ask` asks of the directory (T560).
pub(crate) fn directory_refusal(code: u16, ask: &DirectoryAsk) -> &'static str {
    match (code, ask) {
        (E_NO_SUCH_PERSON, DirectoryAsk::Give { .. }) => "Nobody else here has the address you gave for your manager.",
        (E_NO_SUCH_PERSON, _) => "Nobody here has this address.",
        (E_BAD_TEXT, _) => "A detail is one line of at most 100 characters, without hidden ones.",
        _ => "The server refused this. Try again in a moment.",
    }
}
const E_TOO_MANY_WAITING: u16 = 29;
const E_POLL_CLOSED: u16 = 30;
const E_TOO_MANY_POLLS: u16 = 31;
const E_BAD_NAME: u16 = 21;
const E_TOO_MANY_ROOMS: u16 = 22;
const E_FIXED_ROOM: u16 = 23;
const E_LAST_OWNER: u16 = 24;
const E_ROOM_FULL: u16 = 25;
/// Another channel of the team has the name (task T533).
const E_NAME_TAKEN: u16 = 32;

/// The person sent all the urgent messages they can for now (task T441).
const E_TOO_MANY_URGENT: u16 = 27;
/// How long after it was sent an urgent message is still news to someone who signs in (task T441).
const URGENT_MS: u64 = 20 * 60 * 1000;

/// Why the server did not forward a message, in the person's words (task T440).
fn forward_refusal(code: u16) -> String {
    match code {
        E_NO_SUCH_ROOM => "You are no longer in that room.",
        E_RATE_LIMITED => "Too many messages at once. Try again in a moment.",
        E_NOT_ALLOWED => "You cannot send messages there.",
        E_NO_SUCH_MESSAGE => "The message is not there any more.",
        E_OVER_QUOTA => "Its files would take more storage than you have. Delete messages with files you no longer need.",
        code => return Problem::Refused(code).to_string(),
    }
    .to_owned()
}

/// Why the server did not make `change` to `person`, or did not say who is in a room, in the person's words (task
/// T319b).
fn member_refusal(code: u16, person: &str, change: MemberChange) -> String {
    match code {
        E_NO_SUCH_ROOM => "You are no longer in this room.".to_owned(),
        E_RATE_LIMITED => "Too many changes at once. Try again in a moment.".to_owned(),
        E_NOT_ALLOWED => "You cannot make that change in this room.".to_owned(),
        E_CONFLICT if change == MemberChange::AllowPosts => "Everyone can write in this room now.".to_owned(),
        E_CONFLICT => format!("{person} has another role now. Look at the list and try again."),
        E_NO_SUCH_PERSON if change == MemberChange::Add => format!("{person} cannot be added: they cannot use this server."),
        E_NO_SUCH_PERSON if change == MemberChange::MakeOwner => {
            format!("{person} cannot be made an owner: they are no longer in this room, or cannot use this server.")
        }
        E_NO_SUCH_PERSON => format!("{person} is no longer in this room."),
        E_FIXED_ROOM => "Who is in this conversation cannot be changed.".to_owned(),
        E_LAST_OWNER => "A room needs an owner. Make someone else an owner first.".to_owned(),
        E_ROOM_FULL => "This room is full.".to_owned(),
        _ => "The server did not make the change.".to_owned(),
    }
}

/// Who was last said to be in a room, and whom of them it lets post though only admins may (task T540).
type Told = (Members, Vec<String>);

/// What the person asked to make: the channel in this team, for all of it or `private`.
enum New {
    Room,
    Team,
    /// With the channels of the team of this short name (task T556).
    TeamLike(String),
    Channel {
        team: String,
        private: bool,
    },
}

impl New {
    fn word(&self) -> &'static str {
        match self {
            Self::Room => "room",
            Self::Team | Self::TeamLike(_) => "team",
            Self::Channel { .. } => "channel",
        }
    }
}

/// Make it, and return the room: a team's is its General channel.
fn make(session: &mut SignedInSession, what: &New, name: &str, people: &[String]) -> Result<String, LabError> {
    let ask = match what {
        New::Room => return session.create_room(name, people),
        New::Team => TeamAsk::Create { name: name.to_owned(), people: people.to_vec() },
        New::TeamLike(like) => TeamAsk::CreateLike { name: name.to_owned(), people: people.to_vec(), like: like.clone() },
        New::Channel { team, private } => TeamAsk::AddChannel { team: team.clone(), name: name.to_owned(), private: *private },
    };
    session.team(&ask)?.ok_or(LabError::Chat(ChatError::UnexpectedResponse))
}

/// Give `room` what the person asked for. In a team's General channel the name is the team's (task T534).
fn describe(session: &mut SignedInSession, room: &str, what: Detail, text: &str) -> Result<(), LabError> {
    let team = session.team_of(room).filter(|_| what == Detail::Name && session.channel_kind(room) == Some(ChannelKind::General));
    match team.map(|team| team.team.clone()) {
        Some(team) => session.team(&TeamAsk::Rename { team, name: text.to_owned() }).map(drop),
        None => session.describe_room(room, what, text).map(drop),
    }
}

/// Why the server did not give a room another name or topic, in the person's words (task T319c).
fn describe_refusal(code: u16, what: Detail) -> &'static str {
    match (code, what) {
        (E_NO_SUCH_ROOM, _) => "You are no longer in this room.",
        (E_RATE_LIMITED, _) => "Too many changes at once. Try again in a moment.",
        (E_NOT_ALLOWED, Detail::Archived) => "Only an admin or an owner of this room can archive or restore it.",
        (E_CONFLICT, Detail::Archived) => "There is a call in this room. Archive it when the call is over.",
        (E_NOT_ALLOWED, Detail::Posting) => "Only an admin or an owner of this room can say who writes in it.",
        (E_FIXED_ROOM, Detail::Posting) => "Everyone in this conversation can always write in it.",
        (E_FIXED_ROOM, Detail::Archived) => "This conversation cannot be archived. You can hide it from your list.",
        (E_NOT_ALLOWED, _) => "Only an admin or an owner of this room can change its name or topic.",
        (E_FIXED_ROOM, _) => "This conversation is named for its people. Its name and topic cannot be changed.",
        (E_BAD_NAME, Detail::Name) => "A room name is 1 to 64 characters on one line, none of them invisible. The room was not renamed.",
        (E_NAME_TAKEN, _) => "Another channel of this team has that name. The channel was not renamed.",
        (E_BAD_NAME, Detail::Topic) => "A topic is at most 200 characters on one line, none of them invisible. The topic was not changed.",
        _ => "The server did not make the change.",
    }
}

/// What to tell the person when the server refuses a meeting change with `code` (docs/MEETINGS.md "Wire").
pub(crate) fn meeting_refusal(code: u16) -> &'static str {
    match code {
        E_CONFLICT => "Someone changed this meeting since you opened it.",
        1 => "That room was not found.",
        3 => "This meeting can no longer be changed, or you may not change it.",
        4 => "Check the title, start, length and agenda: the meeting must not end in the past.",
        14 => "That meeting was not found.",
        E_NOT_BY_RULE => NOT_BY_RULE,
        _ => "The server refused that change.",
    }
}

/// Why the server refused something about who will do what in a meeting.
pub(crate) fn roles_refusal(code: u16) -> &'static str {
    match code {
        3 => "Only whoever called this meeting and the admins of its room can change this, and only until somebody has joined.",
        4 => "Only people in the meeting's room can present, up to 64 of them.",
        other => meeting_refusal(other),
    }
}

pub(crate) const NO_FREE_TIMES: &str = "This server does not tell when people are free.";

/// Why the server refused to tell when the people of a room are taken.
pub(crate) fn free_times_refusal(code: u16) -> &'static str {
    match code {
        3 => "You cannot schedule meetings in that room.",
        other => meeting_refusal(other),
    }
}

pub(crate) const NO_ANSWERS: &str = "This server does not ask people whether they come to a meeting.";

/// Why the server refused an answer about coming to a meeting.
pub(crate) fn answers_refusal(code: u16) -> &'static str {
    match code {
        3 => "This can no longer be answered: the meeting is cancelled or over, or its room is archived.",
        other => meeting_refusal(other),
    }
}

/// Why the server refused another time for a meeting.
pub(crate) fn proposal_refusal(code: u16) -> &'static str {
    match code {
        3 => "You cannot propose a time for this meeting: you called it, it has begun or is cancelled, or its room is archived.",
        4 => "Propose a time that is still to come, within a year, and not the one the meeting has.",
        other => meeting_refusal(other),
    }
}

/// Why the server refused something about a meeting's notes.
pub(crate) fn notes_refusal(code: u16) -> &'static str {
    match code {
        3 => "You cannot change these notes: the meeting is cancelled, its room is archived, or you are a guest there.",
        4 => "The notes are too long, or they have a character that cannot be saved.",
        other => meeting_refusal(other),
    }
}

/// Why the server refused something about a meeting's guests.
pub(crate) fn guest_refusal(code: u16) -> &'static str {
    match code {
        E_CONFLICT => "The lobby changed. Reload it before trying again.",
        19 => "This guest link has closed.",
        4 => "Check the meeting details and the guest link expiry.",
        3 => "You cannot make that change to this lobby.",
        14 | 18 => "That guest or meeting is unavailable.",
        E_NOT_BY_RULE => NOT_BY_RULE,
        _ => "The guest lobby could not be opened or changed.",
    }
}

/// The notes the window shows (task T558).
struct OpenNotes {
    meeting: u64,
    /// The version the window has. `None` until they were read.
    known: Option<u64>,
    /// When they were last asked for.
    asked: Instant,
}

/// The notes of a tab that the window shows (task T645).
struct OpenTab {
    room: String,
    tab: u32,
    /// As in `OpenNotes`.
    known: Option<u64>,
    asked: Instant,
}

/// Whether the unread messages of a room in front of the person only arrived there: nothing was unread at the same
/// revision of their read position (`caught_up`), and they used the computer `idle` ago (T484).
fn read_as_it_arrives(state: &ReadState, caught_up: Option<u64>, idle: Duration) -> bool {
    state.unread > 0 && caught_up == Some(state.revision) && idle < WATCHED_FOR
}

/// Reconnect and permission recovery start with a quiet baseline. Later counts
/// can request attention once at a newer lobby revision, unless the room is muted.
fn guest_waiting_increased(previous: Option<GuestLobbyState>, latest: GuestLobbyState, muted: bool) -> bool {
    !muted && previous.is_some_and(|before| latest.revision > before.revision && latest.waiting > before.waiting)
}

/// What the person reads for a direct message with `person`; an empty one is their own notes (task T318).
fn direct_label(person: &str) -> String {
    match crewcraft_proto::service::name_of(person) {
        // The program that answers there is no person, and the list says so (task T552).
        Some(name) => format!("{name} (service)"),
        None if person.is_empty() => "Notes (only you)".to_owned(),
        None => person.to_owned(),
    }
}

/// The time now, Unix milliseconds (0 if the clock is before 1970).
pub(crate) fn wall_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

fn problem(error: LabError) -> Problem {
    match error {
        LabError::Usage => Problem::InvalidRoom,
        LabError::Address => Problem::Unreachable(io::ErrorKind::NotFound),
        LabError::Connect(kind) => Problem::Unreachable(kind),
        LabError::Trust | LabError::Handshake => Problem::Handshake,
        LabError::Device => Problem::Device,
        LabError::Input | LabError::MissingTimeline => Problem::Protocol,
        LabError::Chat(error) => match error {
            ChatError::Io(kind) | ChatError::SyncIncomplete { reason: kind, .. } => Problem::Lost(kind),
            ChatError::Closed => Problem::Lost(io::ErrorKind::NotConnected),
            ChatError::SignInRefused => Problem::SignInRefused,
            ChatError::Request(_) => Problem::InvalidRequest,
            ChatError::Rejected(crate::reaction_commands::E_TOO_MANY_REACTIONS) => Problem::TooManyReactions,
            ChatError::Rejected(E_TOO_MANY_URGENT) => Problem::TooManyUrgent,
            ChatError::Rejected(code) => Problem::Refused(code),
            ChatError::SignInProtocol
            | ChatError::HandshakeRefused
            | ChatError::Session(_)
            | ChatError::HistoryGap { .. }
            | ChatError::Unsupported
            | ChatError::UnexpectedResponse => Problem::Protocol,
        },
    }
}

enum Input {
    SignIn(Credentials),
    /// An external sign-in for the person with this email (task T611h).
    SignInExternal(String),
    Command(Command),
    /// `Command::Attach` for a copy made only for it, removed afterwards (task T429).
    AttachCopy {
        room: String,
        path: std::path::PathBuf,
        /// Where it goes in the room's library, if it is not for a message (task T542).
        put: Option<Put>,
    },
    /// `Command::SetPicture` for a copy made only for it, removed afterwards (task T561).
    PictureCopy(std::path::PathBuf),
    /// A picture from the clipboard (task T472).
    AttachPicture {
        room: String,
        name: String,
        picture: Arc<ColorImage>,
    },
    /// A voice message recorded here (task T567).
    AttachBytes {
        room: String,
        name: String,
        file: Vec<u8>,
    },
    /// What the person says about the app, and a picture of the window (task T506).
    Feedback {
        feedback: Feedback,
        picture: Option<Arc<ColorImage>>,
    },
    /// `library::Ask::OpenFolder`, for this file manager (task T550).
    OpenFolder {
        room: String,
        folder: u32,
        manager: Arc<dyn FileManager>,
    },
    /// What came of it.
    FolderOpened(io::Result<()>),
    /// The file manager, or a program, wants something of a library.
    Step(Job),
    SignOut,
    /// From the sound of a call (task T451), with the number of the call it was started for.
    Sound(u64, Report),
    /// The handle on the worker is gone.
    Stop,
}

/// State shared with the thread so that dropping the `Worker` can end blocking I/O at once.
struct Shared {
    stop: AtomicBool,
    /// The window asked to stop waiting for the browser (task T611h).
    cancel: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn cancelled(&self) -> bool {
        self.stopped() || self.cancel.load(Ordering::Acquire)
    }

    fn set_socket(&self, socket: Option<TcpStream>) {
        if let Ok(mut held) = self.socket.lock() {
            *held = socket;
            if self.stopped()
                && let Some(socket) = held.as_ref()
            {
                interrupt(socket);
            }
        }
    }

    fn close(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut held) = self.socket.lock()
            && let Some(socket) = held.take()
        {
            interrupt(&socket);
        }
    }
}

/// The window's handle on the connection worker. Every method returns at once; results arrive as `Event`s.
///
/// Dropping it stops the thread: the open connection is shut down, so a blocked read or write ends at once, and the
/// drop waits for the thread to finish. The longest that can take is one TCP connection attempt (3 seconds) or a
/// host-name lookup, which cannot be interrupted.
pub struct Worker {
    inputs: Option<Sender<Input>>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    sound: Option<Arc<CallDesk>>,
}

/// What an installed app gives its worker (`Worker::start_installed`).
pub struct Installed {
    pub keeper: Box<dyn TicketKeeper>,
    pub certificates: Box<dyn CertificateKeeper>,
    pub browser: Browser,
    /// What the app runs on (`std::env::consts::OS`) and its release version (task T413b): the worker asks the server at
    /// each session's start and every `APP_CHECK` whether there is a newer one. `None` for an app that was not released,
    /// which never asks.
    pub app: Option<(String, String)>,
    /// Which packages of a newer version it can use (task T599); `None` where something else updates it.
    pub packages: Option<Place>,
    /// The microphone and speaker for calls (task T451); `None` where the app cannot use them, and calls have no sound.
    pub sound: Option<Arc<CallDesk>>,
}

impl Installed {
    /// For an app that keeps nothing between runs.
    pub fn kept_nowhere() -> Self {
        let browser = Arc::new(crate::loopback::open_browser);
        Self { keeper: Box::new(MemoryOnly), certificates: Box::new(NoRenewal), browser, app: None, packages: None, sound: None }
    }
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("Worker { .. }")
    }
}

impl Worker {
    /// Start the worker for one enrolled device at one server, not yet signed in. `wake` is called after each event
    /// is queued (for example to ask the window to repaint); it must not block. For a saved device, pass
    /// `StoredDevice::endpoint().clone()` and `StoredDevice::identity()`.
    pub fn start(
        endpoint: ServerEndpoint,
        device: Arc<dyn ResolvesClientCert>,
        config: WorkerConfig,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<(Self, Receiver<Event>)> {
        Self::start_with_keeper(endpoint, device, config, Box::new(MemoryOnly), wake)
    }

    /// As `start`, keeping the resume ticket with `keeper` (task T240). A ticket `keeper` already holds is tried at
    /// once: the worker resumes that session without a sign-in, or reports `SessionEnded` if the server refuses it.
    pub fn start_with_keeper(
        endpoint: ServerEndpoint,
        device: Arc<dyn ResolvesClientCert>,
        config: WorkerConfig,
        keeper: Box<dyn TicketKeeper>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<(Self, Receiver<Event>)> {
        Self::start_with_browser(endpoint, device, config, keeper, Arc::new(crate::loopback::open_browser), wake)
    }

    /// As `start_with_keeper`, opening external sign-in pages with `browser` (task T611h; tests pass their own).
    pub fn start_with_browser(
        endpoint: ServerEndpoint,
        device: Arc<dyn ResolvesClientCert>,
        config: WorkerConfig,
        keeper: Box<dyn TicketKeeper>,
        browser: Browser,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<(Self, Receiver<Event>)> {
        Self::start_renewing(endpoint, device, config, keeper, Box::new(NoRenewal), browser, wake)
    }

    /// As `start_with_browser`, renewing the device's certificate through `certificates` while signed in (task
    /// T242b): when a certificate is due the worker asks the server for the next one, hands it to `certificates`,
    /// and moves its session to a connection that presents it.
    pub fn start_renewing(
        endpoint: ServerEndpoint,
        device: Arc<dyn ResolvesClientCert>,
        config: WorkerConfig,
        keeper: Box<dyn TicketKeeper>,
        certificates: Box<dyn CertificateKeeper>,
        browser: Browser,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<(Self, Receiver<Event>)> {
        Self::start_installed(endpoint, device, config, Installed { keeper, certificates, browser, app: None, packages: None, sound: None }, wake)
    }

    /// As `start_renewing`, for an app that knows which version it is (task T413b).
    pub fn start_installed(
        endpoint: ServerEndpoint,
        device: Arc<dyn ResolvesClientCert>,
        config: WorkerConfig,
        installed: Installed,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<(Self, Receiver<Event>)> {
        let Installed { keeper, certificates, browser, app, packages, sound } = installed;
        let ticket = keeper.load();
        let retry = ticket.as_ref().map(|_| Retry { at: Instant::now(), wait: config.first_retry });
        let (inputs, input_queue) = mpsc::channel();
        let (events, event_queue) = mpsc::channel();
        let devices = sound.clone();
        let shared = Arc::new(Shared { stop: AtomicBool::new(false), cancel: AtomicBool::new(false), socket: Mutex::new(None) });
        let run = Run {
            endpoint,
            device,
            config,
            events,
            wake: Box::new(wake),
            shared: shared.clone(),
            gone: false,
            session: None,
            me: String::new(),
            left_out_told: 0,
            barred: Barred::default(),
            open: None,
            beside: BTreeSet::new(),
            followed: BTreeSet::new(),
            synced: BTreeSet::new(),
            left: BTreeSet::new(),
            listed: BTreeSet::new(),
            members_open: None,
            library: crate::library_desk::Shown::default(),
            folders: None,
            moderates: BTreeMap::new(),
            read_at: BTreeMap::new(),
            shown: BTreeMap::new(),
            seen: BTreeMap::new(),
            unread: BTreeMap::new(),
            newest_sent: BTreeMap::new(),
            read_states_sent: BTreeMap::new(),
            gaps_sent: BTreeMap::new(),
            unloaded_sent: BTreeMap::new(),
            recovery_epochs: BTreeMap::new(),
            files_sent: BTreeMap::new(),
            threads_sent: BTreeMap::new(),
            quotes_sent: BTreeMap::new(),
            origins_sent: BTreeMap::new(),
            marks_sent: BTreeMap::new(),
            urgent_sent: BTreeMap::new(),
            urgent_from: BTreeMap::new(),
            marking: None,
            reactions_sent: BTreeMap::new(),
            pins_sent: BTreeMap::new(),
            room_settings_sent: BTreeMap::new(),
            sections: Default::default(),
            last_used: Instant::now(),
            next_here: Instant::now(),
            presence_known: 0,
            next_hours: Instant::now(),
            hours_known: 0,
            next_pictures: Instant::now(),
            pictures_known: 0,
            writing_sent: Default::default(),
            receipts_sent: None,
            reports_sent: None,
            waiting_sent: Vec::new(),
            suggestions_sent: None,
            links: Links::default(),
            polls_known: BTreeMap::new(),
            poll_names: None,
            looking: None,
            waited: false,
            caught_up: BTreeMap::new(),
            directs_sent: None,
            details_sent: None,
            teams_sent: None,
            shared_sent: None,
            archived_sent: None,
            posting_sent: None,
            kept_sent: None,
            saved_sent: None,
            saved_requested: false,
            activity_filter: None,
            activity_badge_sent: None,
            activity_sent: None,
            activity_polling: false,
            archive_sent: BTreeMap::new(),
            times_sent: BTreeMap::new(),
            continued_sent: BTreeMap::new(),
            calendar_weeks: None,
            meeting_changes_seen: 0,
            guest_lobbies_seen: BTreeMap::new(),
            open_guest_lobby: None,
            open_notes: None,
            open_tab: None,
            tabs_sent: None,
            to_self: inputs.clone(),
            devices: sound,
            in_call: None,
            held: Vec::new(),
            ringing: Vec::new(),
            hand_over: None,
            rung_sent: BTreeMap::new(),
            calls_entered: 0,
            call_reports: Vec::new(),
            sound: None,
            muted: false,
            credential: None,
            next_sound: None,
            sound_wait: SOUND_RETRY,
            next_call_turn: Instant::now(),
            next_heartbeat: Instant::now(),
            crypto: None,
            security_sent: None,
            calls_sent: BTreeMap::new(),
            guests_sent: BTreeMap::new(),
            call_now: None,
            next_poll: Instant::now(),
            polls: 0,
            retry,
            not_resumed: 0,
            transfers: Transfers::default(),
            call_had_turn: false,
            keeper,
            ticket,
            browser,
            certificates,
            next_renewal: Instant::now(),
            ends_sent: None,
            app,
            app_sent: None,
            look: LookHash::default(),
            next_look_check: Instant::now(),
            packages,
            fetch: None,
            fetch_lost: 0,
            settled: None,
            package_sent: PackageNews::Gone,
            next_app_check: Instant::now(),
        };
        let thread = thread::Builder::new().name("crewcraft-connection".into()).spawn(move || run.run(&input_queue))?;
        Ok((Self { inputs: Some(inputs), shared, thread: Some(thread), sound: devices }, event_queue))
    }

    /// Sign in with fresh credentials, replacing any current session. False if the worker has stopped.
    pub fn sign_in(&self, credentials: Credentials) -> bool {
        self.input(Input::SignIn(credentials))
    }

    /// Sign in through the server's external identity provider (task T611h), replacing any current session: the
    /// worker opens the provider's page in the browser and reports `WaitingForBrowser`, then `SignedIn` or `Failed`.
    /// `email` names the person this device is enrolled for. False if the worker has stopped.
    pub fn sign_in_external(&self, email: &str) -> bool {
        // Cleared here, not on the worker's thread, so a cancel right after this call is never lost.
        self.shared.cancel.store(false, Ordering::Release);
        self.input(Input::SignInExternal(email.to_owned()))
    }

    /// Stop waiting for the browser in an external sign-in (task T611h): the worker reports `Failed(Cancelled)`. A
    /// code the browser already handed back is not used. Nothing happens when no sign-in is waiting.
    pub fn cancel_sign_in(&self) {
        self.shared.cancel.store(true, Ordering::Release);
    }

    /// Hand a command from the window to the worker. `Sync` also makes that room the open room. False if the worker
    /// has stopped.
    pub fn send(&self, command: Command) -> bool {
        self.input(Input::Command(command))
    }

    /// Count every use of the computer as a use of this app from now on (task T482): ask `idle` every `look`, on a thread of
    /// its own, since the system may take its time to answer.
    pub fn follow_use(&self, look: Duration, idle: impl Fn() -> Option<Duration> + Send + 'static) -> io::Result<()> {
        let Some(inputs) = self.inputs.clone() else { return Ok(()) };
        let shared = self.shared.clone();
        let used = move || inputs.send(Input::Command(Command::InUse)).is_ok();
        let watch = move || crate::computer_use::watch(look, idle, || !shared.stopped(), used);
        thread::Builder::new().name("crewcraft-in-use".into()).spawn(watch).map(|_| ())
    }

    /// How the person says what to share, for an app without a window (task T460). The system may take a moment.
    pub fn screens(&self) -> Result<ScreensOffered, DeviceTrouble> {
        self.sound.as_ref().map_or(Err(DeviceTrouble::Missing), |desk| desk.devices().screens(false))
    }

    /// Upload `path`, a copy made only for this, to attach to a post in `room`, and remove the copy whatever came of it
    /// (task T429). False if the worker has stopped.
    pub fn attach_copy(&self, room: String, path: std::path::PathBuf) -> bool {
        self.send_copy(room, path, None)
    }

    /// As `attach_copy`, or, with `put`, for the library of `room` (task T542).
    pub fn send_copy(&self, room: String, path: std::path::PathBuf, put: Option<Put>) -> bool {
        self.input(Input::AttachCopy { room, path, put })
    }

    /// Make the copy at `path` the person's profile picture, and remove it (task T561). False if the worker has stopped.
    pub fn picture_copy(&self, path: std::path::PathBuf) -> bool {
        self.input(Input::PictureCopy(path))
    }

    /// Show `folder` of the library of `room` in `manager`, and the libraries of all rooms with it, until the person signs out,
    /// asks for `library::Ask::ShutFolders`, or the worker ends (task T550). False if the worker has stopped.
    pub fn open_folder(&self, room: String, folder: u32, manager: Arc<dyn FileManager>) -> bool {
        self.input(Input::OpenFolder { room, folder, manager })
    }

    /// Send `feedback`, with `picture` made a file (task T506). `Event::FeedbackAnswered` answers. False if the worker has
    /// ended.
    pub fn send_feedback(&self, feedback: Feedback, picture: Option<Arc<ColorImage>>) -> bool {
        self.input(Input::Feedback { feedback, picture })
    }

    /// Upload `picture` to `room` as a PNG file called `name`, to attach to a post there (task T472). False if the worker has
    /// stopped.
    pub fn attach_picture(&self, room: String, name: String, picture: Arc<ColorImage>) -> bool {
        self.input(Input::AttachPicture { room, name, picture })
    }

    /// Upload `file`, which only this app has, to `room` as `name`, to attach to a post there (task T567). False if the worker
    /// has stopped.
    pub fn attach_bytes(&self, room: String, name: String, file: Vec<u8>) -> bool {
        self.input(Input::AttachBytes { room, name, file })
    }

    /// End the session. Followed rooms are kept for the next sign-in. False if the worker has stopped.
    pub fn sign_out(&self) -> bool {
        self.input(Input::SignOut)
    }

    fn input(&self, input: Input) -> bool {
        self.inputs.as_ref().is_some_and(|inputs| inputs.send(input).is_ok())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.close();
        if let Some(inputs) = self.inputs.take() {
            let _ = inputs.send(Input::Stop);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How often in a row the server may close the connection, or answer with something else, when asked to reopen a session,
/// before the app takes it for a server that cannot. One that is just stopping or starting does it once or twice.
const RESUME_TRIES: u32 = 3;

struct Retry {
    at: Instant,
    wait: Duration,
}

struct Run {
    endpoint: ServerEndpoint,
    device: Arc<dyn ResolvesClientCert>,
    config: WorkerConfig,
    events: Sender<Event>,
    wake: Box<dyn Fn() + Send>,
    shared: Arc<Shared>,
    /// The window dropped the event receiver.
    gone: bool,
    session: Option<SignedInSession>,
    me: String,
    /// How many rooms the person was told are left out (task T354): a reconnection does not say it again.
    left_out_told: usize,
    /// What the window was told the person may not do (T656).
    barred: Barred,
    open: Option<String>,
    /// The rooms whose conversations are in windows of their own (task T634).
    beside: BTreeSet<String>,
    followed: BTreeSet<String>,
    /// The followed rooms that have synced: the server refusing one of these means the person is no longer in it
    /// (task T319a).
    synced: BTreeSet<String>,
    /// Rooms the person is no longer in, until the server lists one again or they make or open it (task T319a). A
    /// command for one of them, sent before the window heard, does not follow it again.
    left: BTreeSet<String>,
    /// Every room the server last listed, also those past `MAX_FOLLOWED` (task T319a).
    listed: BTreeSet<String>,
    /// The room whose Members pane is open, and who was last said to be in it (task T319b).
    members_open: Option<(String, Option<Told>)>,
    /// The library on the window (task T542).
    library: crate::library_desk::Shown,
    /// The libraries in the computer's file manager, and whether it took them (task T550).
    folders: Option<(Folders, bool)>,
    /// Whether the person may delete what others wrote, by room, as last said (task T477). A room is asked about once
    /// it is open, and again after a line in it that may be about the person's role.
    moderates: BTreeMap<String, bool>,
    /// What the server's stamps said of each room just before it was last read to its end without a failure (task
    /// T354): while they say the same, reading the room again would bring nothing new.
    read_at: BTreeMap<String, (u64, u64)>,
    /// The open room's last snapshot sent, per room.
    shown: BTreeMap<String, Vec<Shown>>,
    /// The highest message cursor shown while each room was open.
    seen: BTreeMap<String, u64>,
    /// The last unread count sent, per room.
    unread: BTreeMap<String, u32>,
    /// By room, the cursor of the newest message `Event::Newest` was sent for, or that the room held when it was
    /// first read (T348). A room the person is put in later starts at 0, so what it holds is news.
    newest_sent: BTreeMap<String, u64>,
    read_states_sent: BTreeMap<String, ReadState>,
    gaps_sent: BTreeMap<String, GapNotice>,
    /// The last unloaded ranges sent, per room (task T353).
    unloaded_sent: BTreeMap<String, Vec<Unloaded>>,
    recovery_epochs: BTreeMap<String, u64>,
    /// The last attachments sent, per room (task T330e).
    files_sent: BTreeMap<String, Vec<(u64, Vec<crewcraft_proto::push::AttachedFile>)>>,
    /// The last threads sent, per room (task T340b).
    threads_sent: BTreeMap<String, Vec<(u64, u64)>>,
    /// The last quotes sent, per room (task T342b).
    quotes_sent: BTreeMap<String, Vec<(u64, QuoteLine)>>,
    /// The last marks sent, per room; the last urgent message sent; the head each room had when it was first read, so what
    /// is past it is new; and the mark of the message being posted (task T441).
    marks_sent: BTreeMap<String, Vec<(u64, Importance)>>,
    urgent_sent: BTreeMap<String, Option<u64>>,
    urgent_from: BTreeMap<String, u64>,
    marking: Option<Importance>,
    /// The last origins of forwarded messages sent, per room (task T440).
    origins_sent: BTreeMap<String, Vec<(u64, Origin)>>,
    /// The call this app is in, `(room, call)`, and when its next heartbeat is due (task T360a2).
    in_call: Option<(String, u64)>,
    next_heartbeat: Instant,
    /// The calls on hold (task T649).
    held: Vec<HeldCall>,
    /// Who this person rings into the call this app is in (task T650).
    ringing: Vec<String>,
    /// This person leaves the call once this one and somebody else are in it (task T650).
    hand_over: Option<String>,
    /// The call and the number of the last ring that was told, by room (task T650).
    rung_sent: BTreeMap<String, (u64, u64)>,
    /// The call's sound (task T451): what reports to this thread, the devices, how many calls were entered (the number
    /// of this one), the running sound, whether the person is muted, and the credential for the offer being made.
    to_self: Sender<Input>,
    devices: Option<Arc<CallDesk>>,
    calls_entered: u64,
    /// How the sound of calls was, that the server has not heard yet: whose, which call, and what (task T580).
    call_reports: Vec<(String, u64, CallReport)>,
    sound: Option<CallSound>,
    muted: bool,
    credential: Option<Vec<u8>>,
    /// When a session with the media server is tried again, and how long after the next failure.
    next_sound: Option<Instant>,
    sound_wait: Duration,
    /// When the room of the call is read next.
    next_call_turn: Instant,
    /// This app's keys for the call it is in, and what was last said about them (task T360d3).
    crypto: Option<crewcraft_call_crypto::CallCrypto>,
    security_sent: Option<(u64, u64, Vec<String>)>,
    /// The last `Event::CallNow` of the call this app is in (task T510).
    call_now: Option<CallNow>,
    /// The last calls state sent, per room (task T360a2).
    calls_sent: BTreeMap<String, RoomCalls>,
    /// The last `Event::CallGuests` by room, when somebody was in it.
    guests_sent: BTreeMap<String, BTreeMap<String, String>>,
    /// The last archive times sent, per archive room (task T350d2).
    archive_sent: BTreeMap<String, Vec<(u64, u64)>>,
    /// The message times last sent to the window for each other room (task T439).
    times_sent: BTreeMap<String, Vec<(u64, u64)>>,
    /// The last continuation lines sent, per room (task T352).
    continued_sent: BTreeMap<String, Vec<(u64, String, String)>>,
    /// The calendar week the window shows, in weeks from this one, once it has asked for one (task T370b).
    calendar_weeks: Option<i64>,
    /// The session's meeting line count when the calendar was last read (task T370b2).
    meeting_changes_seen: u64,
    guest_lobbies_seen: BTreeMap<String, GuestLobbyState>,
    /// The room and meeting of the staff lobby currently open in the window.
    open_guest_lobby: Option<(String, u64)>,
    /// The notes the window shows (task T558).
    open_notes: Option<OpenNotes>,
    /// The notes of a tab the window shows (task T645).
    open_tab: Option<OpenTab>,
    /// The tabs last sent, and of which room.
    tabs_sent: Option<(String, crewcraft_proto::tabs::Tabs)>,
    /// The last reactions sent, per room (task T341b).
    reactions_sent: BTreeMap<String, crewcraft_ui_model::RoomReactions>,
    /// Pin metadata is sent even when the room's message snapshot stays unchanged (T343).
    pins_sent: BTreeMap<String, Option<PinnedMessage>>,
    /// The person's own room settings last sent, per room (T346).
    room_settings_sent: BTreeMap<String, crewcraft_proto::room_settings::RoomSettings>,
    /// The person's own sections of their room list with their revision, as last read (T447).
    sections: (u64, Vec<Section>),
    /// When the person last used this app, when the server is next told so, and its cursor for who is there (T481).
    last_used: Instant,
    next_here: Instant,
    presence_known: u64,
    /// When people's working hours are asked for next, and the cursor of the last answer in this session; 0: none yet.
    next_hours: Instant,
    hours_known: u64,
    /// When to ask who has a profile picture again, and the cursor of the list the window has.
    next_pictures: Instant,
    pictures_known: u64,
    /// The links in the open room's messages (T579).
    links: Links,
    /// By room on the screen, the version of the server's answer in the last `Event::Polls` (T488).
    polls_known: BTreeMap<String, u64>,
    /// The poll whose names the window shows.
    poll_names: Option<(String, u64)>,
    /// The last `Event::Waiting` (T487).
    waiting_sent: Vec<Waiting>,
    /// The last `Event::Suggestions` on this connection (T553).
    suggestions_sent: Option<Vec<Suggested>>,
    /// The last `Event::Reports` (T486).
    reports_sent: Option<Reports>,
    /// The last `Event::Receipts` (T485).
    receipts_sent: Option<(String, Receipts)>,
    /// The last `Event::Writing` (T483).
    writing_sent: (String, Vec<String>),
    /// The room whose end is in front of the person, and the newest message the window drew there (T484).
    looking: Option<(String, u64)>,
    /// Whether the unread messages of the room in front of the person were kept back in the last poll.
    waited: bool,
    /// By room, the revision of the person's read position at which nothing there was unread. Another one with unread
    /// messages means that somebody, here or on another device, marked them unread.
    caught_up: BTreeMap<String, u64>,
    /// What the last `Directs` said, on this connection (task T318).
    directs_sent: Option<BTreeMap<String, String>>,
    /// What the last `RoomDetails` said, on this connection (task T319c).
    details_sent: Option<BTreeMap<String, (String, String)>>,
    /// What the last `Teams` said, on this connection (task T534).
    teams_sent: Option<(bool, Vec<Team>)>,
    /// The shared channels as last said (task T539).
    shared_sent: Option<(bool, Vec<SharedChannel>)>,
    /// What the last `ArchivedRooms` said, on this connection (task T509).
    archived_sent: Option<BTreeSet<String>>,
    /// What the last `Posting` said, on this connection (task T521).
    posting_sent: Option<BTreeMap<String, crewcraft_proto::posting::Rule>>,
    /// What the last `KeptRooms` said, on this connection (task T639).
    kept_sent: Option<BTreeMap<String, u32>>,
    saved_sent: Option<Vec<crewcraft_proto::request::SavedMessage>>,
    /// Refresh personal bookmarks after the window first opens or changes the saved list (T343).
    saved_requested: bool,
    activity_filter: Option<ActivityFilter>,
    activity_badge_sent: Option<ActivitySnapshot>,
    activity_sent: Option<(ActivityFilter, ActivitySnapshot)>,
    activity_polling: bool,
    next_poll: Instant,
    /// Polls since the server was last asked which rooms the person is in (task T317).
    polls: u32,
    retry: Option<Retry>,
    keeper: Box<dyn TicketKeeper>,
    /// The current session's resume ticket (task T240).
    ticket: Option<ResumeTicket>,
    /// How often in a row the server closed the connection instead of answering the ticket.
    not_resumed: u32,
    /// Files on their way (task T527), and whether the call had the last turn between their parts.
    transfers: Transfers,
    call_had_turn: bool,
    browser: Browser,
    /// The device's certificate renewal, and when the worker next looks whether one is due (task T242b).
    certificates: Box<dyn CertificateKeeper>,
    next_renewal: Instant,
    /// The last `Event::CertificateEnds` (task T242d).
    ends_sent: Option<(i64, bool)>,
    /// What this app runs on and its version (`Installed::app`), what the server last said of it in this session,
    /// and when the worker next asks (task T413b).
    app: Option<(String, String)>,
    app_sent: Option<Option<crewcraft_proto::app_update::Offer>>,
    next_app_check: Instant,
    /// The hash of the look that `Event::ServerLook` told last in this session, and when to ask for another (task T653).
    look: LookHash,
    next_look_check: Instant,
    /// What this app can take of its newer version, that on its way, and how often in a row its connection was lost; the
    /// version there is nothing more to do for; and what `Event::AppPackage` said last (task T599).
    packages: Option<Place>,
    fetch: Option<Fetch>,
    fetch_lost: u32,
    settled: Option<String>,
    package_sent: PackageNews,
}

/// Fresh random bytes for the external sign-in's PKCE verifier and state.
fn random_bytes() -> [u8; 32] {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

/// The external sign-in's two server calls over the worker's endpoint and device (task T611h). Each connection is
/// registered with `Shared`, so dropping the worker ends it at once.
struct Via<'a> {
    endpoint: &'a ServerEndpoint,
    device: &'a Arc<dyn ResolvesClientCert>,
    shared: &'a Shared,
    email: &'a str,
}

/// A call on hold (task T649): the person is in it, this app says so, and keeps its keys.
struct HeldCall {
    room: String,
    call: u64,
    crypto: Option<crewcraft_call_crypto::CallCrypto>,
    /// Whether the person was muted in it.
    muted: bool,
    next_heartbeat: Instant,
}

impl HeldCall {
    fn is(&self, room: &str, call: u64) -> bool {
        self.room == room && self.call == call
    }
}

/// Publish and seal what the server's view of `call` asks for, and open what was sealed to this person. Whether another
/// device of theirs has taken the call; `None` when its keys could not be read.
fn exchange_keys(session: &mut SignedInSession, crypto: &mut crewcraft_call_crypto::CallCrypto, room: &str, call: u64) -> Option<bool> {
    let (keys, boxes) = session.call_inputs(room, call);
    let sends = crypto.step(&keys, &boxes).ok()?;
    if crypto.replaced() {
        return Some(true);
    }
    for send in sends {
        let room = room.to_owned();
        let request = match send {
            crewcraft_call_crypto::Send::Publish(public) => crewcraft_proto::request::Request::CallKey { room, call, public },
            crewcraft_call_crypto::Send::Seal { to, kid, sealed } => crewcraft_proto::request::Request::CallSeal { room, call, to, kid, sealed },
        };
        // A refusal (someone left meanwhile) is settled by the next step; a lost connection by the retry.
        let _ = session.call_send(request);
    }
    Some(false)
}

impl ExternalServer for Via<'_> {
    type Session = SignedInSession;

    fn begin(&self) -> Result<Option<ExternalStart>, LabError> {
        let mut connection = self.endpoint.connect(self.device.clone())?;
        self.shared.set_socket(connection.interrupt.take());
        let start = self.endpoint.begin_external_over(connection.transport);
        self.shared.set_socket(None);
        start
    }

    fn finish(&self, code: &str, verifier: &str, redirect_uri: &str) -> Result<SignedInSession, LabError> {
        let mut connection = self.endpoint.connect(self.device.clone())?;
        self.shared.set_socket(connection.interrupt.take());
        self.endpoint.finish_external_over(connection.transport, self.email, code, verifier, redirect_uri)
    }
}

impl Run {
    fn run(mut self, inputs: &Receiver<Input>) {
        self.certificate_ends(true);
        while !self.gone && !self.shared.stopped() {
            if let Some(transfers) = self.transfers.news() {
                self.emit(Event::Transfers(transfers));
            }
            let fetching = self.fetch.is_some() && self.in_call.is_none();
            let moving = self.session.is_some() && (fetching || !self.transfers.is_empty());
            let due = match self.session {
                Some(_) if moving => Some(Instant::now()),
                Some(_) if self.in_call.is_some() => Some(self.next_poll.min(self.next_call_turn)),
                Some(_) => Some(self.next_poll),
                None => self.retry.as_ref().map(|retry| retry.at),
            };
            let input = match due {
                None => match inputs.recv() {
                    Ok(input) => Some(input),
                    Err(_) => break,
                },
                Some(at) => match inputs.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(input) => Some(input),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
            };
            match input {
                Some(Input::SignIn(credentials)) => self.sign_in(&credentials),
                Some(Input::SignInExternal(email)) => self.sign_in_external(&email),
                Some(Input::Command(Command::Sync { room })) => self.open_room(room),
                Some(Input::Command(Command::Read { room })) => self.read_room(room),
                Some(Input::Command(Command::LoadOlder { room, range, oldest })) => self.load_older(&room, range, oldest),
                Some(Input::Command(Command::LoadAround { room, target })) => self.load_around(&room, target),
                Some(Input::Command(Command::MarkUnread { room, target })) => self.mark_unread(room, target),
                Some(Input::Command(Command::SetRoomSetting { room, setting, on })) => self.set_room_setting(room, setting, on),
                Some(Input::Command(Command::EditSections { edit })) => self.edit_sections(&edit),
                Some(Input::Command(Command::ListDevices)) => self.list_devices(""),
                Some(Input::Command(Command::EndDevice { end })) => self.end_device(end),
                Some(Input::Command(Command::InviteDevice { code })) => self.invite_device(code),
                Some(Input::Command(Command::ListVersions { room, target })) => self.list_versions(room, target),
                Some(Input::Command(Command::ListCalls { missed, before })) => self.list_calls(missed, before),
                Some(Input::Command(Command::InUse)) => self.in_use(),
                Some(Input::Command(Command::Looking { at })) => {
                    self.looking = at;
                    if let Some((room, _)) = self.looking.clone() {
                        self.read_along(&room);
                        if !self.about_to_be_read(&room) {
                            self.publish_read_state(&room, false);
                        }
                    }
                }
                Some(Input::Command(Command::Beside { rooms })) => self.show_beside(rooms),
                Some(Input::Command(Command::Writing { room })) => {
                    self.in_use();
                    if self.open.as_ref() == Some(&room) {
                        self.ask_writing(true);
                    } else if self.beside.contains(&room) {
                        self.write_beside(&room);
                    }
                }
                Some(Input::Command(Command::Find(ask))) => self.find(ask),
                Some(Input::Command(Command::Administer(act))) => self.administer(act),
                Some(Input::Command(Command::LookInto(ask))) => self.look_into(ask),
                Some(Input::Command(Command::FindFiles(ask))) => self.find_files(ask),
                Some(Input::Command(Command::Library(ask))) => self.library(ask),
                Some(Input::Command(Command::Stickers(ask))) => self.stickers(ask),
                Some(Input::Command(Command::Tabs(ask))) => self.tabs(ask),
                Some(Input::Command(Command::PostPoll { room, poll })) => self.post_poll(room, poll),
                Some(Input::Command(Command::Vote { room, cursor, choices })) => {
                    self.change_poll(|session| session.vote(&room, cursor, choices));
                }
                Some(Input::Command(Command::ClosePoll { room, cursor })) => self.change_poll(|session| session.close_poll(&room, cursor)),
                Some(Input::Command(Command::PollNames { room, cursor })) => {
                    self.poll_names = cursor.map(|cursor| (room, cursor));
                    self.polls_known.clear();
                    self.ask_polls();
                }
                Some(Input::Command(Command::SendLater { draft })) => self.send_later(draft, None),
                Some(Input::Command(Command::SendRepeatedly { draft, repeat })) => self.send_later(draft, Some(repeat)),
                Some(Input::Command(Command::Waiting { act })) => self.waiting(act),
                Some(Input::Command(Command::Report { room, target, reason })) => self.report(&room, target, &reason),
                Some(Input::Command(Command::HandleReport { handle, number })) => self.handle_report(handle, number),
                Some(Input::Command(Command::SetReceipts { on })) => self.ask_receipts(Some(on)),
                Some(Input::Command(Command::SetAbsence { absence })) => self.set_absence(absence),
                Some(Input::Command(Command::SetWorkHours { hours })) => self.set_work_hours(hours),
                Some(Input::Command(Command::Directory(ask))) => self.directory(ask),
                Some(Input::Command(Command::ShowPicture { person })) => self.show_picture(person),
                Some(Input::Command(Command::SetPicture { path })) => self.set_picture(path.map_or(Ok(Vec::new()), |path| picture_at(&path))),
                Some(Input::Command(Command::ReadTheme { path })) => self.emit(Event::ThemeRead(crate::look_file::theme_at(&path))),
                Some(Input::Command(Command::ReadLogo { path })) => self.emit(Event::LogoRead(crate::look_file::logo_at(&path))),
                Some(Input::PictureCopy(path)) => {
                    // The copy goes here, before the window hears what came of it.
                    let picture = picture_at(&OwnCopy(path).0);
                    self.set_picture(picture);
                }
                Some(Input::Command(Command::SetStatus { choice, text, minutes })) => self.set_status(choice, &text, minutes),
                Some(Input::Command(Command::Post { room, text })) => self.post(room, text),
                Some(Input::Command(Command::Edit { room, target, text })) => self.edit(room, target, text),
                Some(Input::Command(Command::Delete { room, target })) => self.change(room, |session, room| session.delete(room, target)),
                Some(Input::Command(Command::Search { query })) => self.search(query),
                Some(Input::Command(Command::ListFiles)) => self.list_files(),
                Some(Input::Command(Command::ListSaved)) => {
                    self.saved_requested = true;
                    self.refresh_saved(true);
                }
                Some(Input::Command(Command::ListActivity { filter })) => {
                    self.activity_filter = (filter != ActivityFilter::Badge).then_some(filter);
                    self.activity_polling = true;
                    self.refresh_activity(true, filter != ActivityFilter::Badge);
                }
                Some(Input::Command(Command::MarkActivitySeen { through })) => self.mark_activity_seen(through),
                Some(Input::Command(Command::Pin { room, target, on })) => self.pin_message(room, target, on),
                Some(Input::Command(Command::SaveMessage { room, target, on })) => self.save_message(room, target, on),
                Some(Input::Command(Command::Preview { file, size })) => {
                    if self.session.is_some() && (1..=crewcraft_ui_model::MAX_VIEW_BYTES).contains(&size) {
                        self.transfers.preview(file, size);
                    } else {
                        // It is shown as the file chip it already is.
                        self.emit(Event::Preview { file, bytes: Vec::new() });
                    }
                }
                Some(Input::Command(Command::StopTransfer { transfer })) => self.stop_transfer(transfer),
                Some(Input::Command(Command::Attach { room, path })) => self.send_file(room, None, From::Path(path)),
                Some(Input::AttachCopy { room, path, put }) => self.send_file(room, put, From::Copy(OwnCopy(path))),
                Some(Input::AttachPicture { room, name, picture }) => self.send_file(room, None, From::Picture(name, picture)),
                Some(Input::AttachBytes { room, name, file }) => self.send_file(room, None, From::Bytes(name, file)),
                Some(Input::Feedback { feedback, picture }) => self.send_feedback(feedback, picture.as_deref()),
                Some(Input::Command(Command::Reply { room, parent, text })) => self.reply(room, parent, text),
                Some(Input::Command(Command::Quote { room, quoted, text, files })) => self.quote(room, quoted, text, files),
                Some(Input::Command(Command::Forward { from, cursor, to })) => self.forward(from, cursor, to),
                Some(Input::Command(Command::Marked { importance, post })) => self.marked(importance, *post),
                Some(Input::Command(Command::CallStart { room, video })) => self.call_start(room, video),
                Some(Input::Command(Command::CallJoin { room, call })) => self.call_join(room, call),
                Some(Input::Command(Command::CallLeave { room, call })) => self.call_leave(room, call),
                Some(Input::Command(Command::CallHold { then })) => {
                    if self.hold_call()
                        && let Some((room, call)) = then
                    {
                        self.call_join(room, call);
                    }
                }
                Some(Input::Command(Command::CallRing { person, new_room, leave })) => self.call_ring(person, new_room, leave),
                Some(Input::Command(Command::CallMute { on })) => {
                    if on || self.may_in_call(call_roles::SPEAK) {
                        self.mute(on);
                    }
                }
                Some(Input::Command(Command::CallAct { act })) => self.call_act(act),
                Some(Input::Command(Command::CallCamera { on })) => {
                    if (!on || self.may_in_call(call_roles::SHOW))
                        && let Some(sound) = &self.sound
                    {
                        sound.order(Order::Camera(on));
                    }
                }
                Some(Input::Command(Command::CallOtherCamera)) => {
                    if let Some(sound) = &self.sound {
                        sound.order(Order::OtherCamera);
                    }
                }
                Some(Input::Command(Command::CallScreen { share })) => {
                    if (share.is_none() || self.may_in_call(call_roles::SHARE))
                        && let Some(sound) = &self.sound
                    {
                        sound.order(Order::Screen(share));
                    }
                }
                Some(Input::Sound(of, report)) if of == self.calls_entered => self.sound_report(report),
                Some(Input::Sound(..)) => {}
                Some(Input::Stop) => break,
                Some(Input::Command(Command::React { room, target, reaction, on })) => {
                    self.change(room, |session, room| session.react(room, target, reaction, on));
                }
                Some(Input::Command(Command::PostFiles { room, text, files })) => self.post_files(room, text, files),
                Some(Input::Command(Command::Save { file, size, name, to })) => self.save(file, size, name, to),
                Some(Input::Command(Command::Continue { archive })) => self.continue_archive(archive),
                Some(Input::Command(Command::FindPeople { query })) => self.find_people(query),
                Some(Input::Command(Command::CreateRoom { name, people })) => self.create_room(&New::Room, &name, &people),
                Some(Input::Command(Command::CreateTeam { name, people })) => self.create_room(&New::Team, &name, &people),
                Some(Input::Command(Command::CreateTeamLike { name, people, like })) => self.create_room(&New::TeamLike(like), &name, &people),
                Some(Input::Command(Command::AddChannel { team, name, private })) => {
                    self.create_room(&New::Channel { team, private }, &name, &[]);
                }
                Some(Input::Command(Command::OpenDirect { person })) => self.open_direct(&person),
                Some(Input::Command(Command::ShowMembers { room })) => self.show_members(room),
                Some(Input::Command(Command::ListMentionable { room })) => self.list_mentionable(room),
                Some(Input::Command(Command::ChangeMember { room, person, change, seen })) => self.change_member(room, person, change, seen),
                Some(Input::Command(Command::ShareChannel { room, team, on })) => self.share_channel(room, team, on),
                Some(Input::Command(Command::DescribeRoom { room, what, text })) => self.describe_room(room, what, &text),
                Some(Input::Command(Command::ListMeetings { weeks })) => {
                    self.calendar_weeks = Some(weeks);
                    self.refresh_meetings();
                }
                Some(Input::Command(Command::SaveMeeting { room, meeting, version, start_ms, duration, title, agenda })) => {
                    self.save_meeting(MeetingSave { room, meeting, version, start_ms, duration, title, agenda }, false);
                }
                Some(Input::Command(Command::CancelMeeting { room, meeting, version })) => self.cancel_meeting(&room, meeting, version),
                Some(Input::Command(Command::MeetingFile { meeting, place, to })) => {
                    let to = to.or_else(|| downloads_path(&crewcraft_client_core::invitation::file_name(&meeting.title)));
                    self.write_meetings(&[meeting], &place, to);
                }
                Some(Input::Command(Command::SeriesFile { meeting, place, to })) => self.save_series(&meeting, &place, to),
                Some(Input::Command(Command::Notes { meeting })) => {
                    self.open_notes = Some(OpenNotes { meeting, known: None, asked: Instant::now() });
                    self.read_notes();
                }
                Some(Input::Command(Command::SaveNotes { meeting, version, text })) => self.save_notes(meeting, version, text),
                Some(Input::Command(Command::CloseNotes)) => self.open_notes = None,
                Some(Input::Command(Command::Answers { act })) => self.answers(act),
                Some(Input::Command(Command::Venues { ask })) => self.venues(ask),
                Some(Input::Command(Command::FreeTimes { ask })) => self.free_times(ask),
                Some(Input::Command(Command::Series { act })) => {
                    self.series(act);
                    self.refresh_meetings();
                }
                Some(Input::Command(Command::MeetingRoles { room, meeting, act })) => self.meeting_roles(&room, meeting, act),
                Some(Input::Command(Command::Attendance { meeting })) => self.tell_attendance(meeting),
                Some(Input::Command(Command::AttendanceFile { title, attendance, to })) => {
                    let to = to.or_else(|| downloads_path(&crewcraft_desktop_ui::attendance_file_name(&title)));
                    self.emit(match crate::meeting_file::write_attendance(&attendance, to) {
                        Ok(path) => Event::Saved { opens: crate::saved_file::opens(&path), path },
                        Err(error) => Event::Failed(Problem::LocalFile(error.kind())),
                    });
                }
                Some(Input::Command(Command::JoinMeeting { room, meeting })) => {
                    let result = self.session.as_mut().map(|session| session.meeting_join(meeting));
                    self.entered_call(room, result);
                    self.refresh_meetings();
                }
                Some(Input::Command(Command::StartMeetingNow { room, title, duration, agenda })) => {
                    let save = MeetingSave { room, meeting: 0, version: 0, start_ms: wall_ms(), duration, title, agenda };
                    self.save_meeting(save, true);
                }
                Some(Input::Command(Command::GuestLobby(GuestCommand::SaveInvitation { invitation, to }))) => {
                    let to = to.or_else(|| downloads_path(&crewcraft_client_core::invitation::mail_name(&invitation.meeting.title)));
                    self.emit(match crate::meeting_file::write_invitation(&invitation, to) {
                        Ok(path) => Event::InvitationFile { path },
                        Err(error) => Event::Failed(Problem::LocalFile(error.kind())),
                    });
                }
                Some(Input::Command(Command::GuestLobby(action))) => self.guest_action(action),
                Some(Input::OpenFolder { room, folder, manager }) => self.open_folder(&room, folder, manager),
                Some(Input::FolderOpened(answer)) => self.folder_opened(answer),
                Some(Input::Step(step)) => {
                    // Without a session it is dropped, which tells the program that nobody can be asked.
                    if let Some(session) = self.session.as_mut() {
                        step(session);
                        // Programs can ask without a pause: messages and calls go on.
                        self.turn(moving);
                    }
                }
                Some(Input::SignOut) => {
                    self.retry = None;
                    self.members_open = None;
                    self.leave_libraries();
                    self.transfers.give_up();
                    let was_signed_in = self.session.is_some();
                    self.leave_calls();
                    self.end_session();
                    self.end_remote_session();
                    // Whoever signs in next starts from what the rooms hold then (T348).
                    self.newest_sent.clear();
                    self.urgent_from.clear();
                    if was_signed_in {
                        self.emit(Event::SignedOut);
                    }
                }
                None if self.session.is_some() => self.turn(moving),
                None => self.probe(),
            }
        }
        self.end_session();
    }

    /// What is due of messages, calls and files on their way; `moving` when there are files.
    fn turn(&mut self, moving: bool) {
        if Instant::now() < self.next_poll {
            // Over a slow connection both take long: they take turns.
            if moving && (self.call_had_turn || self.in_call.is_none() || Instant::now() < self.next_call_turn) {
                self.call_had_turn = false;
                self.transfer();
            } else {
                self.call_had_turn = true;
                self.call_turn();
            }
            return;
        }
        self.poll(false);
        if let Some(problem) = self.check_app().or_else(|| self.check_look()) {
            self.fail_connection(problem, true);
        }
        self.send_call_reports();
        self.renew_certificate();
    }

    fn emit(&mut self, event: Event) {
        // A message that was not sent comes back with its mark (task T441).
        if let (Event::PostFailed { room, .. }, Some(importance)) = (&event, self.marking) {
            let back = Event::MarkBack { room: room.clone(), importance };
            self.marking = None;
            self.emit(event);
            return self.emit(back);
        }
        if self.events.send(event).is_err() {
            self.gone = true;
        } else {
            (self.wake)();
        }
    }

    fn end_session(&mut self) {
        let had_session = self.session.is_some();
        self.session = None;
        self.read_at.clear();
        self.guest_lobbies_seen.clear();
        self.open_guest_lobby = None;
        self.activity_filter = None;
        self.activity_badge_sent = None;
        self.activity_sent = None;
        self.activity_polling = false;
        self.shared.set_socket(None);
        if had_session {
            self.emit(Event::ActivityReset);
            self.emit(Event::Presence(None));
            self.tell_writing(String::new(), Vec::new());
            self.emit(Event::GuestLobby(GuestUpdate::Available(false)));
        }
    }

    fn connect(&mut self) -> Result<Connection, Problem> {
        let mut connection = self.endpoint.connect(self.device.clone()).map_err(problem)?;
        self.shared.set_socket(connection.interrupt.take());
        Ok(connection)
    }

    fn sign_in(&mut self, credentials: &Credentials) {
        self.leave_calls();
        self.end_session();
        self.retry = None;
        let connection = match self.connect() {
            Ok(connection) => connection,
            Err(problem) => return self.fail_connection(problem, false),
        };
        self.emit(Event::Connected);
        match self.endpoint.sign_in_over(connection.transport, credentials) {
            Ok(session) => self.start_session(session, credentials.email()),
            Err(error) => self.fail_connection(problem(error), false),
        }
    }

    /// An external sign-in (task T611h): begin on one connection, the browser and its loopback redirect, finish on
    /// another. Problems the server causes are handled like a failed password sign-in; the others are only reported.
    fn sign_in_external(&mut self, email: &str) {
        self.leave_calls();
        self.end_session();
        self.retry = None;
        let outcome = {
            let via = Via { endpoint: &self.endpoint, device: &self.device, shared: &self.shared, email };
            let (events, wake, browser, shared) = (&self.events, &self.wake, &self.browser, &self.shared);
            let open = |url: &str| {
                browser(url)?;
                if events.send(Event::WaitingForBrowser).is_ok() {
                    wake();
                }
                Ok(())
            };
            run_unless(&via, random_bytes, open, BROWSER_TIMEOUT, &|| shared.cancelled())
        };
        let problem = match outcome {
            Ok(session) => return self.start_session(session, email),
            Err(FlowError::Server(error)) => {
                let problem = match problem(error) {
                    Problem::SignInRefused => Problem::ExternalRefused,
                    other => other,
                };
                return self.fail_connection(problem, false);
            }
            Err(FlowError::NotOffered) => Problem::ExternalNotOffered,
            Err(FlowError::Browser(_)) => Problem::Browser,
            Err(FlowError::Loopback(LoopbackError::Bind(_))) => Problem::NoRedirect,
            Err(FlowError::Loopback(LoopbackError::TimedOut)) => Problem::BrowserTimedOut,
            Err(FlowError::Loopback(LoopbackError::Provider(_))) => Problem::ProviderRefused,
            Err(FlowError::Loopback(LoopbackError::Cancelled)) => Problem::Cancelled,
        };
        self.emit(Event::Failed(problem));
    }

    /// Take over a session that was just signed in or resumed: keep its resume ticket, list the person's rooms, report
    /// `SignedIn` and poll.
    fn start_session(&mut self, mut session: SignedInSession, email: &str) {
        self.activity_filter = None;
        self.activity_badge_sent = None;
        self.activity_sent = None;
        self.activity_polling = session.activities();
        self.pins_sent.clear();
        self.moderates.clear();
        self.room_settings_sent.clear();
        self.directs_sent = None;
        self.details_sent = None;
        self.teams_sent = None;
        self.shared_sent = None;
        self.archived_sent = None;
        self.posting_sent = None;
        self.kept_sent = None;
        self.read_states_sent.clear();
        self.caught_up.clear();
        self.gaps_sent.clear();
        self.unloaded_sent.clear();
        self.quotes_sent.clear();
        self.tabs_sent = None;
        self.origins_sent.clear();
        self.marks_sent.clear();
        self.urgent_sent.clear();
        self.recovery_epochs.clear();
        self.saved_sent = None;
        self.saved_requested = false;
        self.guest_lobbies_seen.clear();
        self.open_guest_lobby = None;
        if let Some(ticket) = session.resume_ticket() {
            self.keeper.save(&ticket);
            self.ticket = Some(ticket);
        }
        let listed = match session.list_rooms() {
            Ok(listed) => listed,
            Err(error) => {
                let problem = problem(error);
                if problem.ends_session() {
                    return self.fail_connection(problem, false);
                }
                // A refusal leaves the session usable; carry on with the rooms already followed.
                self.emit(Event::Failed(problem));
                None
            }
        };
        // The person's own room settings arrive before SignedIn, so the first room list is already in their order.
        let settings = match session.list_room_settings() {
            Ok(settings) => settings.unwrap_or_default(),
            Err(error) => {
                let problem = problem(error);
                if problem.ends_session() {
                    return self.fail_connection(problem, false);
                }
                self.emit(Event::Failed(problem));
                Vec::new()
            }
        };
        // So do their sections of it (T447).
        let sections_offered = session.sections_offered();
        self.sections = match session.list_sections(0) {
            Ok(read) => read.unwrap_or_default(),
            Err(LabError::Chat(ChatError::Unsupported)) => Default::default(),
            Err(error) => {
                let problem = problem(error);
                if problem.ends_session() {
                    return self.fail_connection(problem, false);
                }
                self.emit(Event::Failed(problem));
                Default::default()
            }
        };
        let guests_offered = session.guest_meetings_offered();
        let creates_rooms = session.creates_rooms();
        let manages_members = session.manages_members();
        let quotes_offered = session.quotes_offered();
        let forwards_offered = session.forwards_offered();
        let marks_offered = session.marks_offered();
        let mentions_offered = session.mentions_offered();
        let mentions_only_offered = session.mentions_only_offered();
        let own_devices_offered = session.own_devices_offered();
        let device_codes = session.device_codes();
        let versions_offered = session.versions_offered();
        let call_history_offered = session.call_history_offered();
        let attendance_offered = session.attendance_offered();
        let meeting_roles_offered = session.meeting_roles_offered();
        let (series_offered, series_plans_offered) = (session.series_offered(), session.series_plans_offered());
        let (answers_offered, proposed_times_offered) = (session.answers_offered(), session.proposed_times_offered());
        let venues_offered = session.venues_offered();
        let (call_hold_offered, call_groups_offered) = (session.call_hold_offered(), session.call_groups_offered());
        let free_times_offered = session.free_times_offered();
        let notes_offered = session.notes_offered();
        let presence_offered = session.presence_offered();
        let absences_offered = session.absences_offered();
        let work_hours_offered = session.work_hours_offered();
        let directory_offered = session.directory_offered();
        let pictures_offered = session.pictures_offered();
        let writing_offered = session.writing_offered();
        let libraries_offered = session.libraries_offered();
        let stickers_offered = session.stickers_offered();
        let tabs_offered = session.tabs_offered();
        let any_reaction = session.any_reaction();
        let receipts_offered = session.receipts_offered();
        self.receipts_sent = None;
        let (reports_offered, later_offered) = (session.reports_offered(), session.later_offered());
        let repeats_offered = session.repeats_offered();
        let feedback_offered = session.feedback_offered();
        let polls_offered = session.polls_offered();
        let finds = session.finds();
        let administers = session.administers();
        let says_look = session.server_look_offered();
        let has_rules = session.rules_offered();
        let changes_groups = session.group_changes_offered();
        let looks_into = session.looks_into();
        let a_service_looks = session.a_service_looks();
        let teams_like = session.makes_teams_like();
        let pages_files = session.pages_files();
        self.links.start_over();
        self.polls_known.clear();
        // The window says again which rooms it shows.
        self.beside.clear();
        self.waiting_sent.clear();
        self.suggestions_sent = None;
        self.reports_sent = None;
        self.polls = 0;
        self.session = Some(session);
        // Whether this version may still be used comes before SignedIn, so the chat never shows first (task T413b).
        (self.app_sent, self.next_app_check) = (None, Instant::now());
        (self.look, self.next_look_check) = (LookHash::default(), Instant::now());
        if let Some(problem) = self.check_app() {
            return self.fail_connection(problem, false);
        }
        let same_person = self.me == email;
        if !same_person {
            self.transfers.give_up();
            self.left.clear();
            self.synced.clear();
            self.followed.clear();
            self.left_out_told = 0;
            self.members_open = None;
            self.leave_libraries();
        }
        self.me = email.to_owned();
        // The rooms this person's app had synced before the connection was lost that the whole list no longer has: they
        // left them or were taken out of them meanwhile (task T319a).
        let mut gone = Vec::new();
        if let Some(rooms) = listed {
            if same_person && rooms.len() < crewcraft_proto::request::MAX_ROOMS {
                gone = self.followed.iter().filter(|room| self.synced.contains(*room) && !rooms.contains(room)).cloned().collect();
            }
            self.adopt(rooms);
        }
        for row in settings {
            if self.followed.contains(&row.room) {
                self.room_settings_sent.insert(row.room.clone(), row.settings);
                self.emit(Event::RoomSettings { room: row.room, settings: row.settings });
            }
        }
        let rooms = self.followed.iter().cloned().collect();
        self.emit(Event::CreateRoomsOffered(creates_rooms));
        self.emit(Event::MembersOffered(manages_members));
        self.emit(Event::QuotesOffered(quotes_offered));
        self.emit(Event::ForwardOffered(forwards_offered));
        self.emit(Event::MarksOffered(marks_offered));
        self.emit(Event::MentionsOffered(mentions_offered));
        self.emit(Event::MentionsOnlyOffered(mentions_only_offered));
        self.emit(Event::OwnDevicesOffered(own_devices_offered));
        self.emit(Event::DeviceCodesOffered(device_codes));
        self.emit(Event::VersionsOffered(versions_offered));
        self.emit(Event::CallHistoryOffered(call_history_offered));
        self.emit(Event::AttendanceOffered(attendance_offered));
        self.emit(Event::MeetingRolesOffered(meeting_roles_offered));
        self.emit(Event::SeriesOffered(series_offered));
        self.emit(Event::SeriesPlansOffered(series_plans_offered));
        self.emit(Event::AnswersOffered(answers_offered));
        self.emit(Event::ProposedTimesOffered(proposed_times_offered));
        self.emit(Event::VenuesOffered(venues_offered));
        self.emit(Event::CallHoldOffered(call_hold_offered));
        self.emit(Event::CallGroupsOffered(call_groups_offered));
        self.emit(Event::FreeTimesOffered(free_times_offered));
        self.emit(Event::NotesOffered(notes_offered));
        self.emit(Event::PresenceOffered(presence_offered));
        self.emit(Event::AbsencesOffered(absences_offered));
        self.emit(Event::WorkHoursOffered(work_hours_offered));
        self.emit(Event::DirectoryOffered(directory_offered));
        self.emit(Event::PicturesOffered(pictures_offered));
        self.emit(Event::WritingOffered(writing_offered));
        self.emit(Event::ReceiptsOffered(receipts_offered));
        self.emit(Event::ReportsOffered(reports_offered));
        self.emit(Event::FeedbackOffered(feedback_offered));
        self.emit(Event::LaterOffered(later_offered));
        self.emit(Event::RepeatsOffered(repeats_offered));
        self.emit(Event::PollsOffered(polls_offered));
        self.emit(Event::FindOffered(finds));
        self.emit(Event::AdministrationOffered(administers));
        self.emit(Event::LookOffered(says_look));
        self.emit(Event::RulesOffered(has_rules));
        self.emit(Event::GroupChangesOffered(changes_groups));
        self.emit(Event::LookIntoOffered(looks_into));
        self.emit(Event::ServiceLooks(a_service_looks));
        self.emit(Event::TeamsLike(teams_like));
        self.emit(Event::FilePagesOffered(pages_files));
        self.emit(Event::Library(News::Offered(libraries_offered)));
        self.emit(Event::Stickers(stickers::News::Offered(stickers_offered)));
        self.emit(Event::Tabs(tabs::News::Offered(tabs_offered)));
        self.emit(Event::AnyReaction(any_reaction));
        self.presence_known = 0;
        self.hours_known = 0;
        self.pictures_known = 0;
        self.next_pictures = Instant::now();
        self.next_hours = Instant::now();
        self.next_here = Instant::now();
        self.emit(Event::Sections { offered: sections_offered, sections: self.sections.1.clone() });
        self.publish_directs();
        self.publish_details();
        self.emit(Event::SignedIn { email: self.me.clone(), rooms });
        let left_out = self.listed.len().saturating_sub(self.followed.len());
        if left_out > self.left_out_told {
            self.emit(Event::Failed(Problem::RoomsLeftOut(left_out)));
        }
        self.left_out_told = left_out;
        for room in gone {
            self.drop_room(&room);
        }
        self.refresh_barred(true);
        // An open Members pane shows what is so now: people may have changed while the connection was away.
        self.list_members(true);
        if guests_offered {
            self.emit(Event::GuestLobby(GuestUpdate::Available(true)));
        }
        self.poll(true);
    }

    /// Ask the server whether there is a newer version of this app, when it is time, and tell the window what changed
    /// (task T413b). A refusal leaves the last answer standing. Returns a problem that ends the session.
    fn check_app(&mut self) -> Option<Problem> {
        if Instant::now() < self.next_app_check {
            return None;
        }
        let (platform, version) = self.app.as_ref()?;
        let session = self.session.as_mut().filter(|session| session.app_update_offered())?;
        self.next_app_check = Instant::now() + APP_CHECK;
        match session.app_update(platform, version) {
            Ok(offer) => {
                let newest = offer.as_ref().map(|offer| offer.newest.clone());
                if self.app_sent.as_ref() != Some(&offer) {
                    self.app_sent = Some(offer.clone());
                    self.emit(Event::AppVersion(offer));
                }
                self.look_for_package(newest);
                None
            }
            Err(error) => Some(problem(error)).filter(|problem| problem.ends_session()),
        }
    }

    /// Ask the server how the organization wants the app to look, when it is time, and tell the app when that changed (task
    /// T653). Returns a problem that ends the session.
    fn check_look(&mut self) -> Option<Problem> {
        if Instant::now() < self.next_look_check {
            return None;
        }
        let session = self.session.as_mut().filter(|session| session.server_look_offered())?;
        self.next_look_check = Instant::now() + APP_CHECK;
        match session.server_look(self.look) {
            Ok(None) => None,
            Ok(Some((hash, look))) => {
                self.look = hash;
                self.emit(Event::ServerLook(Box::new(look)));
                None
            }
            Err(error) => Some(problem(error)).filter(|problem| problem.ends_session()),
        }
    }

    /// Begin to get the package of `newest`, the newer version there is, if this app can use one and the server may have it
    /// (task T599).
    fn look_for_package(&mut self, newest: Option<String>) {
        let (Some(place), Some((_, current))) = (&self.packages, &self.app) else { return };
        let Some(newest) = newest else {
            (self.fetch, self.settled) = (None, None);
            place.clear();
            return self.package_is(PackageNews::Gone);
        };
        let known = self.settled.as_ref() == Some(&newest) || self.fetch.as_ref().is_some_and(|fetch| fetch.version == newest);
        if known || !self.session.as_ref().is_some_and(SignedInSession::app_packages_offered) {
            return;
        }
        (self.fetch, self.fetch_lost) = (Fetch::new(place, current, &newest), 0);
        if self.fetch.is_some() {
            self.package_is(PackageNews::Coming(0));
        }
    }

    /// One part of the app's newer version (task T599). What is refused now is asked for again at the next `check_app`.
    fn fetch_package(&mut self) {
        let (Some(session), Some(fetch)) = (self.session.as_mut(), self.fetch.as_mut()) else { return };
        let stop = match fetch.step(session) {
            Ok(news) => {
                self.fetch_lost = 0;
                if matches!(news, PackageNews::Ready(_)) {
                    self.settled = self.fetch.take().map(|fetch| fetch.version);
                }
                return self.package_is(news);
            }
            Err(stop) => stop,
        };
        let lost = match stop {
            Stop::Lab(error) => Some(problem(error)).filter(|problem| problem.ends_session()),
            Stop::Here(error) => {
                eprintln!("crewcraft: the new version could not be kept: {error}");
                None
            }
            Stop::Wrong(why) => {
                eprintln!("crewcraft: {why}");
                self.settled = Some(fetch.version.clone());
                None
            }
        };
        self.fetch_lost += 1;
        if lost.is_none() || self.fetch_lost >= FETCH_TRIES {
            self.fetch = None;
            self.package_is(PackageNews::Gone);
        }
        if let Some(problem) = lost {
            self.fail_connection(problem, true);
        }
    }

    fn package_is(&mut self, news: PackageNews) {
        if self.package_sent != news {
            self.package_sent = news.clone();
            self.emit(Event::AppPackage(news));
        }
    }

    /// Get the device's next certificate when the one it has is due for renewal (task T242b), and move the session to
    /// a connection that presents it. Nothing is asked during a call, which a reconnection would interrupt. A refusal
    /// leaves everything as it was, and the worker asks again after `RENEWAL_RETRY`.
    fn renew_certificate(&mut self) {
        if Instant::now() < self.next_renewal || self.in_call.is_some() || !self.held.is_empty() {
            return;
        }
        self.next_renewal = Instant::now() + RENEWAL_CHECK;
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if !session.renewal_offered() {
            return self.certificate_ends(false);
        }
        let now_secs = i64::try_from(wall_ms() / 1000).unwrap_or(i64::MAX);
        let Some(request) = self.certificates.request(now_secs) else {
            return;
        };
        self.next_renewal = Instant::now() + RENEWAL_RETRY;
        match session.renew_certificate(&request) {
            Ok(Some((renewed, _))) => {
                let Some(identity) = self.certificates.renewed(renewed.certificate, renewed.issuer_certificate) else {
                    return self.certificate_ends(false);
                };
                self.device = identity;
                self.certificate_ends(true);
                self.reconnect();
            }
            Ok(None) => self.certificate_ends(false),
            Err(error) => {
                let problem = problem(error);
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                }
            }
        }
    }

    /// Say when the device's certificate runs out, when that or `renewable` is news (task T242d).
    fn certificate_ends(&mut self, renewable: bool) {
        let Some(runs_out) = self.certificates.runs_out() else { return };
        if self.ends_sent != Some((runs_out, renewable)) {
            self.ends_sent = Some((runs_out, renewable));
            self.emit(Event::CertificateEnds { runs_out, renewable });
        }
    }

    /// Leave the current connection and reopen the session on a new one, which presents the device's current
    /// certificate. The server stops accepting the earlier certificate as soon as the new one is used, so the session
    /// must not stay on a connection that was opened with it. Without a resume ticket the session stays where it is,
    /// and the new certificate is used from the next connection on.
    fn reconnect(&mut self) {
        if self.ticket.is_none() {
            return;
        }
        self.end_session();
        self.retry = Some(Retry { at: Instant::now(), wait: self.config.first_retry });
    }

    /// Report a connection-ending problem and, when it can help, schedule a reconnection attempt. With a resume ticket
    /// and a problem that retrying can fix, the session is not reported as ended: the retry resumes it.
    fn fail_connection(&mut self, problem: Problem, was_signed_in: bool) {
        self.end_session();
        self.emit(Event::Failed(problem));
        let resumable = self.ticket.is_some() && problem.retryable();
        // The sound goes on while only this connection is lost. With the session itself gone nobody would end it.
        if !resumable {
            self.out_of_call(false);
            self.forget_held();
            self.transfers.give_up();
        }
        if was_signed_in && !resumable {
            // The window starts again from the sign-in: no pane is open.
            self.members_open = None;
            self.leave_libraries();
            self.emit(Event::Disconnected);
        }
        self.retry = problem.retryable().then(|| Retry { at: Instant::now() + self.config.first_retry, wait: self.config.first_retry });
    }

    /// Forget the resume ticket, asking the server to end its session first (best effort: an unreachable server
    /// lets the session run out on its own).
    fn end_remote_session(&mut self) {
        let Some(ticket) = self.ticket.take() else {
            return;
        };
        self.keeper.clear();
        let _ = self.endpoint.end_session(self.device.clone(), &ticket);
        self.shared.set_socket(None);
    }

    /// Handle a failed request: a connection-ending one ends the session, any other is only reported.
    fn request_failed(&mut self, error: LabError) -> Problem {
        let problem = problem(error);
        if problem.ends_session() {
            self.fail_connection(problem, true);
        } else {
            self.emit(Event::Failed(problem));
        }
        problem
    }

    fn probe(&mut self) {
        let Some(retry) = self.retry.take() else {
            return;
        };
        match self.connect() {
            Ok(connection) => {
                if let Some(ticket) = self.ticket.clone() {
                    match self.endpoint.resume_over(connection.transport, &ticket) {
                        Ok(session) => {
                            self.not_resumed = 0;
                            return self.start_session(session, ticket.email());
                        }
                        Err(error) if self.may_resume_later(&error) => {
                            self.shared.set_socket(None);
                            return self.try_later(&retry);
                        }
                        Err(_) => {
                            // The server refused the ticket, or it is too old to resume. Retrying will not help: forget
                            // the ticket and sign in again.
                            self.not_resumed = 0;
                            self.transfers.give_up();
                            self.ticket = None;
                            self.keeper.clear();
                            self.shared.set_socket(None);
                            self.members_open = None;
                            self.leave_libraries();
                            self.out_of_call(false);
                            self.forget_held();
                            self.emit(Event::SessionEnded);
                            self.emit(Event::Connected);
                            return;
                        }
                    }
                }
                drop(connection);
                self.shared.set_socket(None);
                self.emit(Event::Connected);
            }
            Err(problem) if problem.retryable() => self.try_later(&retry),
            Err(problem) => self.emit(Event::Failed(problem)),
        }
    }

    /// Try to connect again, after twice the last wait.
    fn try_later(&mut self, last: &Retry) {
        let wait = last.wait.saturating_mul(2).min(self.config.max_retry);
        self.retry = Some(Retry { at: Instant::now() + wait, wait });
    }

    /// Whether the session may still be there although reopening it ended in `error` (task T526). A refusal is the
    /// server's word that it is over. A connection that broke or went silent says nothing about it: the network may have
    /// changed once more.
    fn may_resume_later(&mut self, error: &LabError) -> bool {
        match error {
            LabError::Chat(ChatError::SignInRefused) => false,
            LabError::Chat(ChatError::Io(kind)) if *kind != io::ErrorKind::UnexpectedEof => true,
            _ => {
                self.not_resumed += 1;
                self.not_resumed < RESUME_TRIES
            }
        }
    }

    /// The most rooms this worker follows: every room the server lists when one request tells it which of them
    /// changed, `MAX_FOLLOWED` when each has to be asked for in every poll (task T354).
    fn room_limit(&self) -> usize {
        if self.session.as_ref().is_some_and(SignedInSession::room_stamps_offered) { crewcraft_proto::request::MAX_ROOMS } else { MAX_FOLLOWED }
    }

    /// Follow only rooms the server listed for the person (valid names, at most `room_limit`), and forget what was
    /// kept for any other room. With more listed than that, the rooms followed until now keep their places, so a
    /// reconnection does not take a room off the screen that the person is still in; the first by name fill the rest.
    fn adopt(&mut self, rooms: Vec<String>) {
        self.listed = rooms.into_iter().filter(|room| valid_room(room)).collect();
        self.followed.retain(|room| self.listed.contains(room));
        let free = self.room_limit().saturating_sub(self.followed.len());
        let fill: Vec<String> = self.listed.iter().filter(|room| !self.followed.contains(*room)).take(free).cloned().collect();
        self.followed.extend(fill);
        let listed = &self.listed;
        self.left.retain(|room| !listed.contains(room));
        if self.open.as_ref().is_some_and(|open| !self.followed.contains(open)) {
            self.open = None;
        }
        let followed = &self.followed;
        self.beside.retain(|room| followed.contains(room));
        self.synced.retain(|room| followed.contains(room));
        self.read_at.clear();
        self.shown.retain(|room, _| followed.contains(room));
        self.seen.retain(|room, _| followed.contains(room));
        self.unread.retain(|room, _| followed.contains(room));
        self.newest_sent.retain(|room, _| followed.contains(room));
        self.urgent_from.retain(|room, _| followed.contains(room));
        self.read_states_sent.retain(|room, _| followed.contains(room));
        self.caught_up.retain(|room, _| followed.contains(room));
        self.room_settings_sent.retain(|room, _| followed.contains(room));
        self.gaps_sent.retain(|room, _| followed.contains(room));
        self.unloaded_sent.retain(|room, _| followed.contains(room));
        self.recovery_epochs.retain(|room, _| followed.contains(room));
    }

    /// The person is no longer in `room`: stop following it, forget everything kept for it, and say so (task T319a).
    fn drop_room(&mut self, room: &str) {
        self.clear_guest_room(room);
        self.followed.remove(room);
        self.synced.remove(room);
        self.read_at.remove(room);
        self.listed.remove(room);
        self.left.insert(room.to_owned());
        if self.open.as_deref() == Some(room) {
            self.open = None;
        }
        self.open_tab.take_if(|open| open.room == room);
        self.beside.remove(room);
        if self.members_open.as_ref().is_some_and(|(open, _)| open == room) {
            self.members_open = None;
        }
        self.shown.remove(room);
        self.seen.remove(room);
        self.unread.remove(room);
        self.read_states_sent.remove(room);
        self.caught_up.remove(room);
        self.room_settings_sent.remove(room);
        self.gaps_sent.remove(room);
        self.unloaded_sent.remove(room);
        self.recovery_epochs.remove(room);
        self.files_sent.remove(room);
        self.threads_sent.remove(room);
        self.calls_sent.remove(room);
        self.guests_sent.remove(room);
        self.archive_sent.remove(room);
        self.times_sent.remove(room);
        self.continued_sent.remove(room);
        self.reactions_sent.remove(room);
        self.quotes_sent.remove(room);
        self.origins_sent.remove(room);
        self.marks_sent.remove(room);
        self.urgent_sent.remove(room);
        self.pins_sent.remove(room);
        self.moderates.remove(room);
        if let Some(session) = self.session.as_mut() {
            session.forget_room(room);
        }
        if self.in_call.as_ref().is_some_and(|(in_room, _)| in_room == room) {
            self.out_of_call(false);
            self.emit(Event::LeftCall { room: room.to_owned(), reason: Some("You are no longer in this room, so you left the call.".to_owned()) });
        }
        self.held_over(room);
        // Whoever adds up unread messages (the tray does) stops counting this room's.
        self.emit(Event::Unread { room: room.to_owned(), count: 0 });
        self.emit(Event::RoomGone { room: room.to_owned() });
        // An open calendar no longer shows the room's meetings.
        self.refresh_meetings();
    }

    /// Follow `room`, which the person just made, opened or continued, whatever happened to it before.
    fn follow_own(&mut self, room: &str) -> Result<(), Problem> {
        self.left.remove(room);
        self.follow(room)
    }

    fn follow(&mut self, room: &str) -> Result<(), Problem> {
        if !valid_room(room) {
            return Err(Problem::InvalidRoom);
        }
        if self.left.contains(room) {
            return Err(Problem::NotInRoom);
        }
        if !self.followed.contains(room) {
            if self.followed.len() >= self.room_limit() {
                return Err(Problem::TooManyRooms);
            }
            self.followed.insert(room.to_owned());
        }
        Ok(())
    }

    fn open_room(&mut self, room: String) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::Failed(problem));
        }
        self.open = Some(room.clone());
        if self.session.is_none() {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        }
        // Before the messages, which show the words that name the person.
        self.list_groups(&room);
        // First, so that a poll never shows as the text of its message (T488).
        self.polls_known.clear();
        self.ask_polls();
        self.sync_room(&room, true);
        self.tabs_sent = None;
        self.read_tabs();
    }

    /// Whether the person sees the messages of `room`: it is the open room, or has a window of its own.
    fn on_screen(&self, room: &str) -> bool {
        self.open.as_deref() == Some(room) || self.beside.contains(room)
    }

    /// These rooms' conversations are in windows of their own now (task T634): those that were not get what the open room does.
    fn show_beside(&mut self, rooms: Vec<String>) {
        let before = std::mem::take(&mut self.beside);
        for room in rooms {
            if self.follow(&room).is_ok() {
                self.beside.insert(room);
            }
        }
        for room in self.beside.difference(&before).cloned().collect::<Vec<_>>() {
            self.polls_known.remove(&room);
            self.sync_room(&room, true);
        }
        self.ask_polls();
    }

    /// Say that the person writes in a window beside the open room (T483). Who else does is asked for the open room only.
    fn write_beside(&mut self, room: &str) {
        let Some(session) = self.session.as_mut().filter(|session| session.writing_offered()) else { return };
        match session.writing(room, true) {
            Ok(_) | Err(LabError::Chat(ChatError::Rejected(_))) => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Only a deliberate room-open or Mark as read command writes a read marker. Polling and automatic startup
    /// selection keep another device's explicit rewind intact (T344).
    fn read_room(&mut self, room: String) {
        self.open_room(room.clone());
        let Some(session) = self.session.as_mut() else { return };
        if !session.read_states() {
            return;
        }
        let Some(state) = session.read_state(&room) else { return };
        match session.mark_read(&room, state.head) {
            Ok(_) => self.sync_room(&room, true),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Load more of a room's older messages (task T353), then send its new snapshot and `LoadedOlder`.
    fn load_older(&mut self, room: &str, range: Unloaded, oldest: bool) {
        let added = match self.session.as_mut().map(|session| session.load_older(room, range, oldest)) {
            None => {
                self.emit(Event::Failed(Problem::NotSignedIn));
                None
            }
            Some(Ok(added)) => {
                self.sync_room(room, false);
                // Without the room's new snapshot there is nothing to read, whatever was loaded.
                self.follows(room).then_some(added)
            }
            Some(Err(error)) => {
                self.request_failed(error);
                None
            }
        };
        self.emit(Event::LoadedOlder { room: room.to_owned(), added });
    }

    /// Whether there is a session and it follows `room`.
    fn follows(&self, room: &str) -> bool {
        self.session.is_some() && self.followed.contains(room)
    }

    /// Load what the room does not hold of the message at `target`, those around it and the one it replies to (task
    /// T353), then send the room's new snapshot and `LoadedAround`.
    fn load_around(&mut self, room: &str, target: u64) {
        // A room that could not be opened has already said why.
        let result = self.session.as_mut().filter(|_| self.followed.contains(room)).map(|session| session.load_around(room, target));
        let found = match result {
            None => None,
            Some(Ok(_)) => {
                // The message may also be a new one, which this brings.
                self.sync_room(room, false);
                self.session.as_mut().filter(|_| self.followed.contains(room)).map(|session| session.holds(room, target))
            }
            Some(Err(error)) => {
                self.request_failed(error);
                None
            }
        };
        self.emit(Event::LoadedAround { room: room.to_owned(), target, found });
    }

    fn mark_unread(&mut self, room: String, target: u64) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::Failed(problem));
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.read_states() {
            return self.emit(Event::Failed(Problem::ReadStateNotOffered));
        }
        let before = session.read_state(&room);
        let position = match session.mark_unread(&room, target) {
            Ok(position) => position,
            Err(error) => {
                self.request_failed(error);
                return;
            }
        };
        self.sync_room(&room, false);
        let after = self.session.as_mut().and_then(|session| session.read_state(&room));
        if let Some(after) = after
            && after.position == position
            && (target != 0 || after.unread != 0 || before.as_ref().is_some_and(|before| before.position != after.position))
        {
            if self.open.as_deref() == Some(room.as_str()) {
                self.open = None;
            }
            self.beside.remove(&room);
            self.emit(Event::MarkedUnread { room });
        }
    }

    /// Read the calendar's week again, when the window shows one (task T370b).
    fn refresh_meetings(&mut self) {
        let Some(weeks) = self.calendar_weeks else { return };
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.meetings() {
            return self.emit(Event::Failed(Problem::MeetingsNotOffered));
        }
        let now_ms = wall_ms();
        // The week where this computer or phone is (task T511).
        let offset = crate::local_clock::clock().offset_seconds;
        let Some((from_ms, to_ms)) = crewcraft_client_core::calendar::week_here(now_ms, offset, weeks) else {
            return self.emit(Event::Failed(Problem::InvalidRequest));
        };
        match session.meeting_list(from_ms, to_ms) {
            Ok(page) => {
                let (repeat, answers, proposed) = (session.series_offered(), session.answers_offered(), session.proposed_times_offered());
                let venues = session.venues_offered();
                self.emit(Event::Meetings { from_ms, to_ms, now_ms, meetings: page.meetings, more: page.more });
                if repeat {
                    self.series(SeriesAct::Between { from_ms, to_ms });
                }
                if answers {
                    self.answers(AnswerAct::Between { from_ms, to_ms });
                }
                if proposed {
                    self.answers(AnswerAct::ProposedBetween { from_ms, to_ms });
                }
                if venues {
                    self.venues(VenueAsk::List);
                    self.venues(VenueAsk::Between { from_ms, to_ms });
                }
            }
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Schedule or edit a meeting (task T370b), and with `join`, join it once it is scheduled ("start now").
    fn save_meeting(&mut self, save: MeetingSave, join: bool) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.meetings() {
            return self.emit(Event::Failed(Problem::MeetingsNotOffered));
        }
        let (room, edited) = (save.room.clone(), save.meeting);
        match session.meeting_save(save) {
            Ok(meeting) => {
                let id = meeting.id;
                self.emit(Event::MeetingSaved { meeting });
                if join {
                    let result = self.session.as_mut().map(|session| session.meeting_join(id));
                    self.entered_call(room, result);
                }
                self.refresh_meetings();
            }
            Err(error) => self.meeting_refused(edited, error),
        }
    }

    fn cancel_meeting(&mut self, room: &str, meeting: u64, version: u64) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if let Err(error) = session.meeting_cancel(room, meeting, version) {
            self.meeting_refused(meeting, error);
        }
        // Cancelled or not, the week shows the meeting as it is now.
        self.refresh_meetings();
    }

    /// Do something about meetings that repeat (T569), and tell the window how it went.
    fn series(&mut self, act: SeriesAct) {
        let answer = match self.session.as_mut().map(|session| session.meeting_series(act.clone())) {
            None => Err((false, NOT_CONNECTED.to_owned())),
            Some(Err(LabError::Chat(ChatError::Unsupported))) => Err((false, "Meetings cannot repeat on this server.".to_owned())),
            Some(answer) => answer.map_err(|error| self.why_refused(error)),
        };
        self.emit(Event::Series { act, answer });
    }

    /// Write `meetings` as one calendar file.
    fn write_meetings(&mut self, meetings: &[crewcraft_proto::meeting::Meeting], place: &str, to: Option<std::path::PathBuf>) {
        let written = crate::meeting_file::write_all(self.session.as_mut(), meetings, place, self.endpoint.server_name(), to);
        self.emit(match written {
            Ok(path) => Event::MeetingFile { path },
            Err(error) => Event::Failed(Problem::LocalFile(error.kind())),
        });
    }

    /// Write `meeting` and those after it in its series as one calendar file (T646).
    fn save_series(&mut self, meeting: &crewcraft_proto::meeting::Meeting, place: &str, to: Option<std::path::PathBuf>) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        match crate::meeting_file::of_series(session, meeting.id) {
            Ok(all) => {
                let to = to.or_else(|| downloads_path(&crewcraft_client_core::invitation::file_name(&meeting.title)));
                self.write_meetings(&all, place, to);
            }
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Ask when the people of a room are taken (T571), and tell the window.
    fn free_times(&mut self, ask: TimesAsk) {
        let answer = match self.session.as_mut().map(|session| session.free_times(ask.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Err(LabError::Chat(ChatError::Unsupported))) => Err(NO_FREE_TIMES.to_owned()),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => Err(free_times_refusal(code).to_owned()),
            // Such a room name is not even sent.
            Some(Err(LabError::Chat(ChatError::Request(_)))) => Err(free_times_refusal(1).to_owned()),
            Some(answer) => answer.map_err(|error| self.request_failed(error).to_string()),
        };
        self.emit(Event::FreeTimes { ask, answer });
    }

    /// Say whether the person comes to meetings, or ask who does (T570), and tell the window how it went.
    fn answers(&mut self, act: AnswerAct) {
        let answer = match self.session.as_mut().map(|session| session.meeting_answers(act.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Err(LabError::Chat(ChatError::Unsupported))) => Err(NO_ANSWERS.to_owned()),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) if matches!(act, AnswerAct::Propose { .. }) => {
                Err(proposal_refusal(code).to_owned())
            }
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => Err(answers_refusal(code).to_owned()),
            Some(answer) => answer.map_err(|error| self.request_failed(error).to_string()),
        };
        self.emit(Event::Answers { act, answer });
    }

    /// List or change the places to meet, or book one (T648), and tell the window.
    fn venues(&mut self, ask: VenueAsk) {
        let answer = match self.session.as_mut().map(|session| session.venues(ask.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Err(LabError::Chat(ChatError::Unsupported))) => Err(crate::venue_commands::NO_VENUES.to_owned()),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => Err(crate::venue_commands::refusal(&ask, code).to_owned()),
            // Such a name is not even sent.
            Some(Err(LabError::Chat(ChatError::Request(_)))) => Err(crate::venue_commands::refusal(&ask, 21).to_owned()),
            Some(answer) => answer.map_err(|error| self.request_failed(error).to_string()),
        };
        self.emit(Event::Venues { ask, answer });
    }

    /// Whether a change of a meeting was refused because the meeting is not as it was seen, and why.
    fn why_refused(&mut self, error: LabError) -> (bool, String) {
        match error {
            LabError::Chat(ChatError::Rejected(code)) => (code == E_CONFLICT, meeting_refusal(code).to_owned()),
            error => (false, self.request_failed(error).to_string()),
        }
    }

    /// Report a refused meeting change (task T370b). A stale version is a conflict: the window keeps the person's
    /// edits and asks them to reload; nothing is sent again.
    fn meeting_refused(&mut self, meeting: u64, error: LabError) {
        let (conflict, reason) = self.why_refused(error);
        self.emit(Event::MeetingRefused { meeting, conflict, reason });
    }

    fn guest_action(&mut self, action: GuestCommand) {
        if action == GuestCommand::ClosePanel {
            self.select_guest_lobby(None);
            return;
        }
        let meeting = match &action {
            GuestCommand::Open { meeting, .. }
            | GuestCommand::SetLobby { meeting, .. }
            | GuestCommand::Decide { meeting, .. }
            | GuestCommand::CloseLink { meeting, .. } => Some(*meeting),
            GuestCommand::ClosePanel | GuestCommand::Create(_) | GuestCommand::SaveInvitation { .. } => None,
        };
        let Some(session) = self.session.as_mut().filter(|session| session.guest_meetings_offered()) else {
            self.emit(Event::GuestLobby(GuestUpdate::Refused {
                meeting,
                reason: "The guest lobby is unavailable on this connection.".to_owned(),
                conflict: false,
                access_lost: true,
                panel_unavailable: false,
            }));
            return;
        };
        match action {
            GuestCommand::Open { room, meeting } => {
                self.select_guest_lobby(Some((room, meeting)));
                self.refresh_guest_lobby();
            }
            GuestCommand::Create(draft) => {
                let room = draft.room.clone();
                match session.guest_save(GuestMeetingChange::Create(draft.clone())) {
                    Ok(GuestReply::Created { lobby, code }) => {
                        let meeting = lobby.meeting;
                        let link = session.guest_link(meeting, &code);
                        let organizer = Person { name: draft.host_name.clone(), email: session.email().to_owned() };
                        self.select_guest_lobby(Some((room.clone(), lobby.meeting)));
                        self.emit(Event::GuestLobby(GuestUpdate::Snapshot { room, lobby, code: Some(code) }));
                        match link {
                            None => {}
                            Some(Ok(link)) => {
                                let scheduled = crate::meeting_file::scheduled(draft, meeting, &organizer.email);
                                let invitation = crate::meeting_file::invitation(scheduled, organizer, self.endpoint.server_name(), &link);
                                self.emit(Event::GuestLobby(GuestUpdate::Link(Box::new(invitation))));
                            }
                            Some(Err(error)) => self.guest_refused(Some(meeting), error, false),
                        }
                        self.refresh_meetings();
                    }
                    Ok(GuestReply::Lobby(_) | GuestReply::Place(_)) => self.guest_refused(None, LabError::Chat(ChatError::UnexpectedResponse), false),
                    Err(error) => self.guest_refused(None, error, false),
                }
            }
            GuestCommand::SetLobby { meeting, revision, lobby, confirm_direct } => {
                let result = session.guest_save(GuestMeetingChange::SetLobby { meeting, revision, lobby, confirm_direct });
                let result = result.and_then(|reply| match reply {
                    GuestReply::Lobby(lobby) => Ok(lobby),
                    GuestReply::Created { .. } | GuestReply::Place(_) => Err(LabError::Chat(ChatError::UnexpectedResponse)),
                });
                self.publish_guest_result(meeting, result, false);
            }
            GuestCommand::Decide { meeting, guest, revision, decision } => {
                let result = session.guest_decide(meeting, guest, revision, decision);
                self.publish_guest_result(meeting, result, false);
            }
            GuestCommand::CloseLink { meeting, revision } => {
                let result = session.guest_close(meeting, revision);
                self.publish_guest_result(meeting, result, false);
            }
            GuestCommand::ClosePanel | GuestCommand::SaveInvitation { .. } => {}
        }
    }

    fn select_guest_lobby(&mut self, next: Option<(String, u64)>) {
        if let Some((room, _)) = std::mem::replace(&mut self.open_guest_lobby, next)
            && !self.followed.contains(&room)
            && self.open_guest_lobby.as_ref().is_none_or(|(current, _)| current != &room)
        {
            self.guest_lobbies_seen.remove(&room);
            self.room_settings_sent.remove(&room);
            if let Some(session) = self.session.as_mut() {
                session.forget_guest_lobby_room(&room);
            }
        }
    }

    fn refresh_guest_lobby(&mut self) {
        let Some((_, meeting)) = &self.open_guest_lobby else { return };
        let meeting = *meeting;
        if let Some(session) = self.session.as_mut() {
            let result = session.guest_list(meeting);
            self.publish_guest_result(meeting, result, true);
        }
    }

    fn publish_guest_result(&mut self, meeting: u64, result: Result<crewcraft_ui_model::guest::GuestLobby, LabError>, listing: bool) {
        match result {
            Ok(lobby) => {
                if let Some((room, open)) = &self.open_guest_lobby
                    && *open == meeting
                {
                    self.emit(Event::GuestLobby(GuestUpdate::Snapshot { room: room.clone(), lobby, code: None }));
                }
            }
            Err(error) => self.guest_refused(Some(meeting), error, listing),
        }
    }

    fn guest_refused(&mut self, meeting: Option<u64>, error: LabError, listing: bool) {
        let (reason, conflict, access_lost, panel_unavailable) = match error {
            LabError::Chat(ChatError::Rejected(code)) => {
                (guest_refusal(code).to_owned(), code == E_CONFLICT || code == 19, code == 1 || listing && code == 3, matches!(code, 14 | 18))
            }
            error => (self.request_failed(error).to_string(), false, false, false),
        };
        if (conflict || access_lost || panel_unavailable)
            && let Some((room, open)) = &self.open_guest_lobby
            && Some(*open) == meeting
        {
            if access_lost {
                self.guest_lobbies_seen.remove(room);
            }
            self.select_guest_lobby(None);
        }
        self.emit(Event::GuestLobby(GuestUpdate::Refused { meeting, reason, conflict, access_lost, panel_unavailable }));
    }

    fn clear_guest_room(&mut self, room: &str) {
        let was_open = self.open_guest_lobby.as_ref().is_some_and(|(open, _)| open == room);
        if was_open {
            self.select_guest_lobby(None);
        }
        if self.guest_lobbies_seen.remove(room).is_some() || was_open {
            self.emit(Event::GuestLobby(GuestUpdate::ClearRoom { room: room.to_owned() }));
        }
    }

    fn publish_guest_waiting(&mut self, room: &str) {
        let Some(state) = self.session.as_mut().and_then(|session| session.guest_lobby_state(room)) else { return };
        if state.revision == 0 {
            self.clear_guest_room(room);
            return;
        }
        let previous = self.guest_lobbies_seen.get(room).copied();
        if previous.is_some_and(|previous| previous.revision >= state.revision) {
            return;
        }
        self.guest_lobbies_seen.insert(room.to_owned(), state);
        let muted = self.room_settings_sent.get(room).is_some_and(|settings| settings.muted);
        let notify = guest_waiting_increased(previous, state, muted);
        self.emit(Event::GuestLobby(GuestUpdate::Waiting { room: room.to_owned(), waiting: state.waiting, notify }));
        if self.open_guest_lobby.as_ref().is_some_and(|(open, _)| open == room) {
            self.refresh_guest_lobby();
        }
    }

    /// Continue an archive room (task T352). The room it continues in is followed; the window opens it.
    fn continue_archive(&mut self, archive: String) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.continues() {
            return self.emit(Event::Failed(Problem::ContinueNotOffered));
        }
        match session.continue_archive(&archive) {
            Ok(room) => match self.follow_own(&room) {
                Ok(()) => {
                    // It may be a direct message this app has no name for yet (task T318).
                    self.follow_new_rooms();
                    self.emit(Event::Continued { archive, room });
                }
                Err(problem) => self.emit(Event::Failed(problem)),
            },
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Find people to put in a new room (task T317). The window always gets an answer, so it can ask again.
    fn find_people(&mut self, query: String) {
        let found = match self.session.as_mut().filter(|session| session.creates_rooms()).map(|session| session.find_people(&query)) {
            Some(Ok(found)) => Some(found),
            Some(Err(error)) => {
                self.request_failed(error);
                None
            }
            None => None,
        };
        self.emit(Event::People { query, found });
    }

    /// Make a group room (task T317), a team or a channel (task T534), which is followed; the window opens it. One the app
    /// could not follow is not made.
    fn create_room(&mut self, what: &New, name: &str, people: &[String]) {
        let event = self.made_room(what, name, people).map_or_else(|reason| Event::RoomNotMade { reason }, |room| Event::RoomMade { room });
        self.emit(event);
    }

    /// The short name of the room that was made and is followed, or why none was.
    fn made_room(&mut self, what: &New, name: &str, people: &[String]) -> Result<String, String> {
        let limit = self.room_limit();
        let word = what.word();
        let reason = match self.session.as_mut() {
            None => format!("The app is not connected to the server right now, so no {word} was made. Try again once it is."),
            Some(session) if matches!(what, New::Room) && !session.creates_rooms() => Problem::CreateRoomsNotOffered.to_string(),
            Some(session) if !matches!(what, New::Room) && !session.teams_offered() => "This server has no teams.".to_owned(),
            Some(_) if self.followed.len() >= limit => {
                format!("You are in {limit} rooms, the most this app can show, so no {word} was made.")
            }
            Some(session) => match make(session, what, name, people) {
                Ok(room) => match self.follow_own(&room) {
                    Ok(()) => {
                        // Named before the window opens it, without waiting for the next room list (task T319c).
                        if self.session.as_ref().is_some_and(SignedInSession::describes_rooms) {
                            self.follow_new_rooms();
                        }
                        return Ok(room);
                    }
                    Err(problem) => problem.to_string(),
                },
                Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_PERSON))) => {
                    let gone = |person: &&String| session.find_people(person).is_ok_and(|found| !found.people.contains(person));
                    let who = people.iter().find(gone).map_or("Someone you picked", String::as_str);
                    format!("{who} cannot be put in a {word} any more, so no {word} was made. Take them out and try again.")
                }
                Err(LabError::Chat(ChatError::Rejected(code))) => match (code, what) {
                    (E_BAD_NAME, _) => format!("A {word} name is 1 to 64 characters on one line, none of them invisible. No {word} was made."),
                    (E_TOO_MANY_ROOMS, New::Channel { .. }) => {
                        "This team has as many channels as it can, or you have made as many as one person can in a day. No channel was made."
                            .to_owned()
                    }
                    (E_TOO_MANY_ROOMS, New::TeamLike(_)) => {
                        "One person cannot make that many teams or channels in a day, so no team was made.".to_owned()
                    }
                    (E_TOO_MANY_ROOMS, _) => format!("You have made as many rooms as one person can in a day, so no {word} was made."),
                    (E_CONFLICT, New::Channel { .. }) => "This team is archived. Restore it to add a channel. No channel was made.".to_owned(),
                    (E_NAME_TAKEN, _) => "This team has a channel with that name. No channel was made.".to_owned(),
                    (E_NOT_ALLOWED, New::Channel { .. }) => "Only an admin or an owner of the team can add a channel.".to_owned(),
                    (E_NO_SUCH_ROOM, New::Channel { .. }) => "You are no longer in this team.".to_owned(),
                    (E_NO_SUCH_ROOM, New::TeamLike(_)) => "You are no longer in the team whose channels you chose. No team was made.".to_owned(),
                    (E_NOT_BY_RULE, _) => format!("Your organization does not let you make a {word}."),
                    _ => format!("The server did not make the {word}."),
                },
                Err(error) => {
                    let problem = self.request_failed(error);
                    if problem.ends_session() {
                        format!("The connection was lost before the server answered. Look for the {word} in your list before you try again.")
                    } else {
                        problem.to_string()
                    }
                }
            },
        };
        Err(reason)
    }

    /// The Members pane shows `room` from now on, or is closed (task T319b).
    fn show_members(&mut self, room: Option<String>) {
        self.members_open = room.map(|room| (room, None));
        self.list_members(true);
    }

    /// Read who is in the room whose Members pane is open, and say so when it is news; with `asked`, say also why it
    /// could not be read (task T319b). A room the person turns out not to be in any more is dropped.
    fn list_members(&mut self, asked: bool) {
        let Some((room, sent)) = self.members_open.clone() else { return };
        let reason = match self.session.as_mut() {
            None => "The app is not connected to the server right now. Try again once it is.".to_owned(),
            Some(session) if !session.manages_members() => "This server does not say who is in a room.".to_owned(),
            Some(session) => match session.list_members(&room) {
                Ok(members) => {
                    let posters = session.posters().to_vec();
                    let offered = session.allows_posters();
                    if sent.as_ref().is_none_or(|sent| sent.0 != members || sent.1 != posters) {
                        self.members_open = Some((room.clone(), Some((members.clone(), posters.clone()))));
                        if offered {
                            self.emit(Event::Posters { room: room.clone(), people: posters });
                        }
                        self.emit(Event::Members { room, members });
                    }
                    return;
                }
                Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(&room) => return self.drop_room(&room),
                Err(LabError::Chat(ChatError::Rejected(code))) => member_refusal(code, "", MemberChange::Remove),
                Err(error) => {
                    let problem = self.request_failed(error);
                    if problem.ends_session() { "The connection to the server was lost.".to_owned() } else { problem.to_string() }
                }
            },
        };
        if asked {
            self.emit(Event::MembersFailed { room, reason });
        }
    }

    /// Say whether the person may delete what others wrote in `room` (task T477): an admin or an owner may, in a room that
    /// has roles. Whether the session goes on.
    fn ask_moderates(&mut self, room: &str) -> bool {
        let Some(session) = self.session.as_mut().filter(|session| session.manages_members()) else { return true };
        let may = match session.list_members(room) {
            Ok(members) => members.mine >= MemberRole::Admin && members.changes == Changes::Any,
            // The next read of the room finds out why, and says so.
            Err(LabError::Chat(ChatError::Rejected(_))) => false,
            Err(error) => return !self.request_failed(error).ends_session(),
        };
        self.moderates.insert(room.to_owned(), may);
        self.emit(Event::Moderates { room: room.to_owned(), may });
        true
    }

    /// Say who can be mentioned in `room` (task T442). Without an answer the window offers nobody, and a mention can still
    /// be written out.
    fn list_mentionable(&mut self, room: String) {
        self.list_groups(&room);
        let Some(session) = self.session.as_mut().filter(|session| session.mentions_offered()) else { return };
        match session.list_members(&room) {
            Ok(members) => self.emit(Event::Mentionable { room, members }),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Say which groups a message in `room` can mention, where the server has groups (task T520). Without an answer the window
    /// keeps what it knew.
    fn list_groups(&mut self, room: &str) {
        let Some(session) = self.session.as_mut().filter(|session| session.groups_offered()) else { return };
        match session.list_groups(room) {
            Ok(groups) => self.emit(Event::Groups { room: room.to_owned(), groups }),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Make one change to who is in `room` (task T319b). The window always gets an answer; a change that may or may
    /// not have been made is never sent again.
    fn change_member(&mut self, room: String, person: String, change: MemberChange, seen: MemberRole) {
        let reason = match self.session.as_mut() {
            None => "The app is not connected to the server right now, so nothing was changed. Try again once it is.".to_owned(),
            Some(session) if !session.manages_members() => "This server does not let the app change who is in a room.".to_owned(),
            Some(session) => match session.change_member(&room, &person, change, seen) {
                Ok(_) => {
                    let left = change == MemberChange::Remove && person == self.me;
                    self.emit(Event::MemberChanged { room: room.clone(), person, change });
                    return if left { self.drop_room(&room) } else { self.list_members(false) };
                }
                Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(&room) => {
                    self.emit(Event::MemberNotChanged { room: room.clone(), person, change, reason: member_refusal(E_NO_SUCH_ROOM, "", change) });
                    return self.drop_room(&room);
                }
                Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_PERSON)))
                    if change == MemberChange::Add && session.channel_kind(&room) == Some(ChannelKind::Private) =>
                {
                    let team = session.team_of(&room).map_or("the team", |team| team.name.as_str());
                    format!("{person} cannot be added: only people in {team} can be in this channel. Add them to {team} first.")
                }
                Err(LabError::Chat(ChatError::Rejected(code))) => member_refusal(code, &person, change),
                Err(error) => {
                    let problem = self.request_failed(error);
                    if problem.ends_session() {
                        "The connection was lost before the server answered. The change may have been made.".to_owned()
                    } else {
                        problem.to_string()
                    }
                }
            },
        };
        self.emit(Event::MemberNotChanged { room, person, change, reason });
        // What the person acted on may be old.
        self.list_members(false);
    }

    /// Say which rooms are direct messages, and with whom, as the last room list had it, if that changed (task T318).
    fn publish_directs(&mut self) {
        let Some(session) = self.session.as_ref() else { return };
        let offered = session.opens_directs();
        let labels: BTreeMap<String, String> = session.direct_people().iter().map(|(room, person)| (room.clone(), direct_label(person))).collect();
        if self.directs_sent.as_ref() != Some(&labels) {
            self.directs_sent = Some(labels.clone());
            self.emit(Event::Directs { offered, labels });
        }
    }

    /// Say the person's teams, and each followed room's name and topic, which are archived, who can write in them and how long
    /// they keep their messages, as the last room list had them, if that changed (tasks T319c, T509, T521, T534, T639).
    fn publish_details(&mut self) {
        let Some(session) = self.session.as_ref() else { return };
        let (offered, archives) = (session.describes_rooms(), session.archives_rooms());
        let sets_posting = session.sets_posting();
        let mut rules = session.posting().clone();
        rules.retain(|room, _| self.followed.contains(room));
        let says_how_long = session.says_how_long();
        let mut kept = session.kept_rooms().clone();
        kept.retain(|room, _| self.followed.contains(room));
        let archived: BTreeSet<String> = session.archived_rooms().intersection(&self.followed).cloned().collect();
        let details: BTreeMap<String, (String, String)> = session
            .room_details()
            .iter()
            .filter(|(room, _)| self.followed.contains(*room))
            .map(|(room, said)| (room.clone(), said.clone()))
            .collect();
        let teams = (session.teams_offered(), session.teams().to_vec());
        let shared = (session.shares_channels(), session.shared_channels().to_vec());
        if self.shared_sent.as_ref() != Some(&shared) {
            self.shared_sent = Some(shared.clone());
            self.emit(Event::SharedChannels { offered: shared.0, channels: shared.1 });
        }
        if self.teams_sent.as_ref() != Some(&teams) {
            self.teams_sent = Some(teams.clone());
            self.emit(Event::Teams { offered: teams.0, teams: teams.1 });
        }
        if self.details_sent.as_ref() != Some(&details) {
            self.details_sent = Some(details.clone());
            self.emit(Event::RoomDetails { offered, details });
        }
        if self.archived_sent.as_ref() != Some(&archived) {
            self.archived_sent = Some(archived.clone());
            self.emit(Event::ArchivedRooms { offered: archives, rooms: archived });
        }
        if self.posting_sent.as_ref() != Some(&rules) {
            self.posting_sent = Some(rules.clone());
            self.emit(Event::Posting { offered: sets_posting, rules });
        }
        if self.kept_sent.as_ref() != Some(&kept) {
            self.kept_sent = Some(kept.clone());
            self.emit(Event::KeptRooms { offered: says_how_long, rooms: kept });
        }
    }

    /// Give `room` another name or topic (task T319c), archive or restore it (task T509), or say who writes in it (task
    /// T521). The window always gets one answer; a change that may or may not have been made is never sent again.
    fn describe_room(&mut self, room: String, what: Detail, text: &str) {
        let reason = match self.session.as_mut() {
            None => "The app is not connected to the server right now, so nothing was changed. Try again once it is.".to_owned(),
            Some(session) if !session.describes_rooms() => "This server does not let the app change a room's name or topic.".to_owned(),
            Some(session) if what == Detail::Archived && !session.archives_rooms() => "This server does not archive rooms.".to_owned(),
            Some(session) if what == Detail::Posting && !session.sets_posting() => "On this server everyone can write in every room.".to_owned(),
            // The name of a team is changed where its people are.
            Some(session) => match describe(session, &room, what, text) {
                Ok(()) => {
                    // The window shows what the server stored, so the list is read before it is told.
                    self.follow_new_rooms();
                    return self.emit(Event::RoomDescribed { room, what });
                }
                Err(LabError::Usage | LabError::Chat(ChatError::Rejected(E_BAD_NAME)))
                    if what == Detail::Name && session.channel_kind(&room) == Some(ChannelKind::General) =>
                {
                    "A team name is 1 to 64 characters on one line, none of them invisible. The team was not renamed.".to_owned()
                }
                Err(LabError::Usage) => describe_refusal(E_BAD_NAME, what).to_owned(),
                Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(&room) => {
                    self.emit(Event::RoomNotDescribed { room: room.clone(), what, reason: describe_refusal(E_NO_SUCH_ROOM, what).to_owned() });
                    return self.drop_room(&room);
                }
                Err(LabError::Chat(ChatError::Rejected(E_FIXED_ROOM))) if session.channel_kind(&room).is_some() => {
                    "This channel is archived with its team. It is restored with the team, in the General channel.".to_owned()
                }
                Err(LabError::Chat(ChatError::Rejected(E_CONFLICT)))
                    if what == Detail::Archived && session.channel_kind(&room) == Some(ChannelKind::General) =>
                {
                    "There is a call in a channel of this team. Archive the team when the call is over.".to_owned()
                }
                Err(LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED)))
                    if what == Detail::Archived && session.channel_kind(&room) == Some(ChannelKind::General) =>
                {
                    "Only an admin or an owner of this team can archive or restore it.".to_owned()
                }
                Err(LabError::Chat(ChatError::Rejected(code))) => describe_refusal(code, what).to_owned(),
                Err(error) => {
                    let problem = self.request_failed(error);
                    if problem.ends_session() {
                        "The connection was lost before the server answered. The change may have been made.".to_owned()
                    } else {
                        problem.to_string()
                    }
                }
            },
        };
        self.emit(Event::RoomNotDescribed { room, what, reason });
    }

    /// Let everyone in `team` into the channel `room`, or no longer (task T539). The window always gets one answer; a change
    /// that may or may not have been made is never sent again.
    fn share_channel(&mut self, room: String, team: String, on: bool) {
        let reason = match self.session.as_mut() {
            None => "The app is not connected to the server right now, so nothing was changed. Try again once it is.".to_owned(),
            Some(session) if !session.shares_channels() => "This server does not share channels between teams.".to_owned(),
            Some(session) => match session.team(&TeamAsk::Share { room: room.clone(), team: team.clone(), on }) {
                Ok(_) => {
                    // The window shows what the server has, so the list is read before it is told.
                    self.follow_new_rooms();
                    self.emit(Event::ChannelShared { room, team, on });
                    return;
                }
                Err(LabError::Chat(ChatError::Rejected(code))) => crate::team_commands::share_refusal(code, on).to_owned(),
                Err(error) => {
                    let problem = self.request_failed(error);
                    if problem.ends_session() {
                        "The connection was lost before the server answered. The change may have been made.".to_owned()
                    } else {
                        problem.to_string()
                    }
                }
            },
        };
        self.emit(Event::ChannelNotShared { room, team, on, reason });
    }

    /// Open the direct message with `person`, or, when it is empty, the person's own notes (task T318). It is followed; the
    /// window opens it. A new one the app could not follow is not made.
    fn open_direct(&mut self, person: &str) {
        let followed = |session: &SignedInSession| session.direct_people().iter().any(|(room, of)| of == person && self.followed.contains(room));
        let limit = self.room_limit();
        let full = self.followed.len() >= limit && !self.session.as_ref().is_some_and(followed);
        let reason = match self.session.as_mut() {
            None => "The app is not connected to the server right now. Try again once it is.".to_owned(),
            Some(session) if !session.opens_directs() => Problem::DirectsNotOffered.to_string(),
            Some(_) if full => {
                format!("You are in {limit} rooms, the most this app can show, so this one was not opened.")
            }
            Some(session) => match session.open_direct(person) {
                Ok(room) => match self.follow_own(&room) {
                    Ok(()) => {
                        // Named before it is opened, without waiting for the next room list.
                        self.publish_directs();
                        return self.emit(Event::DirectOpened { room });
                    }
                    Err(problem) => problem.to_string(),
                },
                Err(LabError::Chat(ChatError::Rejected(code))) => match code {
                    E_NO_SUCH_PERSON => format!("{person} cannot use this server any more, so no direct message was opened."),
                    E_TOO_MANY_ROOMS => "You have started as many direct messages as one person can in a day. Try again tomorrow.".to_owned(),
                    _ => "The server did not open the direct message.".to_owned(),
                },
                Err(error) => {
                    let problem = self.request_failed(error);
                    if problem.ends_session() {
                        "The connection was lost before the server answered. Try again once it is back.".to_owned()
                    } else {
                        problem.to_string()
                    }
                }
            },
        };
        self.emit(Event::DirectNotOpened { reason });
    }

    /// Follow the rooms the person was put in since the last look (task T317).
    fn follow_new_rooms(&mut self) {
        let Some(session) = self.session.as_mut() else { return };
        let listed = match session.list_rooms() {
            Ok(listed) => listed.unwrap_or_default(),
            Err(error) => {
                self.request_failed(error);
                return;
            }
        };
        self.publish_directs();
        let known = std::mem::replace(&mut self.listed, listed.iter().filter(|room| valid_room(room)).cloned().collect());
        let now_listed = &self.listed;
        self.left.retain(|room| !now_listed.contains(room));
        // A room listed before that had no place among the followed is not one the person was just put in.
        let (shown, rooms): (Vec<String>, Vec<String>) =
            listed.into_iter().filter(|room| self.follow_new(room)).partition(|room| known.contains(room));
        // Once the new rooms are followed and before the window lists them, so each is named from the start.
        self.publish_details();
        if !rooms.is_empty() {
            self.emit(Event::RoomsAdded { rooms });
        }
        if !shown.is_empty() {
            self.emit(Event::RoomsShown { rooms: shown });
        }
    }

    /// Follow `room`; whether it was not followed before and now is.
    fn follow_new(&mut self, room: &str) -> bool {
        if self.followed.contains(room) || self.follow(room).is_err() {
            return false;
        }
        // What was sent for it before (a meeting's call syncs a room nobody follows) was dropped: the window did not
        // list it yet.
        self.unread.remove(room);
        self.room_settings_sent.remove(room);
        // The person did not have this room: its newest message is news to them (T348).
        self.newest_sent.insert(room.to_owned(), 0);
        true
    }

    /// Turn one of the person's own settings for a room on or off (T346). The room's next sync reads the result back
    /// from the server, so the window shows what the server stored, not what was asked.
    fn set_room_setting(&mut self, room: String, setting: crewcraft_proto::room_settings::RoomSetting, on: bool) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::Failed(problem));
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.room_settings_offered() {
            return self.emit(Event::Failed(Problem::RoomSettingsNotOffered));
        }
        if setting == crewcraft_proto::room_settings::RoomSetting::MentionsOnly && !session.mentions_only_offered() {
            return self.emit(Event::Failed(Problem::MentionsOnlyNotOffered));
        }
        match session.set_room_setting(&room, setting, on) {
            Ok(_) => self.sync_room(&room, false),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Change the person's own sections of their room list (T447). The window shows what the server has then.
    fn edit_sections(&mut self, edit: &crewcraft_client_core::sections::Edit) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.sections_offered() {
            return self.emit(Event::Failed(Problem::SectionsNotOffered));
        }
        let before = self.sections.0;
        let made = session.edit_sections(&mut self.sections, edit);
        if self.sections.0 != before {
            self.emit(Event::Sections { offered: true, sections: self.sections.1.clone() });
        }
        match made {
            Ok(Ok(())) => {}
            Ok(Err(refused)) => self.emit(Event::Failed(Problem::Sections(refused))),
            Err(LabError::Chat(ChatError::Rejected(E_RATE_LIMITED))) => self.emit(Event::Failed(Problem::TooFast)),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Read what a message said before it was edited (T479).
    fn list_versions(&mut self, room: String, target: u64) {
        let answer = match self.session.as_mut().map(|session| session.earlier_versions(&room, target)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(read)) => Ok(read),
            Some(Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_MESSAGE)))) => Err("This message has been deleted.".to_owned()),
            Some(Err(LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED)))) => Err("You may not read its earlier versions any more.".to_owned()),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::Versions { room, target, answer });
    }

    /// Tell the server that the person is here, and the window who else is, when that is due (T481).
    fn say_here(&mut self) {
        if Instant::now() < self.next_here {
            return;
        }
        self.next_here = Instant::now() + HERE_EVERY;
        let idle_s = u32::try_from(self.last_used.elapsed().as_secs()).unwrap_or(crewcraft_client_core::presence::NOT_HERE - 1);
        let Some(session) = self.session.as_mut().filter(|session| session.presence_offered()) else { return };
        match session.here(idle_s, self.presence_known) {
            Ok(Some((known, presence))) => {
                self.presence_known = known;
                self.emit(Event::Presence(Some(presence)));
            }
            Ok(None) => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// The person used the app. After a while without, others see at once that they are back.
    fn in_use(&mut self) {
        let back = self.last_used.elapsed() > 2 * HERE_EVERY;
        self.last_used = Instant::now();
        if back {
            self.next_here = Instant::now();
            self.say_here();
        }
    }

    /// What an administrator asks about the people of the server, or changes (T572).
    fn administer(&mut self, act: AdminAct) {
        let changes = !matches!(
            act,
            AdminAct::People { .. }
                | AdminAct::Devices { .. }
                | AdminAct::Leaves { now: false, .. }
                | AdminAct::Rooms { .. }
                | AdminAct::RoomPeople { .. }
                | AdminAct::Kept { .. }
                | AdminAct::KeepFor { now: false, .. }
                | AdminAct::Look(LookAct::Read)
        );
        let kept_anew = matches!(act, AdminAct::KeepFor { now: true, .. });
        let answer = match self.session.as_mut().map(|session| session.administer(&self.endpoint, act.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(done)) => Ok(done),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => Err(crate::people_commands::refusal(&act, code).to_owned()),
            // Such an address is not even sent.
            Some(Err(LabError::Chat(ChatError::Request(_)))) => Err(crate::people_commands::refusal(&act, E_BAD_TEXT).to_owned()),
            Some(Err(error)) => {
                let problem = self.request_failed(error);
                Err(if changes && problem.ends_session() {
                    "The connection was lost before the server answered. It may have been done.".to_owned()
                } else {
                    problem.to_string()
                })
            }
        };
        // Their own app looks like that at once.
        if changes && matches!(act, AdminAct::Look(_)) {
            self.next_look_check = Instant::now();
        }
        // The person's own rooms say it from now on, without waiting for the next room list.
        if kept_anew && answer.is_ok() {
            self.follow_new_rooms();
        }
        self.emit(Event::Administered { act, answer });
    }

    /// What a moderator reads in rooms they need not be in (T495).
    fn look_into(&mut self, ask: crewcraft_proto::look_into::Ask) {
        let answer = match self.session.as_mut().map(|session| session.look_into(ask.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(page)) => Ok(page),
            Some(Err(LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED)))) => Err("Only moderators of this server can do this.".to_owned()),
            Some(Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM)))) => Err("There is no such room any more.".to_owned()),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::Looked { ask, answer });
    }

    /// One page of the files in all rooms (T493); with the first one, how much of the quota the files take.
    fn find_files(&mut self, ask: crewcraft_proto::file_pages::Ask) {
        if ask.after.is_none()
            && let Some(Ok(Some((used, quota)))) = self.session.as_mut().map(crate::signed_in::SignedInSession::storage_use)
        {
            self.emit(Event::Storage { used, quota });
        }
        let answer = match self.session.as_mut().map(|session| session.find_files(ask.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(page)) => Ok(page),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::FilePage { ask, answer });
    }

    /// One page of a search (T492).
    fn find(&mut self, ask: Ask) {
        let answer = match self.session.as_mut().map(|session| session.find(ask.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(page)) => Ok(page),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::Found { ask, answer });
    }

    /// Ask a poll (T488).
    fn post_poll(&mut self, room: String, poll: NewPoll) {
        let answer = match self.session.as_mut().map(|session| session.post_poll(&room, poll)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(_)) => Ok(()),
            Some(Err(LabError::Chat(ChatError::Rejected(E_TOO_MANY_POLLS)))) => {
                Err("Close a poll here first: no more can be open at once.".to_owned())
            }
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        let asked = answer.is_ok();
        self.emit(Event::PollPosted(answer));
        if asked {
            self.sync_room(&room, false);
            self.ask_polls();
        }
    }

    /// Choose in a poll, or end it (T488).
    fn change_poll(&mut self, change: impl FnOnce(&mut SignedInSession) -> Result<(), LabError>) {
        let why = match self.session.as_mut().map(change) {
            None => NOT_CONNECTED.to_owned(),
            Some(Ok(())) => return self.ask_polls(),
            Some(Err(LabError::Chat(ChatError::Rejected(E_POLL_CLOSED)))) => "That poll is closed.".to_owned(),
            Some(Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_MESSAGE)))) => "That poll is not there any more.".to_owned(),
            Some(Err(error)) => self.request_failed(error).to_string(),
        };
        self.emit(Event::PollFailed(why));
        // The window shows what the person chose at once: it hears that it is not so.
        self.polls_known.clear();
        self.ask_polls();
    }

    /// Ask what is behind the links in the open room's messages, as far as the server has not said it yet (T579).
    fn ask_links(&mut self) {
        let asked = self.links.to_ask();
        let Some(session) = self.session.as_mut().filter(|session| session.link_previews_offered()) else { return };
        if !asked.is_empty() {
            match session.link_previews(&asked) {
                Ok(rows) => self.links.heard(asked, rows),
                Err(error) => {
                    self.request_failed(error);
                    return;
                }
            }
        }
        if let Some((room, cards)) = self.links.news() {
            self.emit(Event::LinkCards { room, cards });
        }
    }

    /// Look what changed in the polls of the rooms on the screen (T488).
    fn ask_polls(&mut self) {
        for room in self.open.iter().chain(&self.beside).cloned().collect::<BTreeSet<_>>() {
            self.ask_polls_in(room);
        }
    }

    fn ask_polls_in(&mut self, room: String) {
        let Some(session) = self.session.as_mut().filter(|session| session.polls_offered()) else { return };
        let known = self.polls_known.get(&room).copied().unwrap_or(0);
        let names = self.poll_names.as_ref().filter(|(of, _)| *of == room).map_or(0, |(_, cursor)| *cursor);
        match session.polls(&room, known, names) {
            Ok(answer) => {
                self.polls_known.insert(room.clone(), answer.version);
                if let Some(polls) = answer.polls {
                    self.emit(Event::Polls { room, polls });
                }
            }
            // The person left the room a moment ago: the next poll of the server finds that out.
            Err(LabError::Chat(ChatError::Rejected(_))) => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Hand a message to the server to send later (T487).
    fn send_later(&mut self, draft: Draft, repeat: Option<Repeat>) {
        let send = |session: &mut SignedInSession| match repeat {
            Some(repeat) => session.send_repeatedly(draft, repeat),
            None => session.send_later(draft),
        };
        let answer = match self.session.as_mut().map(send) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(_)) => Ok(()),
            Some(Err(LabError::Chat(ChatError::Rejected(E_TOO_MANY_WAITING)))) => {
                Err(format!("{MAX_WAITING} of your messages wait already, which is as many as can."))
            }
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::KeptForLater(answer));
        self.refresh_waiting();
    }

    /// Look which messages wait to be sent (T487).
    fn refresh_waiting(&mut self) {
        let Some(session) = self.session.as_mut().filter(|session| session.later_offered()) else { return };
        match session.waiting(None) {
            Ok(waiting) => {
                if self.waiting_sent != waiting {
                    self.waiting_sent.clone_from(&waiting);
                    self.emit(Event::Waiting(waiting));
                }
            }
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Look what services suggest to the person (T553).
    fn refresh_suggestions(&mut self) {
        match self.session.as_mut().map(SignedInSession::suggestions) {
            Some(Ok(suggestions)) if self.suggestions_sent.as_ref() != Some(&suggestions) => {
                self.suggestions_sent = Some(suggestions.clone());
                self.emit(Event::Suggestions(suggestions));
            }
            Some(Err(error)) => {
                self.request_failed(error);
            }
            _ => {}
        }
    }

    /// Change a message that waits, or take it back (T487).
    fn waiting(&mut self, act: Act) {
        let why = match self.session.as_mut().map(|session| session.waiting(Some(act))) {
            None => NOT_CONNECTED.to_owned(),
            Some(Ok(waiting)) => {
                self.waiting_sent.clone_from(&waiting);
                // First, so that a suggestion that became one of these is in one list only.
                self.refresh_suggestions();
                return self.emit(Event::Waiting(waiting));
            }
            Some(Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_MESSAGE)))) => {
                // It was sent in the meantime, or taken back on another device.
                self.refresh_waiting();
                self.refresh_suggestions();
                "That message does not wait any more.".to_owned()
            }
            Some(Err(error)) => self.request_failed(error).to_string(),
        };
        self.emit(Event::WaitingFailed(why));
    }

    /// Send what the person says about the app (T506).
    fn send_feedback(&mut self, mut feedback: Feedback, picture: Option<&ColorImage>) {
        feedback.platform = platform();
        let mut send = || {
            let Some(session) = self.session.as_mut() else { return Err(NOT_CONNECTED.to_owned()) };
            if let Some(picture) = picture {
                let file = crewcraft_desktop_ui::pasted::png_within(picture, MAX_PICTURE);
                feedback.picture = file.ok_or("The picture could not be made ready. Send it without the picture.")?;
            }
            match session.send_feedback(&feedback) {
                Ok(answer) => feedback_words(answer),
                Err(error) => Err(self.request_failed(error).to_string()),
            }
        };
        let answer = send();
        self.emit(Event::FeedbackAnswered(answer));
    }

    /// Report a message to the moderators (T486).
    fn report(&mut self, room: &str, target: u64, reason: &str) {
        let answer = match self.session.as_mut().map(|session| session.report(room, target, reason)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(())) => Ok(()),
            Some(Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_PERSON)))) => {
                Err("This server has no moderators yet, so nobody would read it. Tell whoever runs the server.".to_owned())
            }
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::Reported(answer));
    }

    /// Look what people reported (T486). The server refuses that to whoever is no moderator, now or since the last time.
    fn refresh_reports(&mut self) {
        let Some(session) = self.session.as_mut().filter(|session| session.reports_offered()) else { return };
        let reports = match session.reports(None) {
            Ok(reports) => Some(reports),
            Err(LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED))) => None,
            Err(error) => {
                self.request_failed(error);
                return;
            }
        };
        if self.reports_sent != reports {
            self.reports_sent.clone_from(&reports);
            self.emit(Event::Reports(reports));
        }
    }

    /// Close a report, or delete the message it is of (T486).
    fn handle_report(&mut self, handle: Handle, number: u64) {
        let why = match self.session.as_mut().map(|session| session.reports(Some((handle, number)))) {
            None => NOT_CONNECTED.to_owned(),
            Some(Ok(reports)) => {
                self.reports_sent = Some(reports.clone());
                return self.emit(Event::Reports(Some(reports)));
            }
            Some(Err(LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED)))) => "The server did not allow that.".to_owned(),
            Some(Err(error)) => self.request_failed(error).to_string(),
        };
        self.emit(Event::ReportsFailed(why));
    }

    /// Ask how far the others in the open room have read, and with `set` change whether the person shows and sees that (T485).
    fn ask_receipts(&mut self, set: Option<bool>) {
        if set.is_none() && self.last_used.elapsed() >= WATCHED_FOR {
            return;
        }
        let room = self.open.clone().unwrap_or_default();
        let Some(session) = self.session.as_mut().filter(|session| session.receipts_offered()) else { return };
        match session.receipts(&room, set) {
            Ok(receipts) => {
                let now = Some((room, receipts));
                if self.receipts_sent != now {
                    self.receipts_sent.clone_from(&now);
                    now.into_iter().for_each(|(room, receipts)| self.emit(Event::Receipts { room, receipts }));
                }
            }
            // The person left the room a moment ago: the next poll finds that out.
            Err(LabError::Chat(ChatError::Rejected(_))) if set.is_none() => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Ask who else writes in the open room, and with `writing` say that the person does (T483).
    fn ask_writing(&mut self, writing: bool) {
        let watched = writing || self.last_used.elapsed() < WATCHED_FOR;
        let Some(room) = self.open.clone().filter(|_| watched) else { return self.tell_writing(String::new(), Vec::new()) };
        let Some(session) = self.session.as_mut().filter(|session| session.writing_offered()) else { return };
        match session.writing(&room, writing) {
            Ok(people) => self.tell_writing(room, people),
            // The person left the room a moment ago: the next poll finds that out.
            Err(LabError::Chat(ChatError::Rejected(_))) => self.tell_writing(room, Vec::new()),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    fn tell_writing(&mut self, room: String, people: Vec<String>) {
        let now = (room, people);
        if now.1 != self.writing_sent.1 || (!now.1.is_empty() && now.0 != self.writing_sent.0) {
            self.writing_sent = now.clone();
            self.emit(Event::Writing { room: now.0, people: now.1 });
        }
    }

    fn set_status(&mut self, choice: Choice, text: &str, minutes: u32) {
        let answer = match self.session.as_mut().map(|session| session.set_status(choice, text, minutes)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(())) => {
                self.next_here = Instant::now();
                self.say_here();
                Ok(())
            }
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::StatusSet(answer));
    }

    /// Say when the person is out of office, or that they are not (T513).
    fn set_absence(&mut self, absence: Option<Absence>) {
        let answer = match self.session.as_mut().map(|session| session.set_absence(absence)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(())) => {
                self.next_here = Instant::now();
                self.say_here();
                Ok(())
            }
            Some(Err(LabError::Chat(ChatError::Rejected(E_BAD_TEXT)))) => Err("The server does not take these times.".to_owned()),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::AbsenceSet(answer));
    }

    /// Find people, read a card, or give the person's own details (T560).
    fn directory(&mut self, ask: DirectoryAsk) {
        let answer = match self.session.as_mut().map(|session| session.directory(ask.clone())) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(answer)) => Ok(answer),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => Err(directory_refusal(code, &ask).to_owned()),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::Directory { ask, answer });
    }

    /// Make `picture` the person's profile picture; empty: they have none (T561).
    fn set_picture(&mut self, picture: Result<Vec<u8>, String>) {
        let answer = picture.and_then(|bytes| {
            let Some(session) = self.session.as_mut() else { return Err(NOT_CONNECTED.to_owned()) };
            session.picture(PictureAsk::Give { bytes }).map(|_| ()).map_err(|error| self.no_picture(error))
        });
        if answer.is_ok() {
            self.next_pictures = Instant::now();
            self.ask_pictures();
        }
        self.emit(Event::PictureSet(answer));
    }

    fn no_picture(&mut self, error: LabError) -> String {
        crate::pictures::why(error).unwrap_or_else(|error| self.request_failed(error).to_string())
    }

    /// Read the profile picture of `person` (T561).
    fn show_picture(&mut self, person: String) {
        let bytes = match self.session.as_mut().map(|session| session.picture(PictureAsk::Of { person: person.clone() })) {
            Some(Ok((_, Some(PictureAnswer::Bytes(bytes))))) => bytes,
            // Their letters stay.
            Some(Err(error)) => {
                self.no_picture(error);
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.emit(Event::Picture { person, bytes });
    }

    /// Tell the window who has a profile picture, when that is due and another list than before (T561).
    fn ask_pictures(&mut self) {
        let first = self.pictures_known == 0;
        if Instant::now() < self.next_pictures || (!first && self.last_used.elapsed() >= WATCHED_FOR) {
            return;
        }
        self.next_pictures = Instant::now() + PICTURES_EVERY;
        let Some(session) = self.session.as_mut().filter(|session| session.pictures_offered()) else { return };
        match session.picture(PictureAsk::List { known: self.pictures_known }) {
            Ok((known, Some(PictureAnswer::List(people)))) => {
                self.pictures_known = known;
                self.emit(Event::Pictures(people));
            }
            Ok(_) => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Say when the person works, or that they do not say (T559).
    fn set_work_hours(&mut self, hours: Option<Hours>) {
        let answer = match self.session.as_mut().map(|session| session.give_work_hours(hours)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(())) => {
                self.next_hours = Instant::now();
                self.ask_work_hours();
                Ok(())
            }
            Some(Err(LabError::Chat(ChatError::Rejected(E_BAD_TEXT)))) => Err("The server does not take these hours.".to_owned()),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::WorkHoursSet(answer));
    }

    /// Tell the window when people work, when that is due and another than before (T559).
    fn ask_work_hours(&mut self) {
        let first = self.hours_known == 0;
        if Instant::now() < self.next_hours || (!first && self.last_used.elapsed() >= WATCHED_FOR) {
            return;
        }
        self.next_hours = Instant::now() + HOURS_EVERY;
        let Some(session) = self.session.as_mut().filter(|session| session.work_hours_offered()) else { return };
        let answer = session.work_hours(self.hours_known).and_then(|answer| {
            // The person's clock moved since they were last here, by travel or by summer time: their hours move with it.
            let here = crewcraft_desktop_ui::offset_here(crate::local_clock::clock());
            let own = answer.as_ref().and_then(|(_, all)| all.own).filter(|own| first && own.offset != here);
            let Some(own) = own else { return Ok(answer) };
            session.give_work_hours(Some(Hours { offset: here, ..own }))?;
            session.work_hours(0)
        });
        match answer {
            Ok(Some((known, all))) => {
                self.hours_known = known;
                self.emit(Event::WorkHours(all));
            }
            Ok(None) => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Read the notes on the screen again, and say so when they are others than before (T558).
    fn read_notes(&mut self) {
        let Some(open) = self.open_notes.as_mut() else { return };
        open.asked = Instant::now();
        let (meeting, known) = (open.meeting, open.known);
        let answer = match self.session.as_mut().map(|session| session.notes(meeting, known.unwrap_or(0))) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(Some(notes))) => Ok(notes),
            Some(Ok(None)) if known.is_some() => return,
            Some(Ok(None)) => Ok(Notes::default()),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => {
                self.open_notes = None;
                Err(notes_refusal(code).to_owned())
            }
            Some(Err(error)) => {
                let problem = self.request_failed(error).to_string();
                // What was read once stays on the screen while the connection is away.
                if known.is_some() {
                    return;
                }
                Err(problem)
            }
        };
        if let (Ok(notes), Some(open)) = (&answer, self.open_notes.as_mut()) {
            open.known = Some(notes.version);
        }
        self.emit(Event::Notes { meeting, answer });
    }

    fn save_notes(&mut self, meeting: u64, version: u64, text: String) {
        let answer = match self.session.as_mut().map(|session| session.save_notes(meeting, version, &text)) {
            None => Err(Some(NOT_CONNECTED.to_owned())),
            Some(Ok(version)) => Ok(Notes { version, by: self.me.clone(), at_ms: wall_ms(), text }),
            Some(Err(LabError::Chat(ChatError::Rejected(E_CONFLICT)))) => Err(None),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => Err(Some(notes_refusal(code).to_owned())),
            Some(Err(error)) => Err(Some(self.request_failed(error).to_string())),
        };
        let conflict = answer == Err(None);
        if let (Ok(notes), Some(open)) = (&answer, self.open_notes.as_mut().filter(|open| open.meeting == meeting)) {
            open.known = Some(notes.version);
        }
        self.emit(Event::NotesSaved { meeting, answer });
        if conflict {
            self.open_notes = Some(OpenNotes { meeting, known: Some(version), asked: Instant::now() });
            self.read_notes();
        }
    }

    /// Read who will do what in a meeting, or change it (T566).
    fn meeting_roles(&mut self, room: &str, meeting: u64, act: CallAct) {
        let asks = act == CallAct::Look;
        let answer = self.session.as_mut().map(|session| {
            let roles = session.meeting_roles(meeting, act)?;
            let members = if asks && session.manages_members() { Some(session.list_members(room)?) } else { None };
            Ok((roles, members))
        });
        let (answer, members) = match answer {
            None => (Err(NOT_CONNECTED.to_owned()), None),
            Some(Ok((roles, members))) => (Ok(roles), members),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => (Err(roles_refusal(code).to_owned()), None),
            Some(Err(error)) => (Err(self.request_failed(error).to_string()), None),
        };
        self.emit(Event::MeetingRoles { meeting, answer, members });
    }

    /// Read who came to a meeting (T557).
    fn tell_attendance(&mut self, meeting: u64) {
        let answer = match self.session.as_mut().map(|session| session.attendance(meeting)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(read)) => Ok(read),
            Some(Err(LabError::Chat(ChatError::Rejected(code)))) => Err(meeting_refusal(code).to_owned()),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::Attendance { meeting, answer });
    }

    /// Read the calls the person had or missed (T480).
    fn list_calls(&mut self, missed: bool, before: u64) {
        let answer = match self.session.as_mut().map(|session| session.past_calls(missed, before)) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(read)) => Ok(read),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        };
        self.emit(Event::PastCalls { missed, before, answer });
    }

    /// Read the person's own devices (T469). Should that fail, `before` comes before the reason.
    fn list_devices(&mut self, before: &str) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::OwnDevicesFailed(NOT_CONNECTED.to_owned()));
        };
        match session.list_devices() {
            Ok(devices) => self.emit(Event::OwnDevices(devices)),
            Err(error) => {
                let problem = self.request_failed(error);
                self.emit(Event::OwnDevicesFailed(format!("{before}{problem}")));
            }
        }
    }

    /// Make an invitation for another device of the person (T630).
    fn invite_device(&mut self, code: Option<AuthenticatorCode>) {
        let answer = match self.session.as_mut().map(|session| session.invite_device(&self.endpoint, code)) {
            None => Err(NotInvited::Because(NOT_CONNECTED.to_owned())),
            Some(Ok(invited)) => Ok(invited),
            Some(Err(error)) => {
                Err(crate::device_commands::not_invited(&error).unwrap_or_else(|| NotInvited::Because(self.request_failed(error).to_string())))
            }
        };
        self.emit(Event::DeviceInvited(answer));
    }

    /// Sign out or remove devices of the person (T469). The window is told what there is then.
    fn end_device(&mut self, end: EndDevice) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::OwnDevicesFailed(NOT_CONNECTED.to_owned()));
        };
        let reason = match session.end_device(end) {
            Ok(_) => return self.list_devices("That is done, but the list could not be read again. "),
            Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_DEVICE))) => "That device is not there any more.".to_owned(),
            Err(LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED))) => "That is the device you are using. Sign out on it instead.".to_owned(),
            Err(error) => {
                let problem = self.request_failed(error);
                return self.emit(Event::OwnDevicesFailed(if problem.ends_session() {
                    "The connection was lost before the server answered. It may have been done.".to_owned()
                } else {
                    problem.to_string()
                }));
            }
        };
        self.emit(Event::OwnDevicesFailed(reason));
        self.list_devices("");
    }

    /// Look what the organization does not let the person do, and say so when it changed, or with `tell` when there is anything (T656).
    fn refresh_barred(&mut self, tell: bool) {
        let Some(session) = self.session.as_mut() else { return };
        match session.may_do() {
            Ok(barred) if barred != self.barred || tell && barred != Barred::default() => {
                self.barred = barred;
                self.emit(Event::Barred(barred));
            }
            Ok(_) => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Look whether another of the person's devices changed the sections (T447).
    fn refresh_sections(&mut self) {
        let Some(session) = self.session.as_mut().filter(|session| session.sections_offered()) else { return };
        match session.list_sections(self.sections.0) {
            Ok(Some(read)) => {
                self.sections = read;
                self.emit(Event::Sections { offered: true, sections: self.sections.1.clone() });
            }
            Ok(None) => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Send the room's settings when they differ from the last ones sent (or always with `force`).
    fn publish_room_settings(&mut self, room: &str, force: bool) {
        let state = self.session.as_mut().and_then(|session| session.room_settings(room));
        let Some(state) = state else { return };
        if force || self.room_settings_sent.get(room) != Some(&state.settings) {
            self.room_settings_sent.insert(room.to_owned(), state.settings);
            self.emit(Event::RoomSettings { room: room.to_owned(), settings: state.settings });
        }
    }

    /// Whether what is unread in `room` only arrived there, while the person was at its end and the computer in use.
    fn arrived_in_front(&self, room: &str, state: &ReadState) -> bool {
        let there = self.looking.as_ref().is_some_and(|(at, _)| at == room) && self.on_screen(room);
        there && read_as_it_arrives(state, self.caught_up.get(room).copied(), self.last_used.elapsed())
    }

    /// Mark read what arrived in `room` and is in front of the person (T484).
    fn read_along(&mut self, room: &str) {
        let Some(mut state) = self.session.as_mut().and_then(|session| session.read_state(room)) else { return };
        let through = self.looking.as_ref().map_or(0, |(_, through)| *through);
        if through > state.position && self.arrived_in_front(room, &state) {
            let Some(session) = self.session.as_mut() else { return };
            if let Err(error) = session.mark_read(room, through).and_then(|_| session.sync(room)) {
                self.request_failed(error);
                return;
            }
            let before = state.revision;
            let Some(read) = session.read_state(room) else { return };
            state = read;
            // This app's own change. With a second one, another device changed it too.
            if state.revision == before + 1 {
                self.caught_up.insert(room.to_owned(), state.revision);
            }
        }
        if state.unread == 0 {
            self.caught_up.insert(room.to_owned(), state.revision);
        }
    }

    /// Whether to keep to itself until the next poll that `room` has unread messages: they just arrived in front of the
    /// person, and the window is about to say so. Its count would go up and down with every message.
    fn about_to_be_read(&mut self, room: &str) -> bool {
        let Some(state) = self.session.as_mut().and_then(|session| session.read_state(room)) else { return false };
        let wait = self.arrived_in_front(room, &state) && !self.waited;
        if self.looking.as_ref().is_none_or(|(at, _)| at == room) {
            self.waited = wait;
        }
        wait
    }

    fn publish_read_state(&mut self, room: &str, force: bool) -> bool {
        let state = self.session.as_mut().and_then(|session| session.read_state(room));
        let Some(state) = state else { return false };
        let count = u32::try_from(state.unread).unwrap_or(u32::MAX);
        if self.unread.get(room) != Some(&count) {
            self.unread.insert(room.to_owned(), count);
            self.emit(Event::Unread { room: room.to_owned(), count });
        }
        if force || self.read_states_sent.get(room) != Some(&state) {
            self.read_states_sent.insert(room.to_owned(), state.clone());
            self.emit(Event::ReadState { room: room.to_owned(), state });
        }
        true
    }

    fn post(&mut self, room: String, text: String) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::PostFailed { room, text, problem });
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::PostFailed { room, text, problem: Problem::NotSignedIn });
        };
        let sent = match self.marking {
            Some(importance) => session.marked(importance, |session| session.post(&room, &text)),
            None => session.post(&room, &text),
        };
        match sent {
            Ok(cursor) => {
                self.emit(Event::Posted { room: room.clone(), cursor });
                self.sync_room(&room, false);
            }
            // The person was taken out of the room before the app heard (task T319a).
            Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(&room) => {
                self.drop_room(&room);
                self.emit(Event::PostFailed { room, text, problem: Problem::NotInRoom });
            }
            Err(error) => {
                let problem = problem(error);
                self.emit(Event::PostFailed { room, text, problem });
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                }
            }
        }
    }

    /// Upload a file to attach (task T330e): `Uploaded`, or `Failed`; or, with `put`, for the library of the room (T542).
    fn send_file(&mut self, room: String, put: Option<Put>, from: From) {
        let problem = if self.session.is_none() {
            Problem::NotSignedIn
        } else if !valid_room(&room) {
            Problem::InvalidRoom
        } else {
            return self.transfers.upload(room, put, from);
        };
        self.emit(Event::Failed(problem));
        self.not_sent(For { room, put, name: from.name() }, NotPut::Refused(problem.to_string()));
    }

    fn stop_transfer(&mut self, transfer: u64) {
        if let Some(to) = self.transfers.stop(transfer, self.session.as_mut()) {
            self.not_sent(to, NotPut::Stopped);
        }
    }

    /// Say that a file will not be sent.
    fn not_sent(&mut self, to: For, why: NotPut) {
        let For { room, put, name } = to;
        self.emit(match put {
            None => Event::NotAdded { room },
            Some(Put::Share { share, seen }) => {
                let why = if let NotPut::Refused(why) = why { why } else { "It was stopped.".to_owned() };
                Event::Library(News::Share { ask: library_shares::Ask::Save { share, seen, file: [0; 16] }, answer: Err(why) })
            }
            Some(_) => Event::Library(News::Put { room, name, answer: Err(why) }),
        });
    }

    /// What the window asked about the stickers (task T641).
    fn stickers(&mut self, ask: stickers::Ask) {
        let (added, answer) = match ask {
            stickers::Ask::List => return self.list_stickers(),
            stickers::Ask::Add { file, name } => (true, self.ask_stickers(|session| session.add_sticker(file, &name))),
            stickers::Ask::Remove { file } => (false, self.ask_stickers(|session| session.remove_sticker(file))),
        };
        self.emit(Event::Stickers(if added { stickers::News::Added(answer) } else { stickers::News::Removed(answer) }));
        if !added {
            self.list_stickers();
        }
    }

    fn list_stickers(&mut self) {
        let all = self.ask_stickers(SignedInSession::stickers);
        self.emit(Event::Stickers(stickers::News::All(all)));
    }

    fn ask_stickers<T>(&mut self, ask: impl FnOnce(&mut SignedInSession) -> Result<T, LabError>) -> Result<T, String> {
        match self.session.as_mut().map(ask) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(answer)) => Ok(answer),
            Some(Err(error @ LabError::Chat(ChatError::Rejected(_)))) => Err(crate::sticker_commands::why(&error)),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        }
    }

    /// What the window asked about the tabs of a room (task T645).
    fn tabs(&mut self, ask: tabs::Ask) {
        match ask {
            tabs::Ask::Change { room, change } => {
                let answer = self.ask_tabs(|session| session.change_tabs(&room, change.clone())).map(drop);
                if answer.is_ok() {
                    self.read_tabs();
                }
                self.emit(Event::Tabs(tabs::News::Changed { room, change, answer }));
            }
            tabs::Ask::Notes { room, tab } => {
                self.open_tab = Some(OpenTab { room, tab, known: None, asked: Instant::now() });
                self.read_tab_notes();
            }
            tabs::Ask::SaveNotes { room, tab, version, text } => self.save_tab_notes(room, tab, version, text),
            tabs::Ask::CloseNotes => self.open_tab = None,
        }
    }

    fn ask_tabs<T>(&mut self, ask: impl FnOnce(&mut SignedInSession) -> Result<T, LabError>) -> Result<T, String> {
        match self.session.as_mut().map(ask) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(answer)) => Ok(answer),
            Some(Err(error @ LabError::Chat(ChatError::Rejected(_)))) => Err(crate::tab_commands::why(&error)),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        }
    }

    /// Read the tabs of the open room, and say so when they are others than before.
    fn read_tabs(&mut self) {
        let Some(room) = self.open.clone().filter(|_| self.session.as_ref().is_some_and(SignedInSession::tabs_offered)) else { return };
        // A room the person is no longer in is found out, and told of, when it is read.
        let Ok(tabs) = self.ask_tabs(|session| session.tabs(&room)) else { return };
        if self.tabs_sent.as_ref().is_none_or(|(of, sent)| *of != room || *sent != tabs) {
            self.tabs_sent = Some((room.clone(), tabs.clone()));
            self.emit(Event::Tabs(tabs::News::All { room, tabs }));
        }
    }

    /// Read the notes of the tab on the screen again, and say so when they are others than before.
    fn read_tab_notes(&mut self) {
        let Some(open) = self.open_tab.as_mut() else { return };
        open.asked = Instant::now();
        let (room, tab, known) = (open.room.clone(), open.tab, open.known);
        let answer = self.ask_tabs(|session| session.tab_notes(&room, tab, known.unwrap_or(0)));
        let answer = match answer {
            Ok(None) if known.is_some() => return,
            Ok(notes) => Ok(notes.unwrap_or_default()),
            // What was read once stays on the screen while the connection is away.
            Err(_) if known.is_some() && self.session.is_none() => return,
            Err(why) => {
                self.open_tab = None;
                Err(why)
            }
        };
        if let (Ok(notes), Some(open)) = (&answer, self.open_tab.as_mut()) {
            open.known = Some(notes.version);
        }
        self.emit(Event::Tabs(tabs::News::Notes { room, tab, answer }));
    }

    fn save_tab_notes(&mut self, room: String, tab: u32, version: u64, text: String) {
        let save = crewcraft_proto::tabs::TabAsk::Save { tab, version, text: text.clone() };
        let answer = match self.session.as_mut().map(|session| session.change_tabs(&room, save)) {
            Some(Err(LabError::Chat(ChatError::Rejected(E_CONFLICT)))) => Err(None),
            Some(Ok(version)) => Ok(Notes { version, by: self.me.clone(), at_ms: wall_ms(), text }),
            Some(Err(error @ LabError::Chat(ChatError::Rejected(_)))) => Err(Some(crate::tab_commands::why(&error))),
            Some(Err(error)) => Err(Some(self.request_failed(error).to_string())),
            None => Err(Some(NOT_CONNECTED.to_owned())),
        };
        let conflict = answer == Err(None);
        if let (Ok(notes), Some(open)) = (&answer, self.open_tab.as_mut().filter(|open| open.room == room && open.tab == tab)) {
            open.known = Some(notes.version);
        }
        self.emit(Event::Tabs(tabs::News::NotesSaved { room: room.clone(), tab, answer }));
        if conflict {
            self.open_tab = Some(OpenTab { room, tab, known: Some(version), asked: Instant::now() });
            self.read_tab_notes();
        }
    }

    /// What the window asked of a library (task T542).
    fn library(&mut self, ask: library::Ask) {
        match ask {
            library::Ask::Show { room, at } => {
                self.library.show(room, at);
                self.read_library(true);
            }
            library::Ask::Close => self.library.close(),
            library::Ask::More { room, at, after } => {
                let answer = self.ask_library(|session| session.library_page(&room, at, Some(after.clone())));
                self.emit(Event::Library(News::Page { room, at, after: Some(after), answer }));
            }
            library::Ask::Versions { room, entry } => {
                let answer = self.ask_library(|session| session.document_versions(&room, entry));
                self.emit(Event::Library(News::Versions { room, entry, answer }));
            }
            library::Ask::Change { room, change } => {
                let answer = self.ask_library(|session| session.change_library(&room, change.clone())).map(drop);
                self.emit(Event::Library(News::Changed { room, change, answer }));
                self.read_library(true);
            }
            library::Ask::Find(ask) => {
                let answer = self.ask_library(|session| session.find_documents(ask.clone()));
                self.emit(Event::Library(News::Found { ask, answer }));
            }
            library::Ask::Share(ask) => self.share(ask),
            // `open_folder` comes with a file manager.
            library::Ask::OpenFolder { .. } => self.emit(Event::Library(News::Opened(Err("This device has no file manager for it.".to_owned())))),
            library::Ask::ShutFolders => self.shut_folders(),
            library::Ask::Put { room, put, path } => self.send_file(room, Some(put), From::Path(path)),
            library::Ask::Attach { room, file, name, size } => {
                let answer = self.ask_library(|session| session.take_file(&room, file, &name));
                self.emit(match answer {
                    Ok(file) => Event::Uploaded { room, file, name, size },
                    Err(why) => Event::Library(News::NotAttached { room, name, why }),
                });
            }
        }
    }

    /// Show a folder in the computer's file manager (task T550). The file manager asks for what is there while it opens, so that
    /// happens on another thread.
    fn open_folder(&mut self, room: &str, folder: u32, manager: Arc<dyn FileManager>) {
        let names = self.ask_library(|session| library_tree::names_of(session, room, folder));
        let names = names.and_then(|names| names.ok_or_else(|| "It is not shown there: the room is archived, or the folder is gone.".to_owned()));
        let opening = names.and_then(|names| {
            let (steps, opened) = (self.to_self.clone(), self.to_self.clone());
            let folders = match self.folders.take() {
                Some(folders) => Ok(folders),
                None => Folders::start(wall_ms(), manager, move |step| steps.send(Input::Step(step)).is_ok()).map(|folders| (folders, false)),
            };
            let opening = folders.and_then(|folders| {
                let done = move |answer| drop(opened.send(Input::FolderOpened(answer)));
                self.folders.insert(folders).0.open(names, done)
            });
            opening.map_err(|error| error.to_string())
        });
        if let Err(why) = opening {
            self.emit(Event::Library(News::Opened(Err(why))));
        }
    }

    fn folder_opened(&mut self, answer: io::Result<()>) {
        // They were asked back meanwhile.
        let Some((_, is_there)) = &mut self.folders else { return };
        *is_there |= answer.is_ok();
        if !*is_there {
            self.folders = None;
        }
        self.emit(Event::Library(News::Opened(answer.map_err(|error| error.to_string()))));
    }

    /// The person has to sign in again before anything of a library is asked.
    fn leave_libraries(&mut self) {
        self.library.close();
        self.shut_folders();
    }

    fn shut_folders(&mut self) {
        if self.folders.take().is_some() {
            self.emit(Event::Library(News::Shut));
        }
    }

    /// What the server answers, or why it does not.
    fn ask_library<T>(&mut self, ask: impl FnOnce(&mut SignedInSession) -> Result<T, LabError>) -> Result<T, String> {
        match self.session.as_mut().map(ask) {
            None => Err(NOT_CONNECTED.to_owned()),
            Some(Ok(answer)) => Ok(answer),
            Some(Err(LabError::Chat(ChatError::Unsupported))) => Err(NOT_THERE.to_owned()),
            Some(Err(error @ LabError::Chat(ChatError::Rejected(_)))) => Err(crate::library_commands::why(&error)),
            Some(Err(error)) => Err(self.request_failed(error).to_string()),
        }
    }

    /// Read what the window shows of a library, and tell it when that is news, or was `asked` for.
    fn read_library(&mut self, asked: bool) {
        let Some((room, at)) = self.library.place().filter(|_| asked || self.session.is_some()) else { return };
        match self.ask_library(|session| session.library_page(&room, at, None)) {
            Ok(page) => {
                if let Some(news) = self.library.read(page, asked) {
                    self.emit(Event::Library(news));
                }
            }
            // The folder is gone, or the person is out of the room. A lost connection is told of anyway.
            Err(why) if asked || self.session.is_some() => {
                self.library.close();
                self.emit(Event::Library(News::Page { room, at, after: None, answer: Err(why) }));
            }
            Err(_) => {}
        }
    }

    /// What the window asked about links to a document (task T547).
    fn share(&mut self, ask: library_shares::Ask) {
        let answer = self.ask_library(|session| crate::library_desk::share(session, &ask)).and_then(|answer| answer);
        self.emit(Event::Library(News::Share { ask, answer }));
    }

    /// A file for a library is on the server: put it there.
    fn put_in_library(&mut self, to: For, put: Put, file: &crate::signed_in::Uploaded) {
        if let Put::Share { share, seen } = put {
            return self.share(library_shares::Ask::Save { share, seen, file: file.file });
        }
        let answer = match self.session.as_mut().map(|session| crate::library_desk::put(session, &to.room, put, file)) {
            None => Err(NotPut::Refused(NOT_CONNECTED.to_owned())),
            Some(Ok(answer)) => answer,
            Some(Err(error)) => Err(NotPut::Refused(self.request_failed(error).to_string())),
        };
        self.emit(Event::Library(News::Put { room: to.room, name: to.name, answer }));
        self.read_library(false);
    }

    /// One part of a file on its way (task T527).
    fn transfer(&mut self) {
        if self.transfers.is_empty() {
            return self.fetch_package();
        }
        let Some(outcome) = self.session.as_mut().and_then(|session| self.transfers.step(session)) else { return };
        match outcome {
            Outcome::Uploaded { to: to @ For { put: Some(put), .. }, file } => self.put_in_library(to, put, &file),
            Outcome::Uploaded { to: For { room, .. }, file } => {
                self.emit(Event::Uploaded { room, file: file.file, name: file.name, size: file.size })
            }
            Outcome::Saved(path) => {
                let opens = crate::saved_file::mark(&path) && crate::saved_file::opens(&path);
                self.emit(Event::Saved { path, opens });
            }
            Outcome::Preview { file, bytes } => self.emit(Event::Preview { file, bytes }),
            Outcome::Failed { error, not_added } => {
                let problem = match error {
                    FileOpError::Local(kind) => Problem::LocalFile(kind),
                    FileOpError::Lab(LabError::Chat(ChatError::Unsupported)) => Problem::FilesNotOffered,
                    FileOpError::Lab(error) => problem(error),
                };
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                } else {
                    self.emit(Event::Failed(problem));
                }
                if let Some(to) = not_added {
                    self.not_sent(to, NotPut::Refused(problem.to_string()));
                }
            }
        }
    }

    /// Start or join a call (task T360a2).
    fn call_start(&mut self, room: String, video: bool) {
        let result = self.session.as_mut().map(|session| session.call_start(&room, video));
        self.entered_call(room, result);
    }

    fn call_join(&mut self, room: String, call: u64) {
        // Back to a call on hold, from another one: that is on hold then.
        let on_hold = self.held.iter().any(|held| held.is(&room, call));
        if on_hold && self.in_call.is_some() && !self.hold_call() {
            return;
        }
        let result =
            self.session.as_mut().map(|session| session.call(&room, call, |room, call| crewcraft_proto::request::Request::CallJoin { room, call }));
        self.entered_call(room, result);
    }

    fn entered_call(&mut self, room: String, result: Option<Result<u64, LabError>>) {
        match result {
            None => self.emit(Event::Failed(Problem::NotSignedIn)),
            Some(Ok(call)) => {
                // One call at a time: leave the one this app was in.
                let entered = Some((room.clone(), call));
                let anew = self.in_call != entered;
                if anew && let Some(old_room) = self.hang_up() {
                    self.emit(Event::LeftCall { room: old_room, reason: None });
                }
                self.in_call = entered;
                // It was on hold: its keys are those it had, and somebody muted stays so.
                if anew && let Some(at) = self.held.iter().position(|held| held.is(&room, call)) {
                    let held = self.held.remove(at);
                    (self.crypto, self.muted) = (held.crypto, held.muted);
                    self.say_held(None);
                }
                // Others see that they are in a call.
                self.next_here = Instant::now();
                self.next_heartbeat = Instant::now() + CALL_HEARTBEAT;
                self.emit(Event::InCall { room: room.clone(), call });
                self.sync_room(&room, false);
                if anew {
                    self.call_act(CallAct::Look);
                    self.connect_sound();
                }
            }
            Some(Err(error)) => {
                let refused = matches!(error, LabError::Chat(ChatError::Rejected(_)));
                self.request_failed(error);
                if refused {
                    self.held_over(&room);
                }
            }
        }
    }

    /// One step of this app's call keys (task T360d3): publish and seal what the server's view asks for, open what was
    /// sealed to this person, and say when the call's security changed.
    fn step_call_keys(&mut self) {
        let Some((room, call)) = self.in_call.clone() else { return };
        let me = self.me.clone();
        if self.crypto.as_ref().is_none_or(|crypto| crypto.call() != call) {
            self.crypto = crewcraft_call_crypto::CallCrypto::new(call, &me).ok();
            self.security_sent = None;
        }
        let (Some(session), Some(crypto)) = (self.session.as_mut(), self.crypto.as_mut()) else { return };
        let Some(replaced) = exchange_keys(session, crypto, &room, call) else { return };
        if replaced {
            // Out of it here only: the person is still in the call.
            self.out_of_call(false);
            return self.emit(Event::LeftCall { room, reason: Some("You are in this call on another device now.".to_owned()) });
        }
        let state = (call, crypto.sending_kid(), crypto.received_from());
        if self.security_sent.as_ref() != Some(&state) {
            self.security_sent = Some(state.clone());
            self.emit(Event::CallSecurity { room, call: state.0, kid: state.1, from: state.2 });
        }
        // Every time: someone's next key changes nothing above, and the sound takes the same keys again as nothing new.
        self.order_keys();
    }

    /// This app is in no call: its sound ends, and the microphone closes. Returns the room of the call it was in. `left`:
    /// the person went themself.
    fn out_of_call(&mut self, left: bool) -> Option<String> {
        if let (Some(sound), Some((_, call))) = (&self.sound, &self.in_call) {
            self.call_reports.push((self.me.clone(), *call, sound.how_it_was(left)));
            let too_many = self.call_reports.len().saturating_sub(MAX_CALL_REPORTS);
            self.call_reports.drain(..too_many);
        }
        let room = self.in_call.take().map(|(room, _)| room);
        self.crypto = None;
        self.security_sent = None;
        self.sound = None;
        self.credential = None;
        self.next_sound = None;
        self.sound_wait = SOUND_RETRY;
        self.muted = false;
        self.call_now = None;
        self.ringing.clear();
        self.hand_over = None;
        // What the sound still reported is for no call.
        self.calls_entered += 1;
        self.send_call_reports();
        room
    }

    /// Tell the server how the sound of the calls was that the person is out of (task T580). Without a connection they
    /// wait for the next one; a server that does not count them, or refuses one, does not hear it again.
    fn send_call_reports(&mut self) {
        while let Some(session) = self.session.as_mut()
            && let Some((of, call, report)) = self.call_reports.first()
        {
            if *of == self.me && session.call_reports_offered() {
                match session.call_report(*call, *report) {
                    Ok(()) | Err(LabError::Chat(ChatError::Rejected(_))) => {}
                    // Whatever asks next finds out what is wrong with the connection.
                    Err(_) => return,
                }
            }
            self.call_reports.remove(0);
        }
    }

    /// Put the call this app is in on hold (task T649): the person stays in it, and hears nothing and is not heard until they
    /// join it again. Whether that is so now.
    fn hold_call(&mut self) -> bool {
        let Some((room, call)) = self.in_call.clone() else { return false };
        let result = match self.session.as_mut() {
            None => return self.refuse_hold(Problem::NotSignedIn),
            Some(session) if !session.call_hold_offered() => return self.refuse_hold(Problem::CallHoldNotOffered),
            Some(session) => session.call_act(&room, call, CallAct::Hold),
        };
        if let Err(error) = result {
            self.request_failed(error);
            return false;
        }
        let crypto = self.crypto.take();
        self.held.push(HeldCall { room: room.clone(), call, crypto, muted: self.muted, next_heartbeat: Instant::now() + CALL_HEARTBEAT });
        self.say_held(None);
        // How its sound was is told once, when the person is out of it.
        self.sound = None;
        self.out_of_call(true);
        self.emit(Event::LeftCall { room, reason: None });
        true
    }

    /// Ring `person` into the call this app is in (task T650).
    fn call_ring(&mut self, person: String, new_room: bool, leave: bool) {
        let outcome = self.ring_in(&person, new_room, leave).unwrap_or_else(RingOutcome::Not);
        self.emit(Event::CallRing { person, outcome });
    }

    fn ring_in(&mut self, person: &str, new_room: bool, leave: bool) -> Result<RingOutcome, String> {
        let (room, call) = self.in_call.clone().ok_or("You are in no call.")?;
        let session = self.session.as_mut().ok_or("The app is not connected to the server right now. Try again once it is.")?;
        if !session.call_hold_offered() {
            return Err("This server cannot ring somebody into a call.".to_owned());
        }
        if !session.call_guests(&room).is_empty() {
            return Err("Nobody can be rung into a call with guests. Ask them to join the meeting from their calendar.".to_owned());
        }
        if new_room {
            return self.go_on_with(person, &room, leave);
        }
        match session.call_act(&room, call, CallAct::Ring(person.to_owned())) {
            Ok(now) if now.rung.iter().any(|rung| rung == person) => {
                self.ringing.push(person.to_owned());
                self.hand_over = leave.then(|| person.to_owned());
                Ok(RingOutcome::Rings)
            }
            Ok(_) => Err(format!("{person} is in the call already.")),
            Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_PERSON))) => Ok(RingOutcome::NotInRoom),
            Err(LabError::Chat(ChatError::Rejected(_))) => Err("Nobody can be rung into this call.".to_owned()),
            Err(error) => Err(self.request_failed(error).to_string()),
        }
    }

    /// Go on with the call in a new room, with everybody who is in it and `person`, and ring them there. Nobody is moved: each
    /// joins it or not. This person leaves the call of `room`.
    fn go_on_with(&mut self, person: &str, room: &str, leave: bool) -> Result<RingOutcome, String> {
        let open = self.session.as_mut().and_then(|session| session.calls(room).0).ok_or("The call is over.")?;
        let mut people: Vec<String> = open.participants.into_iter().filter(|who| *who != self.me).collect();
        people.push(person.to_owned());
        let names = people.iter().chain([&self.me]).map(|who| who.split('@').next().unwrap_or(who));
        let name: String = names.collect::<Vec<_>>().join(", ").chars().take(ROOM_NAME_CHARS).collect();
        let new = self.made_room(&New::Room, name.trim(), &people)?;
        let muted = self.muted;
        self.call_start(new.clone(), open.video);
        if self.in_call.as_ref().is_none_or(|(in_room, _)| *in_room != new) {
            return Err(format!("The room \"{name}\" was made, and the call could not begin in it."));
        }
        if muted {
            self.mute(true);
        }
        for who in &people {
            self.call_act(CallAct::Ring(who.clone()));
        }
        self.ringing = people;
        self.hand_over = leave.then(|| person.to_owned());
        Ok(RingOutcome::GoesOnIn(new))
    }

    /// Who of those this person rings has joined the call of `room`, and who let it ring; whether it can be left to them now.
    fn who_answered(&mut self, room: &str) {
        if self.ringing.is_empty() && self.hand_over.is_none() {
            return;
        }
        let Some((rung, session)) = self.call_now.as_ref().map(|now| &now.rung).zip(self.session.as_mut()) else { return };
        let Some(open) = session.calls(room).0 else { return };
        let is_in = |who: &String| open.participants.contains(who);
        let (ringing, over): (Vec<_>, Vec<_>) = std::mem::take(&mut self.ringing).into_iter().partition(|who| rung.contains(who));
        self.ringing = ringing;
        let mut silent: Vec<String> = over;
        if !silent.is_empty() {
            // They may have joined since the room was read.
            self.sync_room(room, false);
            let open = self.session.as_mut().and_then(|session| session.calls(room).0);
            silent.retain(|who| open.as_ref().is_some_and(|open| !open.participants.contains(who)));
        }
        if let Some(person) = self.hand_over.take_if(|person| is_in(person) && open.participants.len() > 2) {
            if let Some(room) = self.hang_up() {
                self.emit(Event::LeftCall { room, reason: Some(format!("{person} is in the call now, and you have left it.")) });
            }
            return;
        }
        // Nobody rings any more who could make it possible.
        if self.ringing.is_empty() {
            self.hand_over = None;
        }
        for person in silent {
            self.emit(Event::CallRing { person, outcome: RingOutcome::NoAnswer });
        }
    }

    fn refuse_hold(&mut self, problem: Problem) -> bool {
        self.emit(Event::Failed(problem));
        false
    }

    fn say_held(&mut self, over: Option<String>) {
        let calls = self.held.iter().map(|held| (held.room.clone(), held.call)).collect();
        self.emit(Event::HeldCalls { calls, over });
    }

    /// The call of `room` that is on hold, if there is one, is over for this person.
    fn held_over(&mut self, room: &str) {
        if let Some(at) = self.held.iter().position(|held| held.room == room) {
            self.held.remove(at);
            self.say_held(Some(room.to_owned()));
        }
    }

    fn forget_held(&mut self) {
        if !self.held.is_empty() {
            self.held.clear();
            self.say_held(None);
        }
    }

    /// The keys of the call on hold in `room`: whoever comes meanwhile gets this person's, and they theirs. The person may
    /// have gone on with the call on another device.
    fn step_held_keys(&mut self, room: &str) {
        let (Some(session), Some(at)) = (self.session.as_mut(), self.held.iter().position(|held| held.room == room)) else { return };
        let HeldCall { call, crypto, .. } = &mut self.held[at];
        if crypto.as_mut().and_then(|crypto| exchange_keys(session, crypto, room, *call)) == Some(true) {
            self.held.remove(at);
            self.say_held(None);
        }
    }

    /// Stay in the calls on hold. The server forgets in a restart that they are, and hears it again.
    fn held_heartbeats(&mut self) {
        let now = Instant::now();
        let due: Vec<(String, u64)> = self.held.iter().filter(|held| held.next_heartbeat <= now).map(|held| (held.room.clone(), held.call)).collect();
        for (room, call) in due {
            // First whether it goes on on another device, which must not be put on hold by this one.
            self.sync_room(&room, false);
            let me = self.me.clone();
            let (Some(session), Some(held)) = (self.session.as_mut(), self.held.iter_mut().find(|held| held.is(&room, call))) else { continue };
            held.next_heartbeat = now + CALL_HEARTBEAT;
            let told = match session.call_act(&room, call, CallAct::Look) {
                Ok(how) if !how.held.contains(&me) => session.call_act(&room, call, CallAct::Hold),
                told => told,
            };
            match told.map_err(problem) {
                Ok(_) => {}
                Err(Problem::Refused(_)) => self.held_over(&room),
                Err(problem) if problem.ends_session() => return self.fail_connection(problem, true),
                Err(_) => {}
            }
        }
    }

    /// Leave every call, whatever the server says to it.
    fn leave_calls(&mut self) {
        self.hang_up();
        if let Some(session) = self.session.as_mut() {
            for HeldCall { room, call, .. } in &self.held {
                let _ = session.call(room, *call, |room, call| crewcraft_proto::request::Request::CallLeave { room, call });
            }
        }
        self.forget_held();
    }

    /// Leave the call this app is in, if any, whatever the server says to it.
    fn hang_up(&mut self) -> Option<String> {
        if let (Some((room, call)), Some(session)) = (&self.in_call, self.session.as_mut()) {
            let _ = session.call(room, *call, |room, call| crewcraft_proto::request::Request::CallLeave { room, call });
        }
        self.out_of_call(true)
    }

    /// Between two polls, in a call: read its room, so that a key reaches the sound soon after someone comes or goes,
    /// and try the media server again when it is time (task T451).
    fn call_turn(&mut self) {
        self.next_call_turn = Instant::now() + CALL_TURN.min(self.config.poll_interval);
        if self.next_sound.is_some_and(|at| at <= Instant::now()) {
            self.connect_sound();
        }
        if let Some((room, _)) = self.in_call.clone() {
            self.sync_room(&room, false);
            self.call_act(CallAct::Look);
            self.who_answered(&room);
        }
    }

    fn mute(&mut self, on: bool) {
        self.muted = on;
        if let Some(sound) = &self.sound {
            sound.order(Order::Mute(on));
        }
    }

    /// Whether this person may do `part`, a bit of `call_roles`, in the call this app is in; if not, that is said. The media
    /// server passes nothing on that they may not send, so doing it anyway would only look as if it worked (task T565).
    fn may_in_call(&mut self, part: u8) -> bool {
        let may = self.call_now.as_ref().is_none_or(|now| now.allows(&self.me) & part != 0);
        if !may {
            self.emit(Event::Failed(Problem::OnlyPresenters(part)));
        }
        may
    }

    /// Stop what this person may not do any more. What they may do again is theirs to begin.
    fn stop_what_is_not_allowed(&mut self) {
        let Some(allowed) = self.call_now.as_ref().map(|now| now.allows(&self.me)) else { return };
        if allowed & call_roles::SPEAK == 0 && !self.muted {
            self.mute(true);
        }
        let Some(sound) = &self.sound else { return };
        if allowed & call_roles::SHOW == 0 {
            sound.order(Order::Camera(false));
        }
        if allowed & call_roles::SHARE == 0 {
            sound.order(Order::Screen(None));
        }
    }

    /// Do `act` in the call this app is in, and hear how the call is then (task T510). When somebody muted everybody else
    /// since the last answer, this app mutes its microphone; what was before it entered is over.
    fn call_act(&mut self, act: CallAct) {
        let Some((room, call)) = self.in_call.clone() else { return };
        let asked = act != CallAct::Look;
        // The connection may be coming back: what was asked for is not done, and says so.
        let Some(session) = self.session.as_mut() else {
            if asked {
                self.emit(Event::Failed(Problem::NotSignedIn));
            }
            return;
        };
        if !session.call_acts_offered() {
            if asked {
                self.emit(Event::Failed(Problem::CallActsNotOffered));
            }
            return;
        }
        if act.is_about_roles() && !session.call_roles_offered() {
            return self.emit(Event::Failed(Problem::CallRolesNotOffered));
        }
        if act.is_about_groups() && !session.call_groups_offered() {
            return self.emit(Event::Failed(Problem::CallGroupsNotOffered));
        }
        match session.call_act(&room, call, act) {
            Ok(now) => {
                let muted = self.call_now.as_ref().is_some_and(|before| now.muted_ms > before.muted_ms) && now.muted_by != self.me;
                let anew = self.call_now.as_ref() != Some(&now);
                if anew {
                    self.call_now = Some(now.clone());
                    self.emit(Event::CallNow(now));
                }
                if muted {
                    self.mute(true);
                }
                if anew {
                    self.stop_what_is_not_allowed();
                }
            }
            // The call ended, or they left the room, a moment ago: the heartbeat finds that out.
            Err(LabError::Chat(ChatError::Rejected(_))) if !asked => {}
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Start the call's sound if it does not run, and ask it for an offer to the media server (task T451).
    fn connect_sound(&mut self) {
        self.next_sound = None;
        let (Some((room, call)), Some(session)) = (self.in_call.clone(), self.session.as_mut()) else { return };
        if !session.call_media_offered() {
            return self.emit(Event::CallSound(CallSoundState::only(SoundLink::NotOffered)));
        }
        let Some(devices) = self.devices.clone() else {
            return self.emit(Event::CallSound(CallSoundState::only(SoundLink::NotHere)));
        };
        if self.sound.is_none() {
            let (to_self, of) = (self.to_self.clone(), self.calls_entered);
            let report = move |report| {
                let _ = to_self.send(Input::Sound(of, report));
            };
            self.sound = CallSound::start(devices, self.muted, report).ok();
            self.order_keys();
        }
        let Some(session) = self.session.as_mut() else { return };
        match session.call_media(&room, call) {
            Ok(Some((address, credential))) => {
                self.credential = Some(credential);
                match &self.sound {
                    Some(sound) => sound.order(Order::Connect(address)),
                    None => self.sound_lost(),
                }
            }
            Ok(None) => self.sound_lost(),
            Err(error) => self.sound_failed(error),
        }
    }

    fn sound_report(&mut self, report: Report) {
        match report {
            Report::Offer(offer) => {
                let (Some((room, call)), Some(credential), Some(session)) = (self.in_call.clone(), self.credential.take(), self.session.as_mut())
                else {
                    return self.sound_lost();
                };
                match session.call_offer(&room, call, credential, offer) {
                    Ok(Some(answer)) => {
                        if let Some(sound) = &self.sound {
                            sound.order(Order::Answer(answer));
                        }
                    }
                    Ok(None) => self.sound_lost(),
                    Err(error) => self.sound_failed(error),
                }
            }
            Report::Lost => self.sound_lost(),
            Report::State(state) => {
                if state.link == SoundLink::Connected {
                    self.sound_wait = SOUND_RETRY;
                }
                self.emit(Event::CallSound(state));
            }
            Report::Pictures(state) => self.emit(Event::CallPictures(state)),
        }
    }

    /// The server did not help the sound along. A refusal says nothing about the call, which the heartbeat looks after.
    fn sound_failed(&mut self, error: LabError) {
        let problem = problem(error);
        self.sound_lost();
        if problem.ends_session() {
            self.fail_connection(problem, true);
        }
    }

    /// There is no session with the media server: try again, a little later every time.
    fn sound_lost(&mut self) {
        self.next_sound = Some(Instant::now() + self.sound_wait);
        self.sound_wait = (self.sound_wait * 2).min(SOUND_RETRY_MAX);
    }

    /// Give the sound the keys as they are now.
    fn order_keys(&self) {
        if let (Some(sound), Some(crypto)) = (&self.sound, &self.crypto) {
            let key = zeroize::Zeroizing::new(crypto.sender_key().to_vec());
            sound.order(Order::Keys { kid: crypto.sending_kid(), key, others: crypto.received() });
        }
    }

    fn call_leave(&mut self, room: String, call: u64) {
        if self.in_call.as_ref() == Some(&(room.clone(), call)) {
            self.out_of_call(true);
        }
        if let Some(at) = self.held.iter().position(|held| held.is(&room, call)) {
            self.held.remove(at);
            self.say_held(None);
        }
        // A refusal means the call already ended or this person had left it: either way they are out.
        let result =
            self.session.as_mut().map(|session| session.call(&room, call, |room, call| crewcraft_proto::request::Request::CallLeave { room, call }));
        if let Some(Err(error)) = result {
            let problem = problem(error);
            if problem.ends_session() {
                self.fail_connection(problem, true);
            }
        }
        self.emit(Event::LeftCall { room: room.clone(), reason: None });
        self.sync_room(&room, false);
    }

    /// Send the call heartbeat when it is due (REQUIREMENTS 2.5, every 20 seconds). A refusal means the call ended or
    /// this person may no longer be in it: leave and say why. A network error keeps the call and tries again.
    fn heartbeat(&mut self) {
        let Some((room, call)) = self.in_call.clone() else { return };
        if Instant::now() < self.next_heartbeat {
            return;
        }
        self.next_heartbeat = Instant::now() + CALL_HEARTBEAT;
        let Some(session) = self.session.as_mut() else { return };
        match session.call(&room, call, |room, call| crewcraft_proto::request::Request::CallHeartbeat { room, call }) {
            Ok(_) => {}
            Err(error) => match problem(error) {
                Problem::Refused(code) => {
                    self.out_of_call(false);
                    let reason = if code == 1 { "You are no longer in this room, so you left the call." } else { "The call ended." };
                    self.emit(Event::LeftCall { room, reason: Some(reason.to_owned()) });
                }
                other => {
                    if other.ends_session() {
                        self.fail_connection(other, true);
                    }
                }
            },
        }
    }

    /// A reply in a thread (task T340b): as `post`.
    fn reply(&mut self, room: String, parent: u64, text: String) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::ReplyFailed { room, parent, text, problem });
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::ReplyFailed { room, parent, text, problem: Problem::NotSignedIn });
        };
        match session.reply(&room, parent, &text) {
            Ok(cursor) => {
                self.emit(Event::Posted { room: room.clone(), cursor });
                self.sync_room(&room, false);
            }
            // The person was taken out of the room before the app heard (task T319a).
            Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(&room) => {
                self.drop_room(&room);
                self.emit(Event::PostFailed { room, text, problem: Problem::NotInRoom });
            }
            Err(error) => {
                let problem = problem(error);
                self.emit(Event::ReplyFailed { room, parent, text, problem });
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                }
            }
        }
    }

    /// A quote reply (task T342b): as `post`.
    fn quote(&mut self, room: String, quoted: u64, text: String, files: Vec<[u8; 16]>) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::PostFailed { room, text, problem });
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::PostFailed { room, text, problem: Problem::NotSignedIn });
        };
        if !session.quotes_offered() {
            return self.emit(Event::PostFailed { room, text, problem: Problem::QuotesNotOffered });
        }
        let sent = match self.marking {
            Some(importance) => session.marked(importance, |session| session.quote(&room, quoted, &text, files)),
            None => session.quote(&room, quoted, &text, files),
        };
        match sent {
            Ok(cursor) => {
                self.emit(Event::Posted { room: room.clone(), cursor });
                self.sync_room(&room, false);
            }
            // The person was taken out of the room before the app heard (task T319a).
            Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(&room) => {
                self.drop_room(&room);
                self.emit(Event::PostFailed { room, text, problem: Problem::NotInRoom });
            }
            Err(error) => {
                let problem = match problem(error) {
                    Problem::Refused(E_NO_SUCH_MESSAGE) => Problem::QuotedGone,
                    other => other,
                };
                self.emit(Event::PostFailed { room, text, problem });
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                }
            }
        }
    }

    /// Post a marked message (task T441): as `post`, `post_files` or `quote`.
    fn marked(&mut self, importance: Importance, post: Command) {
        let offered = self.session.as_ref().is_none_or(SignedInSession::marks_offered);
        self.marking = Some(importance);
        match post {
            Command::Post { room, text } | Command::PostFiles { room, text, .. } | Command::Quote { room, text, .. } if !offered => {
                self.emit(Event::PostFailed { room, text, problem: Problem::MarksNotOffered });
            }
            Command::Post { room, text } => self.post(room, text),
            Command::PostFiles { room, text, files } => self.post_files(room, text, files),
            Command::Quote { room, quoted, text, files } => self.quote(room, quoted, text, files),
            _ => {}
        }
        self.marking = None;
    }

    /// The urgent message `room` has for the person, when that changes (task T441; see `Event::Urgent`).
    fn publish_urgent(&mut self, room: &str, marks: &[(u64, Importance)], lines: &[Shown], top: u64) {
        let from = *self.urgent_from.entry(room.to_owned()).or_insert_with(|| self.newest_sent.get(room).copied().unwrap_or(top));
        let Some(session) = self.session.as_mut() else { return };
        let read = session.read_state(room).filter(|_| self.open.as_deref() != Some(room)).map_or(0, |state| state.position);
        let urgent = marks.iter().rev().filter(|(cursor, importance)| *importance == Importance::Urgent && *cursor > read).find_map(|(cursor, _)| {
            lines.iter().find_map(|entry| match entry {
                Shown::Line(line) if line.cursor == *cursor && !line.author.eq_ignore_ascii_case(&self.me) => Some(line.clone()),
                _ => None,
            })
        });
        let recent = |cursor: u64, session: &mut SignedInSession| {
            let sent = session.sent_times(room).into_iter().find_map(|(at, ms)| (at == cursor).then_some(ms));
            sent.is_some_and(|ms| wall_ms().saturating_sub(ms) < URGENT_MS)
        };
        let urgent = urgent.filter(|line| line.cursor > from || recent(line.cursor, session));
        let cursor = urgent.as_ref().map(|line| line.cursor);
        if self.urgent_sent.get(room).copied().flatten() != cursor {
            self.urgent_sent.insert(room.to_owned(), cursor);
            self.emit(Event::Urgent { room: room.to_owned(), line: urgent });
        }
    }

    /// Forward a message (task T440): `Forwarded`, or `NotForwarded` with why.
    fn forward(&mut self, from: String, cursor: u64, to: String) {
        let refused = |from, to, reason: String| Event::NotForwarded { from, cursor, to, reason };
        if let Err(problem) = self.follow(&to) {
            return self.emit(refused(from, to, problem.to_string()));
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(refused(from, to, Problem::NotSignedIn.to_string()));
        };
        if !session.forwards_offered() {
            return self.emit(refused(from, to, "This server does not forward messages.".to_owned()));
        }
        match session.forward(&from, cursor, &to) {
            Ok(_) => {
                self.sync_room(&to, false);
                self.emit(Event::Forwarded { from, cursor, to });
            }
            Err(LabError::Chat(ChatError::Rejected(code))) => {
                // The person was taken out of the room before the app heard (task T319a).
                if code == E_NO_SUCH_ROOM && self.synced.contains(&to) {
                    self.drop_room(&to);
                }
                self.emit(refused(from, to, forward_refusal(code)));
            }
            Err(error) => {
                let problem = problem(error);
                self.emit(refused(from, to, format!("{problem} It may have arrived all the same.")));
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                }
            }
        }
    }

    /// A post with files (task T330e): as `post`.
    fn post_files(&mut self, room: String, text: String, files: Vec<[u8; 16]>) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::PostFailed { room, text, problem });
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::PostFailed { room, text, problem: Problem::NotSignedIn });
        };
        let sent = match self.marking {
            Some(importance) => session.marked(importance, |session| session.post_files(&room, &text, files)),
            None => session.post_files(&room, &text, files),
        };
        match sent {
            Ok(cursor) => {
                self.emit(Event::Posted { room: room.clone(), cursor });
                self.sync_room(&room, false);
            }
            // The person was taken out of the room before the app heard (task T319a).
            Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(&room) => {
                self.drop_room(&room);
                self.emit(Event::PostFailed { room, text, problem: Problem::NotInRoom });
            }
            Err(error) => {
                let problem = problem(error);
                self.emit(Event::PostFailed { room, text, problem });
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                }
            }
        }
    }

    /// Save a file (task T330e): `Saved`, or `Failed`. With no `to`, a new file in the Downloads folder.
    fn save(&mut self, file: [u8; 16], size: u64, name: String, to: Option<std::path::PathBuf>) {
        if self.session.is_none() {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        }
        self.transfers.save(file, size, name, to);
    }

    /// A message search (task T320c): `SearchResults`, or `Failed` (`SearchNotOffered` from a server without search).
    fn search(&mut self, query: String) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        match session.search(&query) {
            Ok(Some(hits)) => {
                let hits =
                    hits.into_iter().map(|hit| Found { room: hit.room, cursor: hit.cursor, author: hit.author, snippet: hit.snippet }).collect();
                self.emit(Event::SearchResults { query, hits });
            }
            Ok(None) => self.emit(Event::Failed(Problem::SearchNotOffered)),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// The file list (task T331b).
    fn list_files(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        // How much of the quota the files take, with the list (task T332b).
        if let Ok(Some((used, quota))) = session.storage_use() {
            self.emit(Event::Storage { used, quota });
        }
        let Some(session) = self.session.as_mut() else { return };
        match session.list_files() {
            Ok(Some(files)) => self.emit(Event::Files { files }),
            Ok(None) => self.emit(Event::Failed(Problem::FilesNotOffered)),
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    fn pin_message(&mut self, room: String, target: u64, on: bool) {
        if self.session.as_ref().is_some_and(|session| !session.pins_saved()) {
            return self.emit(Event::Failed(Problem::PinsSavedNotOffered));
        }
        self.change(room, |session, room| session.pin(room, target, on));
    }

    fn save_message(&mut self, room: String, target: u64, on: bool) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.pins_saved() {
            return self.emit(Event::Failed(Problem::PinsSavedNotOffered));
        }
        match session.save_message(&room, target, on) {
            Ok(_) => {
                self.saved_requested = true;
                self.refresh_saved(true);
            }
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// Refresh references against the server's current messages and memberships (T343), including an empty result
    /// after the last saved message was deleted or the person lost access to its room.
    fn refresh_saved(&mut self, force: bool) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        if !session.pins_saved() {
            self.saved_requested = false;
            return self.emit(Event::Failed(Problem::PinsSavedNotOffered));
        }
        match session.saved_messages() {
            Ok(messages) => {
                if force || self.saved_sent.as_ref() != Some(&messages) {
                    self.saved_sent = Some(messages.clone());
                    self.emit(Event::SavedMessages { messages });
                }
            }
            Err(error) => {
                self.saved_requested = false;
                self.saved_sent = None;
                self.emit(Event::SavedMessages { messages: Vec::new() });
                self.request_failed(error);
            }
        }
    }

    fn refresh_activity(&mut self, force: bool, explicit: bool) {
        let Some(session) = self.session.as_ref() else {
            if explicit {
                self.emit(Event::ActivityFailed { problem: Problem::NotSignedIn, refresh: true });
            }
            return;
        };
        if !session.activities() {
            self.activity_polling = false;
            if explicit {
                self.emit(Event::ActivityFailed { problem: Problem::ActivityNotOffered, refresh: true });
            }
            return;
        }
        if !self.activity_polling {
            return;
        }
        let filter = self.activity_filter.unwrap_or(ActivityFilter::Badge);
        self.fetch_activity(filter, force);
    }

    fn fetch_activity(&mut self, filter: ActivityFilter, force: bool) -> bool {
        let Some(session) = self.session.as_mut() else { return false };
        match session.activity(filter) {
            Ok(snapshot) => {
                let changed = if filter == ActivityFilter::Badge {
                    self.activity_badge_sent.as_ref() != Some(&snapshot)
                } else {
                    self.activity_sent.as_ref().is_none_or(|(of, old)| *of != filter || old != &snapshot)
                };
                if force || changed {
                    if filter == ActivityFilter::Badge {
                        self.activity_badge_sent = Some(snapshot.clone());
                    } else {
                        self.activity_sent = Some((filter, snapshot.clone()));
                    }
                    self.emit(Event::Activity { filter, snapshot });
                }
                true
            }
            Err(error) => {
                self.activity_polling = false;
                self.activity_sent = None;
                self.emit(Event::ActivityFailed { problem: problem(error), refresh: true });
                self.request_failed(error);
                false
            }
        }
    }

    fn mark_activity_seen(&mut self, through: u64) {
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::ActivityFailed { problem: Problem::NotSignedIn, refresh: false });
        };
        match session.mark_activity_seen(through) {
            Ok(_) => {
                self.activity_polling = true;
                self.refresh_activity(true, true);
            }
            Err(error) => {
                let issue = if error == LabError::Chat(ChatError::Unsupported) { Problem::ActivityNotOffered } else { problem(error) };
                self.emit(Event::ActivityFailed { problem: issue, refresh: false });
                if error != LabError::Chat(ChatError::Unsupported) {
                    self.request_failed(error);
                }
            }
        }
    }

    /// An edit or a deletion of one of the person's own messages (task T316): report `Changed`, then sync the room.
    /// A refusal (someone else's message, say) is reported and leaves the session open.
    fn change(&mut self, room: String, apply: impl FnOnce(&mut SignedInSession, &str) -> Result<u64, LabError>) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::Failed(problem));
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::Failed(Problem::NotSignedIn));
        };
        match apply(session, &room) {
            Ok(cursor) => {
                self.emit(Event::Changed { room: room.clone(), cursor });
                self.sync_room(&room, false);
            }
            Err(error) => {
                self.request_failed(error);
            }
        }
    }

    /// The new text of a message (task T316): as `change`, but the text comes back when it was not saved.
    fn edit(&mut self, room: String, target: u64, text: String) {
        if let Err(problem) = self.follow(&room) {
            return self.emit(Event::EditFailed { room, target, text, problem });
        }
        let Some(session) = self.session.as_mut() else {
            return self.emit(Event::EditFailed { room, target, text, problem: Problem::NotSignedIn });
        };
        match session.edit(&room, target, &text) {
            Ok(cursor) => {
                self.emit(Event::Changed { room: room.clone(), cursor });
                self.sync_room(&room, false);
            }
            Err(error) => {
                let problem = problem(error);
                self.emit(Event::EditFailed { room, target, text, problem });
                if problem.ends_session() {
                    self.fail_connection(problem, true);
                }
            }
        }
    }

    /// Sync every followed room, the open one first. With no room followed, ping so the server does not close the
    /// idle connection.
    fn poll(&mut self, force: bool) {
        self.next_poll = Instant::now() + self.config.poll_interval;
        self.heartbeat();
        self.held_heartbeats();
        self.say_here();
        self.ask_work_hours();
        self.ask_pictures();
        self.refresh_activity(force, false);
        if self.saved_requested {
            self.refresh_saved(force);
        }
        self.polls += 1;
        if self.polls >= LIST_EVERY {
            self.polls = 0;
            self.follow_new_rooms();
            // Not every change to who is in a room writes a line there (the operator's tool, a continued archive).
            self.list_members(false);
            self.read_library(false);
            self.read_tabs();
            self.refresh_sections();
            self.refresh_barred(false);
            self.refresh_reports();
            self.refresh_waiting();
            self.refresh_suggestions();
        }
        if self.followed.is_empty() && self.open_guest_lobby.is_none() && self.open_notes.is_none() && self.open_tab.is_none() {
            if let Some(session) = self.session.as_mut()
                && let Err(error) = session.ping()
            {
                self.request_failed(error);
            }
            return;
        }
        // One request says which rooms changed (task T354). A server that cannot say, or a failed request, leaves
        // every room to be read, as before.
        let stamps = self.room_stamps();
        let mut rooms: Vec<String> = self.open.iter().cloned().collect();
        rooms.extend(self.followed.iter().filter(|room| Some(*room) != self.open.as_ref()).cloned());
        for room in rooms {
            if self.session.is_none() || self.gone || self.shared.stopped() {
                return;
            }
            let stamp = stamps.as_ref().and_then(|stamps| stamps.get(&room).copied());
            if !force && self.nothing_new(&room, stamp) {
                continue;
            }
            // The stamp was read before the room: a change between the two shows as a difference at the next poll
            // and costs one more read, never a missed change.
            let read = self.sync_to_end(&room, force);
            match stamp.filter(|_| read) {
                Some(stamp) => self.read_at.insert(room, stamp),
                None => self.read_at.remove(&room),
            };
        }
        self.poll_open_guest_lobby();
        if self.session.is_some() && self.open_notes.as_ref().is_some_and(|open| open.asked.elapsed() >= NOTES_EVERY) {
            self.read_notes();
        }
        if self.session.is_some() && self.open_tab.as_ref().is_some_and(|open| open.asked.elapsed() >= NOTES_EVERY) {
            self.read_tab_notes();
        }
        // After the room was read: who wrote and sent their message is not said to write.
        if self.session.is_some() && !self.gone {
            self.ask_writing(false);
        }
        if self.session.is_some() && !self.gone {
            self.ask_receipts(None);
        }
        // Also after it was read: the message that asks a poll is there first.
        if self.session.is_some() && !self.gone && self.last_used.elapsed() < WATCHED_FOR {
            self.ask_polls();
            self.ask_links();
        }
        self.next_poll = Instant::now() + self.config.poll_interval;
    }

    /// The server's stamp for each of the person's rooms: its head and their change stamp (task T354). `None` from a
    /// server that cannot say, and after a failed request, which is reported.
    fn room_stamps(&mut self) -> Option<BTreeMap<String, (u64, u64)>> {
        match self.session.as_mut()?.room_stamps() {
            Ok(rows) => Some(rows?.into_iter().map(|row| (row.room, (row.head, row.stamp))).collect()),
            Err(error) => {
                self.request_failed(error);
                None
            }
        }
    }

    /// Whether reading `room` again would bring nothing new: the server's stamp for it is the one it had when the
    /// room was last read to its end. The rooms on the screen and the room of the call this app is in are always read: the
    /// person is looking at the first, and the second exchanges the call's keys.
    fn nothing_new(&self, room: &str, stamp: Option<(u64, u64)>) -> bool {
        let in_call = self.in_call.as_ref().is_some_and(|(in_room, _)| in_room == room);
        let watched = self.on_screen(room) || in_call || self.held.iter().any(|held| held.room == room);
        !watched && stamp.is_some() && self.read_at.get(room).copied() == stamp
    }

    fn poll_open_guest_lobby(&mut self) {
        // Calendar can show rooms beyond the chat sidebar's follow limit. Keep one such lobby fresh while it is open.
        let Some((room, _)) = self.open_guest_lobby.clone().filter(|(room, _)| !self.followed.contains(room)) else { return };
        let Some(session) = self.session.as_mut() else { return };
        match session.sync(&room) {
            Ok(_) | Err(LabError::Chat(ChatError::HistoryGap { .. })) => {
                self.publish_room_settings(&room, false);
                self.publish_guest_waiting(&room);
            }
            Err(error) => {
                if let Problem::Refused(_) = self.request_failed(error) {
                    self.clear_guest_room(&room);
                }
            }
        }
    }

    /// Sync one room. The open room's snapshot is sent when it changed (or always with `force`); every followed
    /// room's unread count is sent when it changed.
    fn sync_room(&mut self, room: &str, force: bool) {
        self.sync_to_end(room, force);
    }

    /// As `sync_room`; whether the room was read to its end without a failure, so that nothing is left to ask for
    /// until the server says it changed (task T354).
    fn sync_to_end(&mut self, room: &str, force: bool) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        let result = session.sync(room);
        let epoch = session.recovery_epoch(room);
        let recovered = epoch > self.recovery_epochs.get(room).copied().unwrap_or(0);
        let recovered_lines = if recovered { session.room_shown(room) } else { None };
        let notice = session.gap_notice(room);
        if let Some(notice) = notice
            && self.gaps_sent.get(room) != Some(&notice)
        {
            self.gaps_sent.insert(room.to_owned(), notice.clone());
            self.emit(Event::Gap { room: room.to_owned(), notice });
        }
        if recovered {
            self.recovery_epochs.insert(room.to_owned(), epoch);
            self.emit(Event::Recovered { room: room.to_owned() });
        }
        // The ranges that can be loaded on request, when they change; after `Recovered`, which replaces the room (T353).
        if let Some(session) = self.session.as_mut() {
            let ranges = session.unloaded(room);
            if self.unloaded_sent.get(room).map_or(!ranges.is_empty(), |sent| *sent != ranges) || (recovered && !ranges.is_empty()) {
                self.unloaded_sent.insert(room.to_owned(), ranges.clone());
                self.emit(Event::Unloaded { room: room.to_owned(), ranges });
            }
        }
        // Personal settings are complete even when the room's history has a gap (T346).
        self.publish_room_settings(room, force);
        let mut failure = None;
        let lines = match result {
            Ok((_, lines)) => {
                self.synced.insert(room.to_owned());
                lines
            }
            Err(error) if recovered => {
                failure = Some(error);
                recovered_lines.unwrap_or_default()
            }
            Err(LabError::Chat(ChatError::HistoryGap { reached, head })) if reached < head => {
                self.publish_guest_waiting(room);
                let pinned = self.session.as_mut().and_then(|session| session.pinned(room));
                if force || self.pins_sent.get(room) != Some(&pinned) {
                    self.pins_sent.insert(room.to_owned(), pinned.clone());
                    self.emit(Event::Pin { room: room.to_owned(), pinned });
                }
                self.publish_read_state(room, force);
                self.emit(Event::Failed(Problem::HistoryGap));
                return false;
            }
            // The server no longer knows the person in a room it synced for them: they left it or were taken out of it
            // (task T319a).
            Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))) if self.synced.contains(room) => {
                self.drop_room(room);
                return false;
            }
            Err(error) => {
                // A room the server refuses (for example one the person is not in) is not polled again.
                if let Problem::Refused(_) = self.request_failed(error) {
                    self.clear_guest_room(room);
                    self.followed.remove(room);
                    if self.open.as_deref() == Some(room) {
                        self.open = None;
                    }
                    self.beside.remove(room);
                }
                return false;
            }
        };
        self.publish_guest_waiting(room);
        let is_open = self.open.as_deref() == Some(room);
        if let Some(session) = self.session.as_mut() {
            let pinned = session.pinned(room);
            if force || recovered || self.pins_sent.get(room) != Some(&pinned) {
                self.pins_sent.insert(room.to_owned(), pinned.clone());
                self.emit(Event::Pin { room: room.to_owned(), pinned });
            }
        }
        // The files the room's messages carry, when they change (task T330e).
        if let Some(session) = self.session.as_mut() {
            let files: Vec<(u64, Vec<crewcraft_proto::push::AttachedFile>)> = session.attachments(room).into_iter().collect();
            if recovered || (!files.is_empty() && self.files_sent.get(room) != Some(&files)) {
                self.files_sent.insert(room.to_owned(), files.clone());
                self.emit(Event::Attachments { room: room.to_owned(), files });
            }
        }
        // The room's open call and its history lines, when they change (task T360a2).
        if let Some(session) = self.session.as_mut() {
            let calls = session.calls(room);
            let guests = session.call_guests(room);
            let rung = session.rung(room);
            let describes = session.describes_rooms();
            let changed = recovered
                || match self.calls_sent.get(room) {
                    Some(last) => *last != calls,
                    None => calls.0.is_some() || !calls.1.is_empty(),
                };
            if changed {
                let before = self.calls_sent.insert(room.to_owned(), calls.clone()).and_then(|(open, _)| open).map(|open| open.call);
                let began = calls.0.as_ref().map(|open| open.call).filter(|call| Some(*call) != before);
                self.emit(Event::Calls { room: room.to_owned(), open: calls.0, lines: calls.1 });
                // What was open at the first read of a room began before the person came (as for `newest_sent`, below).
                if let Some(call) = began.filter(|_| self.newest_sent.contains_key(room)) {
                    self.emit(Event::Ring { room: room.to_owned(), call });
                }
                // A new line may say that someone was added, removed or given a role.
                self.moderates.remove(room);
                if self.members_open.as_ref().is_some_and(|(open, _)| open == room) {
                    self.list_members(false);
                }
                // Or that the room has another tab.
                if self.open.as_deref() == Some(room) {
                    self.read_tabs();
                }
                // Or that the room has another name or topic: the next poll reads the list (task T319c).
                if describes {
                    self.polls = LIST_EVERY;
                }
            }
            if let Some((call, number, by)) = rung.filter(|(call, number, _)| self.rung_sent.get(room) != Some(&(*call, *number))) {
                self.rung_sent.insert(room.to_owned(), (call, number));
                self.emit(Event::Rung { room: room.to_owned(), call, by });
            }
            if recovered || self.guests_sent.get(room).map_or(!guests.is_empty(), |last| *last != guests) {
                self.guests_sent.insert(room.to_owned(), guests.clone());
                self.emit(Event::CallGuests { room: room.to_owned(), guests });
            }
        }
        // The lines that link back to the archives the room continues, when they change (task T352).
        if let Some(session) = self.session.as_mut() {
            let lines = session.continued_lines(room);
            let changed = recovered || self.continued_sent.get(room).map_or(!lines.is_empty(), |last| *last != lines);
            if changed {
                self.continued_sent.insert(room.to_owned(), lines.clone());
                self.emit(Event::Continuations { room: room.to_owned(), lines });
            }
        }
        // A meeting line means a meeting changed, perhaps on another device: the calendar reads its week again (T370b2).
        let changes = self.session.as_ref().map_or(self.meeting_changes_seen, SignedInSession::meeting_changes);
        if changes != self.meeting_changes_seen {
            self.meeting_changes_seen = changes;
            self.refresh_meetings();
        }
        // The call's keys, for the call this app is in (task T360d3).
        if failure.is_none() && self.in_call.as_ref().is_some_and(|(in_room, _)| in_room == room) {
            self.step_call_keys();
        } else if failure.is_none() {
            self.step_held_keys(room);
        }
        // An archive room, and its original times when they change (task T350d2).
        if let Some(session) = self.session.as_mut()
            && let Some(times) = session.archive(room)
            && (recovered || self.archive_sent.get(room) != Some(&times))
        {
            self.archive_sent.insert(room.to_owned(), times.clone());
            self.emit(Event::Archive { room: room.to_owned(), times });
        } else if let Some(session) = self.session.as_mut() {
            // And any other room's, when they change (task T439).
            let times = session.sent_times(room);
            if session.archive(room).is_none() && (recovered || self.times_sent.get(room).map_or(!times.is_empty(), |last| *last != times)) {
                self.times_sent.insert(room.to_owned(), times.clone());
                self.emit(Event::Times { room: room.to_owned(), times });
            }
        }
        // Who reacted with what, when it changes; an empty list once the last reaction goes (task T341b).
        if let Some(session) = self.session.as_mut() {
            let reactions = session.reactions(room);
            let changed = recovered
                || match self.reactions_sent.get(room) {
                    Some(last) => *last != reactions,
                    None => !reactions.is_empty(),
                };
            if changed {
                self.reactions_sent.insert(room.to_owned(), reactions.clone());
                self.emit(Event::Reactions { room: room.to_owned(), reactions });
            }
        }
        // The room's threads, when they change (task T340b).
        if let Some(session) = self.session.as_mut() {
            let parents: Vec<(u64, u64)> = session.parents(room).into_iter().collect();
            if recovered || self.threads_sent.get(room).map_or(!parents.is_empty(), |last| *last != parents) {
                self.threads_sent.insert(room.to_owned(), parents.clone());
                self.emit(Event::Threads { room: room.to_owned(), parents });
            }
        }
        // What the room's quote replies quote, when that changes (task T342b).
        if let Some(session) = self.session.as_mut() {
            let quotes = session.quotes(room);
            if recovered || self.quotes_sent.get(room).map_or(!quotes.is_empty(), |last| *last != quotes) {
                self.quotes_sent.insert(room.to_owned(), quotes.clone());
                self.emit(Event::Quotes { room: room.to_owned(), quotes });
            }
        }
        // Where the room's forwarded messages come from, when that changes (task T440).
        if let Some(session) = self.session.as_mut() {
            let origins = session.origins(room);
            if recovered || self.origins_sent.get(room).map_or(!origins.is_empty(), |last| *last != origins) {
                self.origins_sent.insert(room.to_owned(), origins.clone());
                self.emit(Event::Origins { room: room.to_owned(), origins });
            }
        }
        // Which messages are important or urgent, when that changes (task T441).
        let marks = self.session.as_mut().map(|session| session.marks_in(room)).unwrap_or_default();
        if recovered || self.marks_sent.get(room).map_or(!marks.is_empty(), |last| *last != marks) {
            self.marks_sent.insert(room.to_owned(), marks.clone());
            self.emit(Event::Marks { room: room.to_owned(), marks: marks.clone() });
        }
        let on_screen = self.on_screen(room);
        if on_screen || recovered {
            if on_screen {
                let newest = lines.iter().filter_map(|entry| if let Shown::Line(line) = entry { Some(line.cursor) } else { None }).max();
                let seen = self.seen.entry(room.to_owned()).or_insert(0);
                *seen = newest.map_or(*seen, |newest| newest.max(*seen));
            }
            if force || recovered || self.shown.get(room) != Some(&lines) {
                self.shown.insert(room.to_owned(), lines.clone());
                self.emit(Event::Room { room: room.to_owned(), shown: lines.clone() });
                if is_open {
                    self.links.note(room, &lines);
                    self.ask_links();
                }
            }
        }
        // The room's newest message, for a notification (T348): every followed room, whether or not it is open.
        let newest = lines.iter().filter_map(|entry| if let Shown::Line(line) = entry { Some(line) } else { None }).max_by_key(|line| line.cursor);
        let top = newest.map_or(0, |line| line.cursor);
        if self.followed.contains(room) {
            self.publish_urgent(room, &marks, &lines, top);
        }
        // A room that is read without being followed (a meeting's room during its call) is not in the person's list.
        match self.newest_sent.get(room).copied().filter(|_| self.followed.contains(room)) {
            // The first read of a room the person already had: where it starts.
            None => {
                self.newest_sent.insert(room.to_owned(), top);
            }
            Some(sent) if top > sent => {
                self.newest_sent.insert(room.to_owned(), top);
                // Several may have come at once, and the one that mentions the person need not be the last (T443).
                let mention = self
                    .session
                    .as_mut()
                    .and_then(|session| session.last_mention(room))
                    .filter(|cursor| *cursor > sent && self.room_settings_sent.get(room).is_some_and(|settings| settings.mentions_only));
                let line = lines.iter().find_map(|entry| match entry {
                    Shown::Line(line) if Some(line.cursor) == mention => Some(line.clone()),
                    _ => None,
                });
                if let Some(line) = line {
                    self.emit(Event::Mention { room: room.to_owned(), line });
                }
                if let Some(line) = newest {
                    self.emit(Event::Newest { room: room.to_owned(), line: line.clone() });
                }
            }
            Some(_) => {}
        }
        if failure.is_none() {
            self.read_along(room);
        }
        let wait = !force && !recovered && self.about_to_be_read(room);
        let authoritative = wait || self.publish_read_state(room, force || recovered);
        if let Some(error) = failure {
            self.request_failed(error);
            return false;
        }
        if recovered && self.saved_requested {
            self.refresh_saved(true);
        }
        if is_open && !self.moderates.contains_key(room) && !self.ask_moderates(room) {
            return false;
        }
        if authoritative {
            return true;
        }
        let seen = self.seen.get(room).copied().unwrap_or(0);
        let count = if on_screen {
            0
        } else {
            let unread = lines
                .iter()
                .filter(|entry| matches!(entry, Shown::Line(line) if line.cursor > seen && !line.author.eq_ignore_ascii_case(&self.me)))
                .count();
            u32::try_from(unread).unwrap_or(u32::MAX)
        };
        if self.unread.get(room) != Some(&count) {
            self.unread.insert(room.to_owned(), count);
            self.emit(Event::Unread { room: room.to_owned(), count });
        }
        true
    }
}

/// `name`, which another person chose, as a name for one file in one folder here: no separator, nothing that hides or turns
/// the text around it. On Windows also nothing with a meaning of its own there: a drive (`C:notes.txt` would leave the
/// folder), a stream (`a.exe:b.pdf`), a device (`NUL.txt`), or an end that Windows drops (`a.exe.`).
fn local_name(name: &str, windows: bool) -> String {
    let bad = |c: char| {
        matches!(c, '/' | '\\')
            || c.is_control()
            || crewcraft_proto::room_details::hidden(c)
            || (windows && matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    };
    let mut safe: String = name.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    if windows {
        safe.truncate(safe.trim_end_matches(['.', ' ']).len());
        let stem = safe.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let numbered = |port: &str| {
            stem.strip_prefix(port).is_some_and(|rest| rest.chars().count() == 1 && rest.chars().all(|c| "0123456789\u{b9}\u{b2}\u{b3}".contains(c)))
        };
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT") {
            safe.insert(0, '_');
        }
    }
    if safe.chars().all(|c| c == '.') { "file".to_owned() } else { safe }
}

/// A new file named `name` in the person's Downloads folder (task T330e), as `path_in` names it. `None` when the system
/// names no home folder.
pub fn downloads_path(name: &str) -> Option<std::path::PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|home| !home.is_empty())?;
    let dir = std::path::PathBuf::from(home).join("Downloads");
    let _ = std::fs::create_dir_all(&dir);
    path_in(&dir, name)
}

/// A new file named `name` in `dir`: `name`, or `name (2)`, `name (3)`... when it is taken.
pub fn path_in(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    let safe = local_name(name, cfg!(windows));
    let (stem, extension) = match safe.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem.to_owned(), format!(".{extension}")),
        _ => (safe.clone(), String::new()),
    };
    (1..1000).map(|n| if n == 1 { dir.join(&safe) } else { dir.join(format!("{stem} ({n}){extension}")) }).find(|path| !path.exists())
}

#[cfg(test)]
mod reading_tests {
    use super::*;

    #[test]
    fn only_what_arrived_while_somebody_is_there_is_read() {
        let state = |revision, unread| ReadState { head: 9, position: 7, revision, unread };
        let now = Duration::ZERO;
        assert!(read_as_it_arrives(&state(4, 2), Some(4), now));
        assert!(!read_as_it_arrives(&state(4, 0), Some(4), now), "there is nothing to read");
        assert!(!read_as_it_arrives(&state(5, 2), Some(4), now), "they were marked unread");
        assert!(!read_as_it_arrives(&state(4, 2), None, now), "they were unread before the room was opened");
        assert!(!read_as_it_arrives(&state(4, 2), Some(4), WATCHED_FOR), "nobody is there");
    }
}

#[cfg(test)]
mod guest_notice_tests {
    use super::*;

    #[test]
    fn only_a_new_observed_increase_notifies_in_an_unmuted_room() {
        let snapshot = |revision, waiting| GuestLobbyState { head: 10, revision, waiting };
        let first = snapshot(4, 1);
        let more = snapshot(5, 2);
        assert!(!guest_waiting_increased(None, first, false));
        assert!(guest_waiting_increased(Some(first), more, false));
        assert!(!guest_waiting_increased(Some(first), more, true));
        assert!(!guest_waiting_increased(Some(more), more, false));
        assert!(!guest_waiting_increased(Some(more), snapshot(4, 3), false));
        assert!(!guest_waiting_increased(Some(more), snapshot(6, 2), false));
        assert!(!guest_waiting_increased(Some(more), snapshot(7, 0), false));
        assert!(!guest_waiting_increased(None, more, false));
    }
}

#[cfg(test)]
mod saved_name_tests {
    use super::*;

    #[test]
    fn a_name_somebody_else_chose_stays_one_file_in_the_folder() {
        for (name, here, on_windows) in [
            ("plan v2.pdf", "plan v2.pdf", "plan v2.pdf"),
            ("Gr\u{fc}\u{df}e 12:30?.pdf", "Gr\u{fc}\u{df}e 12:30?.pdf", "Gr\u{fc}\u{df}e 12_30_.pdf"),
            ("C:evil.dll", "C:evil.dll", "C_evil.dll"),
            ("a.exe:b.pdf", "a.exe:b.pdf", "a.exe_b.pdf"),
            ("a.exe. .", "a.exe. .", "a.exe"),
            ("nul.txt", "nul.txt", "_nul.txt"),
            ("COM1", "COM1", "_COM1"),
            ("com\u{b2}.a.b", "com\u{b2}.a.b", "_com\u{b2}.a.b"),
            ("commit.txt", "commit.txt", "commit.txt"),
            ("..", "file", "file"),
            ("", "file", "file"),
            ("..\\..\\a/b", ".._.._a_b", ".._.._a_b"),
            ("plan\u{202e}fdp.exe", "plan_fdp.exe", "plan_fdp.exe"),
        ] {
            assert_eq!(local_name(name, false), here);
            assert_eq!(local_name(name, true), on_windows);
        }
    }

    #[test]
    fn it_is_saved_in_downloads_and_nowhere_else() {
        let folder = downloads_path("plan.pdf").unwrap().parent().unwrap().to_owned();
        for name in ["C:evil.dll", "a.exe:b.pdf", "NUL", "..", "/etc/x", "\\\\server\\share\\x"] {
            let path = downloads_path(name).unwrap();
            assert_eq!(path.parent(), Some(folder.as_path()), "{name}");
            assert!(!cfg!(windows) || !path.file_name().unwrap().to_string_lossy().contains(':'), "{name}");
        }
    }
}
