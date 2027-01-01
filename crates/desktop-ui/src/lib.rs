//! The CrewCraft desktop window, drawn with egui. Task T305.
//!
//! Owns: the screens (enroll, authenticator setup, sign in, chat), what each one draws, and the bundled font. The
//! wide chat screen follows the familiar team-chat layout (REQUIREMENTS 2.20, task T315): a title bar with room
//! search, an app bar, the room list pane, and a main pane with the conversation header, the feed as bubbles and the
//! composer. Called
//! by: the desktop app (`apps/crewcraft`), which runs this inside an eframe window, forwards every `Action` to the
//! connection worker and hands its results back as `Update`s. Calls: `crewcraft-ui-model` for the room list, composer
//! and feed rows. Nothing here touches the network, the disk or a clock, so every screen is tested without a window.
//!
//! Secrets typed into the window (password, invitation link, authenticator code) live in `Zeroizing` buffers, are
//! moved into the `Action` that needs them, and are cleared from the form when it is submitted.

mod about;
mod absence;
mod access;
mod administration;
mod app_update;
pub mod appearance;
mod attach;
mod attendance;
mod calendar;
mod call_acts;
mod call_bar;
mod call_groups;
mod call_roles;
mod call_stage;
mod call_window;
mod calls_page;
mod chat_window;
mod clock;
mod colors;
mod direct;
mod directory;
mod emoji;
pub mod farewell;
mod feedback;
mod files_page;
mod find;
pub mod format_bar;
mod forward;
pub mod free_times;
mod given_back;
mod go_to;
mod guest_lobby;
mod held_calls;
mod importance;
pub mod later;
mod library_page;
pub mod licenses;
pub mod link_cards;
pub mod logo;
mod look_into;
mod markup;
pub mod meeting_answers;
mod meeting_notes;
mod meeting_roles;
pub mod meeting_series;
mod members;
mod mentions;
mod moving;
mod new_room;
mod notifications;
mod own_devices;
pub mod pasted;
mod phone_files;
mod pictures;
mod place_link;
pub mod polls;
mod posts;
mod qr;
pub mod quiet;
mod quote;
mod reading;
mod receipts;
mod reports;
mod rich_text;
mod ring;
mod ring_in;
mod room_details;
mod room_gone;
mod room_list;
mod room_tabs;
mod saved_file;
mod section_drag;
mod sections;
pub mod server_groups;
pub mod server_keeping;
pub mod server_look;
pub mod server_rooms;
pub mod server_rules;
mod share;
mod share_channel;
mod shared_notes;
mod sound;
mod status;
mod status_line;
mod stickers;
mod teams;
pub mod text;
mod thread;
mod transfers;
mod unanswered;
pub mod venues;
mod versions;
mod viewer;
pub mod voice;
mod work_hours;
mod writing;

pub use absence::away_words;
pub use access::AccessEnds;
pub use app_update::{AppPackage, NewerApp};
pub use attach::FilesFor;
pub use attendance::{attendance_csv, attendance_file_name, attendance_words, attended_name, attended_words};
pub use calendar::{parse_start, read_start};
pub use call_bar::{GOOD_AGAIN, camera_problem, no_room_problem, poor_connection, problems as call_problems};
pub use call_groups::{dealt, groups_changed};
pub use call_window::CallWindowOffer;
pub use calls_page::{call_when, call_words};
pub use clock::{Clock, dated_time, shown_time};
pub use directory::{person_words, work_words};
pub use notifications::Notification;
pub use pictures::picture_file;
pub use share::screen_problem;
pub use status::{choice_words, shown_words, state_words};
pub use teams::full_name;
pub use work_hours::{hours_words, offset_here, works_next};

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Datelike};
use crewcraft_client_core::room_view::{Shown, Unloaded};
use crewcraft_client_core::rules::Doing;
use crewcraft_proto::activity::{ActivityFilter, ActivityItem, ActivityKind, ActivitySnapshot};
use crewcraft_ui_model::composer::Composer;
use crewcraft_ui_model::feed::feed_rows;
use crewcraft_ui_model::guest::GuestUpdate;
use crewcraft_ui_model::room_list::RoomList;
use crewcraft_ui_model::{Command, DraftError, FeedRow, Reaction, RoomRow};
use egui::{Align, FontData, FontDefinitions, FontFamily, Key, Layout, Modifiers, RichText, ScrollArea, Sense, TextEdit, Ui};
use zeroize::Zeroizing;

pub use emoji::add_emoji_fonts;
use room_list::Show;

/// The width of the enrollment and sign-in forms, or the window's width when that is narrower (a phone).
const FORM_WIDTH: f32 = 460.0;

/// Inter (OFL-1.1, assets/fonts/OFL.txt), the only font that comes with the window.
const INTER: &[u8] = include_bytes!("../../../assets/fonts/InterVariable.ttf");

/// The window's fonts: Inter for every family. Install with `egui::Context::set_fonts` before the first frame.
pub fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    fonts.font_data.insert("Inter".to_owned(), FontData::from_static(INTER).into());
    for family in [FontFamily::Proportional, FontFamily::Monospace, emoji::family()] {
        fonts.families.insert(family, vec!["Inter".to_owned()]);
    }
    fonts
}

/// Something the window asks the app to do. Secrets are moved in and cleared from the form; `Debug` never shows them.
#[derive(PartialEq, Eq)]
pub enum Action {
    /// Enroll this device from an invitation link, setting the account's password.
    Enroll {
        link: Zeroizing<String>,
        password: Zeroizing<String>,
    },
    /// Enroll this device from an invitation link through the organization's sign-in page in the system browser (task
    /// T611i): no password and no authenticator in CrewCraft.
    EnrollExternal {
        link: Zeroizing<String>,
    },
    /// Finish enrollment with the first code from the authenticator the person just set up.
    ConfirmAuthenticator {
        code: Zeroizing<String>,
    },
    /// Sign in with the enrolled device.
    SignIn {
        email: String,
        password: Zeroizing<String>,
        code: Zeroizing<String>,
    },
    /// Upload `picture`, pasted into the message box, to `room` as a PNG file called `name`, to attach to the next post there
    /// (T472).
    AttachPicture {
        room: String,
        name: String,
        picture: std::sync::Arc<egui::ColorImage>,
    },
    /// Record or play a voice message; `Update::Voice` says how it goes (T567).
    Voice(voice::VoiceAsk),
    /// Send what the person says about the app, with this picture of the window if they want that (T506). The app adds its
    /// version and system; `Update::FeedbackAnswered` answers.
    SendFeedback {
        feedback: crewcraft_client_core::feedback::Feedback,
        picture: Option<std::sync::Arc<egui::ColorImage>>,
    },
    /// Show the computer's own file chooser (task T585); `Update::FilesChosen` or `Update::NoFileChooser` answers, or
    /// nothing when the person chose none.
    ChooseFiles(FilesFor),
    /// Show the phone's own picker for photos and videos, or for any file, for at most `most` files to add to the next
    /// message in `room` (task T429).
    PickFiles {
        room: String,
        photos: bool,
        most: usize,
    },
    /// Show the phone's own picker for photos and videos, or for any file, for what `put` says in the library of `room`
    /// (task T542).
    PickForLibrary {
        room: String,
        put: crewcraft_ui_model::library::Put,
        photos: bool,
    },
    /// Show the phone's own picker for photos, for one that becomes the person's profile picture (task T561).
    PickPicture,
    /// Sign in through the organization's sign-in page in the system browser (task T611h). `email` names the person
    /// this device is enrolled for.
    SignInExternal {
        email: String,
    },
    /// Stop waiting for the browser in that sign-in.
    CancelSignIn,
    /// Look for the computer's microphones, speakers and cameras; `Update::SoundDevices` answers (task T452).
    FindSoundDevices,
    /// Look for the screens and windows there are; the answer is `Update::Screens` (task T460).
    FindScreens,
    /// Use these in calls from now on, and keep the choice (task T452).
    UseSoundDevices(crewcraft_ui_model::DeviceChoice),
    /// Open the page the server names for getting the newest version of the app (task T413b).
    GetApp {
        link: String,
    },
    /// Put the newer version that is ready in the place of this one, end the app and start it again (task T599).
    InstallApp,
    /// Open a link of a message in the browser (task T473): an `http` or `https` address.
    OpenLink {
        address: String,
    },
    /// Open the file saved last with the system's own program (task T514).
    OpenSaved,
    /// Show the file saved last in its folder (task T514).
    ShowSaved,
    /// A room action for the connection worker.
    Room(Command),
    SignOut,
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Enroll { .. } => f.write_str("Enroll { .. }"),
            Self::EnrollExternal { .. } => f.write_str("EnrollExternal { .. }"),
            Self::ConfirmAuthenticator { .. } => f.write_str("ConfirmAuthenticator { .. }"),
            Self::SignIn { email, .. } => f.debug_struct("SignIn").field("email", email).finish_non_exhaustive(),
            Self::SignInExternal { email } => f.debug_struct("SignInExternal").field("email", email).finish(),
            Self::AttachPicture { room, name, picture } => {
                f.debug_struct("AttachPicture").field("room", room).field("name", name).field("size", &picture.resolution()).finish()
            }
            Self::Voice(ask) => f.debug_tuple("Voice").field(ask).finish(),
            Self::SendFeedback { feedback, picture } => {
                f.debug_struct("SendFeedback").field("feedback", feedback).field("picture", &picture.is_some()).finish()
            }
            Self::ChooseFiles(wanted) => f.debug_tuple("ChooseFiles").field(wanted).finish(),
            Self::PickFiles { room, photos, most } => {
                f.debug_struct("PickFiles").field("room", room).field("photos", photos).field("most", most).finish()
            }
            Self::PickForLibrary { room, put, photos } => {
                f.debug_struct("PickForLibrary").field("room", room).field("put", put).field("photos", photos).finish()
            }
            Self::CancelSignIn => f.write_str("CancelSignIn"),
            Self::FindSoundDevices => f.write_str("FindSoundDevices"),
            Self::FindScreens => f.write_str("FindScreens"),
            Self::PickPicture => f.write_str("PickPicture"),
            Self::UseSoundDevices(choice) => f.debug_tuple("UseSoundDevices").field(choice).finish(),
            Self::InstallApp => f.write_str("InstallApp"),
            Self::GetApp { link } => f.debug_struct("GetApp").field("link", link).finish(),
            Self::OpenLink { .. } => f.write_str("OpenLink { .. }"),
            Self::OpenSaved => f.write_str("OpenSaved"),
            Self::ShowSaved => f.write_str("ShowSaved"),
            Self::Room(command) => f.debug_tuple("Room").field(command).finish(),
            Self::SignOut => f.write_str("SignOut"),
        }
    }
}

/// Something the app tells the window. `Debug` never shows the authenticator secret.
#[derive(Clone, PartialEq, Eq)]
pub enum Update {
    /// No device is enrolled yet: show the enrollment screen.
    NeedsEnrollment,
    /// The server accepted the invitation; the person adds this authenticator entry, then types its first code.
    AuthenticatorSetup {
        otpauth_uri: String,
    },
    /// The invitation's person has an account on the server (T418b): they type a code from the authenticator they have.
    ExistingAccount,
    /// The device is enrolled (or already was): show sign-in for this server.
    Enrolled {
        server: String,
    },
    /// Signed in; the rooms the person follows.
    SignedIn {
        email: String,
        rooms: Vec<String>,
    },
    /// The current messages of a room.
    Snapshot {
        room: String,
        shown: Vec<Shown>,
    },
    /// The newest message of a room, open or not, when a newer one arrived since the person signed in (T348).
    Newest {
        room: String,
        line: crewcraft_client_core::timeline::Line,
    },
    /// The call `call` in `room` began after the person signed in, so it rings (T476). Comes after its `Calls`.
    Ring {
        room: String,
        call: u64,
    },
    /// The newest message that mentions the person, in a room that tells them only of those (T443). Comes before `Newest`.
    Mention {
        room: String,
        line: crewcraft_client_core::timeline::Line,
    },
    Recovered {
        room: String,
    },
    Gap {
        room: String,
        notice: crewcraft_client_core::room_view::GapNotice,
    },
    /// The ranges of a room whose messages can be loaded on request, oldest first (T353).
    Unloaded {
        room: String,
        ranges: Vec<Unloaded>,
    },
    /// A request for more messages ended: how many it added, or `None` when it did not work (T353).
    LoadedOlder {
        room: String,
        added: Option<usize>,
    },
    /// A request for the message being opened ended: whether the room has it, or `None` when it did not work (T353).
    LoadedAround {
        room: String,
        target: u64,
        found: Option<bool>,
    },
    Unread {
        room: String,
        unread: u32,
    },
    /// The server's count can remain nonzero for the selected room after another device rewinds it (T344).
    ReadState {
        room: String,
        unread: u64,
    },
    /// An unread action was confirmed and read back; leave the conversation without clearing its badge (T344).
    MarkedUnread {
        room: String,
    },
    /// The email address last used to sign in on this device, or the one it was just enrolled for (sent before
    /// `Enrolled`), to fill in the sign-in form.
    LastEmail(String),
    /// Whether the person last signed in through their organization, so that the sign-in form asks for no password (T523).
    OrganizationSignIn(bool),
    /// The app can show the phone's own pickers for photos and files (task T429); sent once, at the start.
    PicksFiles,
    /// The app can show the computer's own file chooser (task T585); sent once, at the start.
    ChoosesFiles,
    /// The files chosen in it.
    FilesChosen {
        wanted: FilesFor,
        files: Vec<std::path::PathBuf>,
    },
    /// The computer could show no file chooser after all: the window asks for a path instead.
    NoFileChooser(FilesFor),
    /// `files` picked on the phone for `room` are on their way to the server: an `Uploaded` or a `NotAdded` follows for
    /// each (task T429).
    Adding {
        room: String,
        files: usize,
    },
    /// What came of a `Command::Library` (task T542).
    Library(crewcraft_ui_model::library::News),
    /// What came of a `Command::Stickers` (task T641).
    Stickers(crewcraft_ui_model::stickers::News),
    /// The tabs of the open room, and what came of a `Command::Tabs` (task T645).
    Tabs(crewcraft_ui_model::tabs::News),
    /// Whether the server takes any emoji as a reaction to a message (T643).
    AnyReaction(bool),
    /// What a message search found (task T320c), newest first.
    SearchResults {
        query: String,
        results: Vec<SearchResult>,
    },
    /// A file uploaded to `room`, to attach to the next post there (task T330e).
    Uploaded {
        room: String,
        file: FileChip,
    },
    /// A file for `room` will not be uploaded: it failed, or was cancelled (task T528).
    NotAdded {
        room: String,
    },
    /// The files being sent or saved that take a while, whenever that changes (task T528).
    Transfers(Vec<crewcraft_ui_model::Transfer>),
    /// The files each message of `room` carries, by cursor (task T330e).
    Attachments {
        room: String,
        files: Vec<(u64, Vec<FileChip>)>,
    },
    /// Each reply's parent in `room`, by the reply's cursor (task T340b).
    Threads {
        room: String,
        parents: Vec<(u64, u64)>,
    },
    /// Whether the server takes quote replies (task T342b).
    QuotesOffered(bool),
    /// The newer version of the app the server has, or `None` when this one is the newest (task T413b).
    AppVersion(Option<NewerApp>),
    /// What there is of that version on this computer (task T599), when the app can install it itself.
    AppPackage(Option<AppPackage>),
    /// Why this start of the app still is the older version (task T599).
    NotUpdated(String),
    /// This device's access runs out soon, or did (T242d); `None` when there is nothing to say of it. Sent when it changes.
    Access(Option<AccessEnds>),
    /// Whether people can be offered while a mention is written (task T442).
    MentionsOffered(bool),
    /// Whether a room can notify only of what mentions the person (task T443).
    MentionsOnlyOffered(bool),
    /// Whether the server lists files page after page (T493). Without it `Files` answers the Files area.
    FilePagesOffered(bool),
    /// Whether the server lets moderators look into rooms they are not in (task T495).
    LookIntoOffered(bool),
    /// A service of the server may read rooms it is not in, which people are told (task T554).
    ServiceLooks(bool),
    /// Whether a new team can start with the channels of another (T556).
    TeamsLike(bool),
    /// Whether the person was an administrator of the server when they signed in (task T572).
    AdministrationOffered(bool),
    /// Whether the server says how the apps look, so that an administrator can set it (task T654).
    LookOffered(bool),
    /// Whether the server can have rules about what people may do, so that an administrator can set them (task T656).
    RulesOffered(bool),
    /// Whether an administrator can change the groups of people here (task T657).
    GroupChangesOffered(bool),
    /// What the organization does not let the person do (task T656).
    Barred(crewcraft_client_core::rules::Barred),
    /// The theme file that `Command::ReadTheme` named, or why it is none.
    ThemeRead(Result<Vec<u8>, String>),
    /// The logo made from the file that `Command::ReadLogo` named, or why there is none.
    LogoRead(Result<Vec<u8>, String>),
    /// The answer to `act`, after `Command::Administer`, or why it was not done.
    Administered {
        act: crewcraft_client_core::administration::AdminAct,
        answer: Result<crewcraft_ui_model::administration::Administered, String>,
    },
    /// The page `Command::LookInto` asked for and whether there are more; or why there is none.
    Looked {
        ask: crewcraft_client_core::look_into::Ask,
        answer: Result<(crewcraft_client_core::look_into::Page, bool), String>,
    },
    /// The page `Command::FindFiles` asked for and whether there are more; or why there is none.
    FilePage {
        ask: crewcraft_client_core::file_pages::Ask,
        answer: Result<(Vec<crewcraft_client_core::file_pages::PagedFile>, bool), String>,
    },
    /// Whether the server searches page after page (T492). Without it `SearchResults` answers a search.
    FindOffered(bool),
    /// The page `Command::Find` asked for and whether there are more; or why there is none.
    Found {
        ask: crewcraft_client_core::find::Ask,
        answer: Result<(Vec<crewcraft_client_core::find::Found>, bool), String>,
    },
    /// Whether the server keeps notes for meetings (T558).
    NotesOffered(bool),
    /// The notes of meeting `meeting` as they are now, or why they cannot be read. After `Command::Notes`, and again whenever
    /// somebody changed them.
    Notes {
        meeting: u64,
        answer: Result<crewcraft_client_core::meeting_notes::Notes, String>,
    },
    /// The notes as `Command::SaveNotes` saved them, or why it did not: `None` when somebody else saved first, whose notes
    /// follow in a `Notes`.
    NotesSaved {
        meeting: u64,
        answer: Result<crewcraft_client_core::meeting_notes::Notes, Option<String>>,
    },
    /// Whether who will do what in a meeting can be chosen beforehand (T566).
    MeetingRolesOffered(bool),
    /// The roles of meeting `meeting` after `Command::MeetingRoles`, or why they are not changed or cannot be read. With them,
    /// when that only asked, who is in its room.
    MeetingRoles {
        meeting: u64,
        answer: Result<crewcraft_client_core::call_roles::MeetingRoles, String>,
        members: Option<crewcraft_proto::members::Members>,
    },
    /// Whether meetings can repeat (T569).
    SeriesOffered(bool),
    /// Whether a series can go on differently from one of its meetings on (T646), after `SeriesOffered`.
    SeriesPlansOffered(bool),
    /// Whether the server tells when the people of a room are taken (task T571).
    FreeTimesOffered(bool),
    /// The answer to `ask`, after `Command::FreeTimes`, or why there is none.
    FreeTimes {
        ask: crewcraft_client_core::free_times::TimesAsk,
        answer: Result<crewcraft_client_core::free_times::Everybody, String>,
    },
    /// Whether the server asks people whether they come to a meeting (task T570).
    AnswersOffered(bool),
    /// Whether another time can be proposed for a meeting (T647), after `AnswersOffered`.
    ProposedTimesOffered(bool),
    /// Whether the server has places to meet (task T648).
    VenuesOffered(bool),
    /// The answer to `ask`, after `Command::Venues` or with a week's `Meetings`, or why there is none.
    Venues {
        ask: crewcraft_client_core::venues::VenueAsk,
        answer: Result<crewcraft_client_core::venues::VenueAnswer, String>,
    },
    /// The answer to `act`, after `Command::Answers` or with a week's `Meetings`, or why there is none.
    Answers {
        act: crewcraft_client_core::answers::AnswerAct,
        answer: Result<crewcraft_client_core::answers::Answered, String>,
    },
    /// The meetings that `act` made, changed or asked for, after `Command::Series` or with a week's `Meetings`; or whether it was
    /// refused because somebody else was first, and why.
    Series {
        act: crewcraft_client_core::series::SeriesAct,
        answer: Result<Vec<crewcraft_client_core::series::Occurrence>, (bool, String)>,
    },
    /// Whether the server tells who came to a meeting (T557).
    AttendanceOffered(bool),
    /// Who came to meeting `meeting`, or why that cannot be read. After `Command::Attendance`.
    Attendance {
        meeting: u64,
        answer: Result<crewcraft_client_core::attendance::Attendance, String>,
    },
    /// Whether the server lists the calls the person had or missed (T480). Without it there is no Calls page.
    CallHistoryOffered(bool),
    /// The calls that started before call `before` (0: the newest), newest first, and whether there are older ones; or why they
    /// cannot be listed. After `ListCalls`, whose fields it repeats.
    PastCalls {
        missed: bool,
        before: u64,
        answer: Result<(Vec<crewcraft_client_core::call_history::PastCall>, bool), String>,
    },
    /// Whether the server tells what a message said before it was edited (T479).
    VersionsOffered(bool),
    /// What the message at `target` said before each edit, newest first, and whether there are older ones than these; or why
    /// that cannot be read.
    Versions {
        room: String,
        target: u64,
        answer: Result<(Vec<crewcraft_client_core::versions::EarlierVersion>, bool), String>,
    },
    /// Whether the person can see and end their own devices (T469).
    OwnDevicesOffered(bool),
    /// Whether the person can make an invitation for another device of theirs (T630).
    DeviceCodesOffered(bool),
    /// It, or why there is none.
    DeviceInvited(Result<crewcraft_ui_model::administration::Invited, crewcraft_ui_model::administration::NotInvited>),
    /// Whether the server says who is there (T481).
    PresenceOffered(bool),
    /// Who is there and what the person shows; `None` when that is not known, such as without a connection.
    Presence(Option<crewcraft_client_core::presence::Presence>),
    /// Whether the server says who writes a message (T483).
    WritingOffered(bool),
    /// Whether the server says who is out of office (T513).
    AbsencesOffered(bool),
    /// Whether the server keeps when people work (T559).
    WorkHoursOffered(bool),
    /// When the person and those around them work.
    WorkHours(crewcraft_client_core::work_hours::AllHours),
    /// What `Command::SetWorkHours` said holds, or why it does not.
    WorkHoursSet(Result<(), String>),
    /// The server has a directory of its people, or has none (T560).
    DirectoryOffered(bool),
    /// The answer to `Command::Directory`; `None`: the person's details are kept.
    Directory {
        ask: crewcraft_client_core::directory::DirectoryAsk,
        answer: Result<Option<crewcraft_client_core::directory::DirectoryAnswer>, String>,
    },
    /// The server has profile pictures, or has none (T561).
    PicturesOffered(bool),
    /// How a voice message that is recorded or played goes (T567).
    Voice(voice::VoiceNews),
    /// Who has a profile picture, each with a number that is another one once they gave another.
    Pictures(Vec<(String, u64)>),
    /// The profile picture of `person`; empty when it could not be read.
    Picture {
        person: String,
        bytes: Vec<u8>,
    },
    /// The person's own profile picture is kept, or taken away; or why not.
    PictureSet(Result<(), String>),
    /// What the person said about being out of office holds, or why it does not.
    AbsenceSet(Result<(), String>),
    /// Whether rooms can have polls (T488).
    PollsOffered(bool),
    /// The poll is asked, or why not.
    PollPosted(Result<(), String>),
    /// The polls of the open room, whenever they changed.
    Polls {
        room: String,
        polls: crewcraft_client_core::polls::Polls,
    },
    /// Why the person's choice, or the end of a poll, did not count.
    PollFailed(String),
    /// What is behind links in the open room's messages: all of its cards, whenever they changed (T579).
    LinkCards {
        room: String,
        cards: Vec<(u64, link_cards::LinkCard)>,
    },
    /// Whether the server sends messages later (T487).
    LaterOffered(bool),
    /// Whether it sends one again and again (T563).
    RepeatsOffered(bool),
    /// The server keeps the message until its time, or why not.
    KeptForLater(Result<(), String>),
    /// The person's messages that wait to be sent, whenever they changed.
    Waiting(Vec<crewcraft_client_core::later::Waiting>),
    /// The messages that services suggest to the person, whenever they changed (T553).
    Suggestions(Vec<crewcraft_client_core::suggestions::Suggested>),
    /// Why a waiting message could not be changed.
    WaitingFailed(String),
    /// Whether the server passes on what people say about the app (T506).
    FeedbackOffered(bool),
    /// The number the person's feedback was given where it arrived, which may be empty, or why it did not arrive.
    FeedbackAnswered(Result<String, String>),
    /// Whether messages can be reported to the server's moderators (T486).
    ReportsOffered(bool),
    /// The message is reported, or why not.
    Reported(Result<(), String>),
    /// What people reported, whenever it changed; `None` when the person is no moderator.
    Reports(Option<crewcraft_client_core::reports::Reports>),
    /// Why a report could not be closed.
    ReportsFailed(String),
    /// Whether the server says who has read how far (T485).
    ReceiptsOffered(bool),
    /// How far the others in `room` have read, and whether the person shows and sees that.
    Receipts {
        room: String,
        receipts: crewcraft_client_core::receipts::Receipts,
    },
    /// Who else writes a message in the room now.
    Writing {
        room: String,
        people: Vec<String>,
    },
    /// The status the person set holds, or why it was not set.
    StatusSet(Result<(), String>),
    /// The person's own devices, after they were asked for and after a change (T469).
    OwnDevices(Vec<crewcraft_client_core::devices::OwnDevice>),
    /// They could not be listed, or the change was not made: why.
    OwnDevicesFailed(String),
    /// The person's own sections of the room list, and whether the server keeps any (T447).
    Sections {
        offered: bool,
        sections: Vec<crewcraft_client_core::sections::Section>,
    },
    /// The teams the person is in with their channels, and whether the server has any (T534). Before `RoomDetails`, which
    /// has each channel's own name.
    Teams {
        offered: bool,
        teams: Vec<crewcraft_proto::teams::Team>,
    },
    /// The person's channels that several teams share, and whether the server does that (T539). Before `Teams`.
    SharedChannels {
        offered: bool,
        channels: Vec<crewcraft_proto::teams::SharedChannel>,
    },
    /// The channel `room` is shared with `team` now, or, without `on`, no longer, as the person asked; `SharedChannels` came
    /// first with it (T539).
    ChannelShared {
        room: String,
        team: String,
        on: bool,
    },
    /// That was not done, or the app cannot tell; `reason` says which and why (T539).
    ChannelNotShared {
        room: String,
        team: String,
        on: bool,
        reason: String,
    },
    /// The groups a message in `room` can mention, and with them all the person is in (task T520).
    Groups {
        room: String,
        groups: Vec<crewcraft_proto::people_groups::Group>,
    },
    /// Who is in `room`, after `Command::ListMentionable` (task T442).
    Mentionable {
        room: String,
        members: crewcraft_proto::members::Members,
    },
    /// Whether a message can be marked important or urgent (task T441).
    MarksOffered(bool),
    /// The important and urgent messages in `room`, by cursor (task T441).
    Marks {
        room: String,
        marks: Vec<(u64, crewcraft_client_core::room_view::Importance)>,
    },
    /// The newest urgent message in `room` that the person has not read, or that there is none any more (task T441). For the
    /// room that is open here it may have been read.
    Urgent {
        room: String,
        line: Option<crewcraft_client_core::timeline::Line>,
    },
    /// The message to `room` that was just given back was marked (task T441).
    MarkBack {
        room: String,
        importance: crewcraft_client_core::room_view::Importance,
    },
    /// Whether the server forwards messages (task T440).
    ForwardOffered(bool),
    /// Where each forwarded message in `room` comes from, by its cursor (task T440).
    Origins {
        room: String,
        origins: Vec<(u64, crewcraft_client_core::room_view::Origin)>,
    },
    /// The message at `cursor` in `from` was forwarded to `to` (task T440), or was not, for this reason.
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
    /// What each quote reply in `room` quotes, by the reply's cursor (task T342b).
    Quotes {
        room: String,
        quotes: Vec<(u64, crewcraft_client_core::room_view::QuoteLine)>,
    },
    /// The files in the person's rooms, newest message first (task T331b).
    Files {
        files: Vec<crewcraft_proto::request::ListedFile>,
    },
    /// The bytes the person's files take, and their quota (task T332b).
    Storage {
        used: u64,
        quota: u64,
    },
    /// An image file's bytes for its preview; empty when they could not be fetched (task T333).
    Preview {
        file: [u8; 16],
        bytes: Vec<u8>,
    },
    /// `room`'s open call (or none) and its call history lines by cursor (task T360a2).
    Calls {
        room: String,
        open: Option<crewcraft_client_core::room_view::OpenCall>,
        lines: Vec<(u64, String)>,
    },
    /// What the guests in `room`'s open call are called, by who they are in it (task T370k2).
    CallGuests {
        room: String,
        guests: std::collections::BTreeMap<String, String>,
    },
    /// This app joined call `call` of `room` (`Some`), or left its call there (`None`), with why when it did not choose
    /// to (task T360a2).
    InCall {
        room: String,
        call: Option<u64>,
        reason: Option<String>,
    },
    /// `by` rings this person into the open call of `room` (T650).
    Rung {
        room: String,
        call: u64,
        by: String,
    },
    /// What came of ringing `person` into the call (T650).
    CallRing {
        person: String,
        outcome: crewcraft_ui_model::RingOutcome,
    },
    /// Whether a call can be put on hold (T649), and somebody be rung into one (T650).
    CallHoldOffered(bool),
    /// Whether a call can be split into small groups (T652).
    CallGroupsOffered(bool),
    /// The calls on hold, `(room, call)`. One that `over` names, by its room, is not among them any more without the person's
    /// doing (T649).
    HeldCalls {
        calls: Vec<(String, u64)>,
        over: Option<String>,
    },
    /// The microphones, speakers and cameras there are, for `Action::FindSoundDevices` (tasks T452 and T462).
    SoundDevices(Result<crewcraft_ui_model::SoundDevices, crewcraft_ui_model::DeviceTrouble>),
    /// How the person says what to share, for `Action::FindScreens` (task T460).
    Screens(Result<crewcraft_ui_model::ScreensOffered, crewcraft_ui_model::DeviceTrouble>),
    /// How the call this app is in sounds (task T451).
    CallSound(crewcraft_ui_model::CallSoundState),
    /// Which pictures there are in the call this app is in, when that changed (T459).
    CallPictures(crewcraft_ui_model::CallPicturesState),
    /// Whose hand is up in the call this app is in, who reacts, and the rest of it, when that changed (T510).
    CallNow(crewcraft_client_core::call_acts::CallNow),
    /// This app's call in `room` is end-to-end encrypted under key id `kid`, with the sender keys of `from` received
    /// (task T360d3).
    CallSecurity {
        room: String,
        call: u64,
        kid: u64,
        from: Vec<String>,
    },
    /// `room` is an archive room (task T350d2): read-only, with its imported messages' original times by cursor.
    Archive {
        room: String,
        times: Vec<(u64, u64)>,
    },
    /// When each loaded message of `room` was sent, by cursor (Unix milliseconds, task T439).
    Times {
        room: String,
        times: Vec<(u64, u64)>,
    },
    /// The archive room `archive` continues in `room` (task T352): list it and open it.
    Continued {
        archive: String,
        room: String,
    },
    /// Whether the server lets people make rooms (task T317).
    CreateRoomsOffered(bool),
    /// The people whose address contains `query`; `None` when they could not be read (task T317).
    People {
        query: String,
        found: Option<crewcraft_proto::new_room::FoundPeople>,
    },
    /// The person made `room` (task T317): list it and open it.
    RoomMade {
        room: String,
    },
    /// The room was not made (task T317). The form keeps what was typed.
    RoomNotMade {
        reason: String,
    },
    /// Rooms the person was put in while signed in (task T317): list them.
    RoomsAdded {
        rooms: Vec<String>,
    },
    /// Rooms the person was in all along that are shown from now on (task T319a): list them.
    RoomsShown {
        rooms: Vec<String>,
    },
    /// The person is no longer in `room` (task T319a): unlist it.
    RoomGone {
        room: String,
    },
    /// The `(room, text)` the person had not sent when the app last ran (task T435). Comes after `SignedIn`; ignored once
    /// something was written since. `Debug` shows how many there are.
    Drafts(Vec<(String, String)>),
    /// `text` was not sent to `room`, or to the thread of `parent` there: put it back where it was written (task T436).
    /// With `may_have_arrived` the connection was lost before the server answered. Comes with a `Failed` that says why.
    GivenBack {
        room: String,
        parent: Option<u64>,
        text: String,
        may_have_arrived: bool,
    },
    /// The new `text` of the person's message at `target` was not saved: it can be edited on (task T437). As `GivenBack`.
    EditGivenBack {
        room: String,
        target: u64,
        text: String,
        may_have_arrived: bool,
    },
    /// A message to `room`, which the person is no longer in, was not sent (task T319a): keep `text` as its draft.
    Unsent {
        room: String,
        text: String,
    },
    /// Whether the server says and changes who is in a room (task T319b).
    MembersOffered(bool),
    /// Whether the person may delete what others wrote in `room` (task T477).
    Moderates {
        room: String,
        may: bool,
    },
    /// The members of `room`, whose Members pane is open, who can post though only admins may: before `Members`, where the
    /// server lets an admin say so (T540).
    Posters {
        room: String,
        people: Vec<String>,
    },
    /// Who is in `room`, whose Members pane is open (task T319b).
    Members {
        room: String,
        members: crewcraft_proto::members::Members,
    },
    /// Who is in `room` could not be read, and why (task T319b).
    MembersFailed {
        room: String,
        reason: String,
    },
    /// The change the person asked for in the Members pane was made (task T319b).
    MemberChanged {
        room: String,
        person: String,
        change: crewcraft_proto::members::MemberChange,
    },
    /// It was not made, or the app cannot tell; `reason` says which and why (task T319b).
    MemberNotChanged {
        room: String,
        person: String,
        change: crewcraft_proto::members::MemberChange,
        reason: String,
    },
    /// Whether the server names rooms and takes a new name or topic for one, and each of the person's rooms' name and
    /// topic (empty: none), by room (task T319c).
    RoomDetails {
        offered: bool,
        details: std::collections::BTreeMap<String, (String, String)>,
    },
    /// Whether rooms can be archived and restored, and the person's rooms that somebody archived (task T509).
    ArchivedRooms {
        offered: bool,
        rooms: std::collections::BTreeSet<String>,
    },
    /// Whether a room can say who writes in it, and the person's rooms where not everyone can (task T521).
    Posting {
        offered: bool,
        rules: std::collections::BTreeMap<String, crewcraft_proto::posting::Rule>,
    },
    /// Whether the server says how long rooms keep their messages, and the person's rooms that do for some days only, with
    /// how many (task T639).
    KeptRooms {
        offered: bool,
        rooms: std::collections::BTreeMap<String, u32>,
    },
    /// The room's name or topic was changed as the person asked; `RoomDetails` came first with it (task T319c), or
    /// `ArchivedRooms` with a room that was archived or restored, or `Posting` with who can write in it.
    RoomDescribed {
        room: String,
        what: crewcraft_proto::room_details::Detail,
    },
    /// It was not changed, or the app cannot tell; `reason` says which and why (task T319c).
    RoomNotDescribed {
        room: String,
        what: crewcraft_proto::room_details::Detail,
        reason: String,
    },
    /// Whether the server opens direct messages, and what to show for each of the person's: by room, the other person's
    /// address (task T318).
    Directs {
        offered: bool,
        labels: std::collections::BTreeMap<String, String>,
    },
    /// The direct message the person asked for is `room` (task T318): list it and open it.
    DirectOpened {
        room: String,
    },
    /// No direct message was opened (task T318). The form keeps what was typed.
    DirectNotOpened {
        reason: String,
    },
    /// The lines in `room` that link back to the archives it continues: `(cursor, archive, text)` (task T352).
    Continuations {
        room: String,
        lines: Vec<(u64, String, String)>,
    },
    /// The Calendar's week (task T370b): its UTC window, when the app read it, and the meetings in my rooms that overlap
    /// it, cancelled ones included; `more` when the server had more than it sent.
    Meetings {
        from_ms: u64,
        to_ms: u64,
        now_ms: u64,
        meetings: Vec<crewcraft_proto::meeting::Meeting>,
        more: bool,
    },
    /// A meeting was scheduled or edited (task T370b): its form closes.
    MeetingSaved {
        meeting: crewcraft_proto::meeting::Meeting,
    },
    /// Saving or cancelling meeting `meeting` (0: a new one) was refused, `conflict` when someone saved it first (task
    /// T370b). The form keeps what was typed.
    MeetingRefused {
        meeting: u64,
        conflict: bool,
        reason: String,
    },
    /// Guest-lobby availability, counts and confirmed results (T370d).
    GuestLobby(GuestUpdate),
    /// Who reacted to each message of `room` with what (task T341b): by cursor, each reaction with the people.
    Reactions {
        room: String,
        reactions: crewcraft_ui_model::RoomReactions,
    },
    /// The person's own settings for a room: pinned to the top, muted, hidden (T346).
    RoomSettings {
        room: String,
        settings: crewcraft_client_core::room_view::RoomSettings,
    },
    /// Current pin metadata, including a body outside the held room history page (T343).
    Pin {
        room: String,
        pinned: Option<crewcraft_client_core::room_view::PinnedMessage>,
    },
    /// Every readable saved message, resolved against its current state (T343).
    SavedMessages {
        messages: Vec<crewcraft_proto::request::SavedMessage>,
    },
    /// Activity counters or a filtered snapshot, tagged with the selection that requested it (T347).
    Activity {
        filter: ActivityFilter,
        snapshot: ActivitySnapshot,
    },
    ActivityFailed {
        text: String,
        refresh: bool,
    },
    ActivityReset,
    /// The app was opened from an invitation link (task T405): fill in the enrollment form's link field. Ignored
    /// unless the enrollment screen is showing. `Debug` does not show the link, which holds a one-time secret.
    InvitationLink(Zeroizing<String>),
    /// The organization's sign-in page is open in the browser (task T611h): say so, with a way to cancel. Ignored
    /// unless a sign-in is in progress.
    WaitingForBrowser,
    /// Something failed; the text is shown to the person as written.
    Failed(String),
    /// Something the person asked for is done (task T433); shown as written, and what failed before is over.
    Done(String),
    /// A file was saved on this computer under `name`; `opens` when the app opens files of its kind (task T514).
    FileSaved {
        name: String,
        opens: bool,
    },
    SignedOut,
}

impl fmt::Debug for Update {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeedsEnrollment => f.write_str("NeedsEnrollment"),
            Self::AuthenticatorSetup { .. } => f.write_str("AuthenticatorSetup { .. }"),
            Self::ExistingAccount => f.write_str("ExistingAccount"),
            Self::Enrolled { server } => f.debug_struct("Enrolled").field("server", server).finish(),
            Self::SignedIn { email, rooms } => f.debug_struct("SignedIn").field("email", email).field("rooms", rooms).finish(),
            Self::Snapshot { room, shown } => f.debug_struct("Snapshot").field("room", room).field("rows", &shown.len()).finish(),
            Self::Mention { room, line } => f.debug_struct("Mention").field("room", room).field("cursor", &line.cursor).finish(),
            Self::Ring { room, call } => f.debug_struct("Ring").field("room", room).field("call", call).finish(),
            Self::Newest { room, line } => f.debug_struct("Newest").field("room", room).field("cursor", &line.cursor).finish(),
            Self::Unread { room, unread } => f.debug_struct("Unread").field("room", room).field("unread", unread).finish(),
            Self::ReadState { room, unread } => f.debug_struct("ReadState").field("room", room).field("unread", unread).finish(),
            Self::Recovered { room } => f.debug_struct("Recovered").field("room", room).finish(),
            Self::Gap { room, notice } => f.debug_struct("Gap").field("room", room).field("notice", notice).finish(),
            Self::Unloaded { room, ranges } => f.debug_struct("Unloaded").field("room", room).field("ranges", ranges).finish(),
            Self::LoadedOlder { room, added } => f.debug_struct("LoadedOlder").field("room", room).field("added", added).finish(),
            Self::LoadedAround { room, target, found } => {
                f.debug_struct("LoadedAround").field("room", room).field("target", target).field("found", found).finish()
            }
            Self::MarkedUnread { room } => f.debug_struct("MarkedUnread").field("room", room).finish(),
            Self::LastEmail(email) => f.debug_tuple("LastEmail").field(email).finish(),
            Self::OrganizationSignIn(on) => f.debug_tuple("OrganizationSignIn").field(on).finish(),
            Self::PicksFiles => f.write_str("PicksFiles"),
            Self::ChoosesFiles => f.write_str("ChoosesFiles"),
            Self::FilesChosen { wanted, files } => f.debug_struct("FilesChosen").field("wanted", wanted).field("files", &files.len()).finish(),
            Self::NoFileChooser(wanted) => f.debug_tuple("NoFileChooser").field(wanted).finish(),
            Self::Adding { room, files } => f.debug_struct("Adding").field("room", room).field("files", files).finish(),
            Self::SearchResults { query, results } => f.debug_struct("SearchResults").field("query", query).field("results", &results.len()).finish(),
            Self::Uploaded { room, file } => f.debug_struct("Uploaded").field("room", room).field("name", &file.name).finish(),
            Self::Library(news) => f.debug_tuple("Library").field(news).finish(),
            Self::Stickers(news) => f.debug_tuple("Stickers").field(news).finish(),
            Self::Tabs(news) => f.debug_tuple("Tabs").field(news).finish(),
            Self::NotAdded { room } => f.debug_struct("NotAdded").field("room", room).finish(),
            Self::Transfers(transfers) => f.debug_tuple("Transfers").field(transfers).finish(),
            Self::Attachments { room, files } => f.debug_struct("Attachments").field("room", room).field("messages", &files.len()).finish(),
            Self::NotUpdated(why) => f.debug_tuple("NotUpdated").field(why).finish(),
            Self::AppPackage(package) => f.debug_tuple("AppPackage").field(package).finish(),
            Self::AppVersion(newer) => f.debug_tuple("AppVersion").field(newer).finish(),
            Self::Access(ends) => f.debug_tuple("Access").field(ends).finish(),
            Self::QuotesOffered(offered) => f.debug_tuple("QuotesOffered").field(offered).finish(),
            Self::MentionsOffered(offered) => f.debug_tuple("MentionsOffered").field(offered).finish(),
            Self::MentionsOnlyOffered(offered) => f.debug_tuple("MentionsOnlyOffered").field(offered).finish(),
            Self::ServiceLooks(looks) => f.debug_tuple("ServiceLooks").field(looks).finish(),
            Self::TeamsLike(offered) => f.debug_tuple("TeamsLike").field(offered).finish(),
            Self::LookIntoOffered(offered) => f.debug_tuple("LookIntoOffered").field(offered).finish(),
            Self::LookOffered(offered) => f.debug_tuple("LookOffered").field(offered).finish(),
            Self::RulesOffered(offered) => f.debug_tuple("RulesOffered").field(offered).finish(),
            Self::GroupChangesOffered(offered) => f.debug_tuple("GroupChangesOffered").field(offered).finish(),
            Self::Barred(barred) => f.debug_tuple("Barred").field(barred).finish(),
            Self::ThemeRead(read) => f.debug_tuple("ThemeRead").field(&read.as_ref().map(Vec::len)).finish(),
            Self::LogoRead(read) => f.debug_tuple("LogoRead").field(&read.as_ref().map(Vec::len)).finish(),
            Self::AdministrationOffered(offered) => f.debug_tuple("AdministrationOffered").field(offered).finish(),
            Self::Administered { answer, .. } => f.debug_struct("Administered").field("done", &answer.is_ok()).finish_non_exhaustive(),
            // What people wrote is not for a log.
            Self::Looked { ask, .. } => f.debug_struct("Looked").field("ask", ask).finish_non_exhaustive(),
            Self::FilePagesOffered(offered) => f.debug_tuple("FilePagesOffered").field(offered).finish(),
            Self::FilePage { ask, answer } => {
                let files = answer.as_ref().map(|(files, more)| (files.len(), more));
                f.debug_struct("FilePage").field("ask", ask).field("files", &files).finish()
            }
            Self::FindOffered(offered) => f.debug_tuple("FindOffered").field(offered).finish(),
            Self::Found { ask, answer } => {
                let found = answer.as_ref().map(|(found, more)| (found.len(), more));
                f.debug_struct("Found").field("ask", ask).field("found", &found).finish()
            }
            Self::NotesOffered(offered) => f.debug_tuple("NotesOffered").field(offered).finish(),
            Self::Notes { meeting, .. } => f.debug_struct("Notes").field("meeting", meeting).finish_non_exhaustive(),
            Self::NotesSaved { meeting, .. } => f.debug_struct("NotesSaved").field("meeting", meeting).finish_non_exhaustive(),
            Self::SeriesOffered(offered) => f.debug_tuple("SeriesOffered").field(offered).finish(),
            Self::SeriesPlansOffered(offered) => f.debug_tuple("SeriesPlansOffered").field(offered).finish(),
            Self::FreeTimesOffered(offered) => f.debug_tuple("FreeTimesOffered").field(offered).finish(),
            Self::FreeTimes { answer, .. } => f.debug_struct("FreeTimes").field("told", &answer.is_ok()).finish_non_exhaustive(),
            Self::AnswersOffered(offered) => f.debug_tuple("AnswersOffered").field(offered).finish(),
            Self::ProposedTimesOffered(offered) => f.debug_tuple("ProposedTimesOffered").field(offered).finish(),
            Self::VenuesOffered(offered) => f.debug_tuple("VenuesOffered").field(offered).finish(),
            Self::Venues { answer, .. } => f.debug_struct("Venues").field("told", &answer.is_ok()).finish_non_exhaustive(),
            Self::Answers { answer, .. } => f.debug_struct("Answers").field("told", &answer.is_ok()).finish_non_exhaustive(),
            Self::Series { answer, .. } => f.debug_struct("Series").field("meetings", &answer.as_ref().map(Vec::len)).finish_non_exhaustive(),
            Self::MeetingRolesOffered(offered) => f.debug_tuple("MeetingRolesOffered").field(offered).finish(),
            Self::MeetingRoles { meeting, .. } => f.debug_struct("MeetingRoles").field("meeting", meeting).finish_non_exhaustive(),
            Self::AttendanceOffered(offered) => f.debug_tuple("AttendanceOffered").field(offered).finish(),
            Self::Attendance { meeting, .. } => f.debug_struct("Attendance").field("meeting", meeting).finish_non_exhaustive(),
            Self::CallHistoryOffered(offered) => f.debug_tuple("CallHistoryOffered").field(offered).finish(),
            Self::PastCalls { missed, before, .. } => {
                f.debug_struct("PastCalls").field("missed", missed).field("before", before).finish_non_exhaustive()
            }
            Self::VersionsOffered(offered) => f.debug_tuple("VersionsOffered").field(offered).finish(),
            Self::Versions { room, target, .. } => f.debug_struct("Versions").field("room", room).field("target", target).finish_non_exhaustive(),
            Self::PresenceOffered(offered) => f.debug_tuple("PresenceOffered").field(offered).finish(),
            Self::Presence(presence) => f.debug_tuple("Presence").field(&presence.as_ref().map(|presence| presence.people.len())).finish(),
            Self::PollsOffered(offered) => f.debug_tuple("PollsOffered").field(offered).finish(),
            Self::PollPosted(answer) => f.debug_tuple("PollPosted").field(answer).finish(),
            Self::Polls { polls, .. } => f.debug_tuple("Polls").field(&polls.polls.len()).finish(),
            Self::PollFailed(why) => f.debug_tuple("PollFailed").field(why).finish(),
            Self::LinkCards { cards, .. } => f.debug_tuple("LinkCards").field(&cards.len()).finish(),
            Self::LaterOffered(offered) => f.debug_tuple("LaterOffered").field(offered).finish(),
            Self::RepeatsOffered(offered) => f.debug_tuple("RepeatsOffered").field(offered).finish(),
            Self::KeptForLater(answer) => f.debug_tuple("KeptForLater").field(answer).finish(),
            Self::Waiting(waiting) => f.debug_tuple("Waiting").field(waiting).finish(),
            Self::Suggestions(suggestions) => f.debug_tuple("Suggestions").field(suggestions).finish(),
            Self::WaitingFailed(why) => f.debug_tuple("WaitingFailed").field(why).finish(),
            Self::FeedbackOffered(offered) => f.debug_tuple("FeedbackOffered").field(offered).finish(),
            Self::FeedbackAnswered(answer) => f.debug_tuple("FeedbackAnswered").field(answer).finish(),
            Self::ReportsOffered(offered) => f.debug_tuple("ReportsOffered").field(offered).finish(),
            Self::Reported(answer) => f.debug_tuple("Reported").field(answer).finish(),
            Self::Reports(reports) => f.debug_tuple("Reports").field(reports).finish(),
            Self::ReportsFailed(why) => f.debug_tuple("ReportsFailed").field(why).finish(),
            Self::ReceiptsOffered(offered) => f.debug_tuple("ReceiptsOffered").field(offered).finish(),
            Self::Receipts { receipts, .. } => f.debug_tuple("Receipts").field(&receipts.people.len()).finish(),
            Self::AbsencesOffered(offered) => f.debug_tuple("AbsencesOffered").field(offered).finish(),
            Self::WorkHoursOffered(offered) => f.debug_tuple("WorkHoursOffered").field(offered).finish(),
            Self::WorkHours(all) => f.debug_tuple("WorkHours").field(&all.people.len()).finish(),
            Self::WorkHoursSet(answer) => f.debug_tuple("WorkHoursSet").field(answer).finish(),
            Self::PicturesOffered(offered) => f.debug_tuple("PicturesOffered").field(offered).finish(),
            Self::Voice(news) => f.debug_tuple("Voice").field(news).finish(),
            Self::Pictures(people) => f.debug_tuple("Pictures").field(&people.len()).finish(),
            Self::Picture { person, bytes } => f.debug_struct("Picture").field("person", person).field("bytes", &bytes.len()).finish(),
            Self::PictureSet(answer) => f.debug_tuple("PictureSet").field(answer).finish(),
            Self::DirectoryOffered(offered) => f.debug_tuple("DirectoryOffered").field(offered).finish(),
            Self::Directory { answer, .. } => f.debug_struct("Directory").field("done", &answer.is_ok()).finish(),
            Self::AbsenceSet(answer) => f.debug_tuple("AbsenceSet").field(answer).finish(),
            Self::WritingOffered(offered) => f.debug_tuple("WritingOffered").field(offered).finish(),
            Self::Writing { people, .. } => f.debug_tuple("Writing").field(&people.len()).finish(),
            Self::StatusSet(answer) => f.debug_tuple("StatusSet").field(answer).finish(),
            Self::OwnDevicesOffered(offered) => f.debug_tuple("OwnDevicesOffered").field(offered).finish(),
            Self::DeviceCodesOffered(offered) => f.debug_tuple("DeviceCodesOffered").field(offered).finish(),
            Self::DeviceInvited(answer) => f.debug_tuple("DeviceInvited").field(answer).finish(),
            Self::OwnDevices(devices) => f.debug_tuple("OwnDevices").field(&devices.len()).finish(),
            Self::OwnDevicesFailed(reason) => f.debug_tuple("OwnDevicesFailed").field(reason).finish(),
            Self::Sections { offered, sections } => f.debug_struct("Sections").field("offered", offered).field("sections", &sections.len()).finish(),
            Self::Groups { room, groups } => f.debug_struct("Groups").field("room", room).field("groups", &groups.len()).finish(),
            Self::Mentionable { room, members } => f.debug_struct("Mentionable").field("room", room).field("people", &members.people.len()).finish(),
            Self::MarksOffered(offered) => f.debug_tuple("MarksOffered").field(offered).finish(),
            Self::Marks { room, marks } => f.debug_struct("Marks").field("room", room).field("marks", &marks.len()).finish(),
            Self::Urgent { room, line } => {
                f.debug_struct("Urgent").field("room", room).field("cursor", &line.as_ref().map(|line| line.cursor)).finish()
            }
            Self::MarkBack { room, importance } => f.debug_struct("MarkBack").field("room", room).field("importance", importance).finish(),
            Self::ForwardOffered(offered) => f.debug_tuple("ForwardOffered").field(offered).finish(),
            Self::Origins { room, origins } => f.debug_struct("Origins").field("room", room).field("origins", &origins.len()).finish(),
            Self::Forwarded { from, cursor, to } => f.debug_struct("Forwarded").field("from", from).field("cursor", cursor).field("to", to).finish(),
            Self::NotForwarded { from, cursor, to, reason } => {
                f.debug_struct("NotForwarded").field("from", from).field("cursor", cursor).field("to", to).field("reason", reason).finish()
            }
            Self::Quotes { room, quotes } => f.debug_struct("Quotes").field("room", room).field("quotes", &quotes.len()).finish(),
            Self::Threads { room, parents } => f.debug_struct("Threads").field("room", room).field("replies", &parents.len()).finish(),
            Self::Files { files } => f.debug_struct("Files").field("files", &files.len()).finish(),
            Self::Preview { file, bytes } => f.debug_struct("Preview").field("file", &file[0]).field("bytes", &bytes.len()).finish(),
            Self::Storage { used, quota } => f.debug_struct("Storage").field("used", used).field("quota", quota).finish(),
            Self::Calls { room, open, lines } => {
                f.debug_struct("Calls").field("room", room).field("open", &open.as_ref().map(|c| c.call)).field("lines", &lines.len()).finish()
            }
            Self::CallGuests { room, guests } => f.debug_struct("CallGuests").field("room", room).field("guests", &guests.len()).finish(),
            Self::CallSecurity { room, call, kid, from } => {
                f.debug_struct("CallSecurity").field("room", room).field("call", call).field("kid", kid).field("from", &from.len()).finish()
            }
            Self::SoundDevices(found) => f.debug_tuple("SoundDevices").field(found).finish(),
            Self::Screens(found) => f.debug_tuple("Screens").field(found).finish(),
            Self::CallNow(now) => f.debug_struct("CallNow").field("hands", &now.hands.len()).finish_non_exhaustive(),
            Self::CallPictures(pictures) => f.debug_struct("CallPictures").field("shown", &pictures.shown.len()).finish_non_exhaustive(),
            Self::CallSound(sound) => {
                f.debug_struct("CallSound").field("link", &sound.link).field("muted", &sound.muted).field("speaking", &sound.speaking.len()).finish()
            }
            Self::InCall { room, call, .. } => f.debug_struct("InCall").field("room", room).field("call", call).finish(),
            Self::Rung { room, call, .. } => f.debug_struct("Rung").field("room", room).field("call", call).finish(),
            Self::CallRing { outcome, .. } => f.debug_struct("CallRing").field("outcome", outcome).finish(),
            Self::CallHoldOffered(offered) => f.debug_tuple("CallHoldOffered").field(offered).finish(),
            Self::CallGroupsOffered(offered) => f.debug_tuple("CallGroupsOffered").field(offered).finish(),
            Self::HeldCalls { calls, over } => f.debug_struct("HeldCalls").field("calls", calls).field("over", over).finish(),
            Self::Times { room, times } => f.debug_struct("Times").field("room", room).field("times", &times.len()).finish(),
            Self::Archive { room, times } => f.debug_struct("Archive").field("room", room).field("times", &times.len()).finish(),
            Self::Continued { archive, room } => f.debug_struct("Continued").field("archive", archive).field("room", room).finish(),
            Self::Continuations { room, lines } => f.debug_struct("Continuations").field("room", room).field("lines", &lines.len()).finish(),
            Self::CreateRoomsOffered(offered) => f.debug_tuple("CreateRoomsOffered").field(offered).finish(),
            Self::People { found, .. } => f.debug_struct("People").field("found", &found.as_ref().map(|found| found.people.len())).finish(),
            Self::RoomMade { room } => f.debug_struct("RoomMade").field("room", room).finish(),
            Self::RoomNotMade { reason } => f.debug_struct("RoomNotMade").field("reason", reason).finish(),
            Self::Directs { offered, labels } => f.debug_struct("Directs").field("offered", offered).field("labels", &labels.len()).finish(),
            Self::Teams { offered, teams } => f.debug_struct("Teams").field("offered", offered).field("teams", &teams.len()).finish(),
            Self::RoomDetails { offered, details } => f.debug_struct("RoomDetails").field("offered", offered).field("rooms", &details.len()).finish(),
            Self::KeptRooms { offered, rooms } => f.debug_struct("KeptRooms").field("offered", offered).field("rooms", &rooms.len()).finish(),
            Self::Posting { offered, rules } => f.debug_struct("Posting").field("offered", offered).field("rules", &rules.len()).finish(),
            Self::ArchivedRooms { offered, rooms } => f.debug_struct("ArchivedRooms").field("offered", offered).field("rooms", &rooms.len()).finish(),
            Self::SharedChannels { offered, channels } => {
                f.debug_struct("SharedChannels").field("offered", offered).field("channels", &channels.len()).finish()
            }
            Self::ChannelShared { room, team, on } => {
                f.debug_struct("ChannelShared").field("room", room).field("team", team).field("on", on).finish()
            }
            Self::ChannelNotShared { room, team, on, reason } => {
                f.debug_struct("ChannelNotShared").field("room", room).field("team", team).field("on", on).field("reason", reason).finish()
            }
            Self::RoomDescribed { room, what } => f.debug_struct("RoomDescribed").field("room", room).field("what", what).finish(),
            Self::RoomNotDescribed { room, what, reason } => {
                f.debug_struct("RoomNotDescribed").field("room", room).field("what", what).field("reason", reason).finish()
            }
            Self::DirectOpened { room } => f.debug_struct("DirectOpened").field("room", room).finish(),
            Self::DirectNotOpened { reason } => f.debug_struct("DirectNotOpened").field("reason", reason).finish(),
            Self::RoomsAdded { rooms } => f.debug_struct("RoomsAdded").field("rooms", rooms).finish(),
            Self::RoomsShown { rooms } => f.debug_struct("RoomsShown").field("rooms", rooms).finish(),
            Self::RoomGone { room } => f.debug_struct("RoomGone").field("room", room).finish(),
            Self::Drafts(drafts) => f.debug_tuple("Drafts").field(&drafts.len()).finish(),
            Self::GivenBack { room, parent, text, may_have_arrived } => f
                .debug_struct("GivenBack")
                .field("room", room)
                .field("parent", parent)
                .field("text", &text.len())
                .field("may_have_arrived", may_have_arrived)
                .finish(),
            Self::EditGivenBack { room, target, text, may_have_arrived } => f
                .debug_struct("EditGivenBack")
                .field("room", room)
                .field("target", target)
                .field("text", &text.len())
                .field("may_have_arrived", may_have_arrived)
                .finish(),
            Self::Unsent { room, text } => f.debug_struct("Unsent").field("room", room).field("text", &text.len()).finish(),
            Self::Moderates { room, may } => f.debug_struct("Moderates").field("room", room).field("may", may).finish(),
            Self::MembersOffered(offered) => f.debug_tuple("MembersOffered").field(offered).finish(),
            Self::Posters { room, people } => f.debug_struct("Posters").field("room", room).field("people", &people.len()).finish(),
            Self::Members { room, members } => f.debug_struct("Members").field("room", room).field("people", &members.people.len()).finish(),
            Self::MembersFailed { room, reason } => f.debug_struct("MembersFailed").field("room", room).field("reason", reason).finish(),
            Self::MemberChanged { room, change, .. } => f.debug_struct("MemberChanged").field("room", room).field("change", change).finish(),
            Self::MemberNotChanged { room, change, reason, .. } => {
                f.debug_struct("MemberNotChanged").field("room", room).field("change", change).field("reason", reason).finish()
            }
            Self::Meetings { from_ms, meetings, .. } => {
                f.debug_struct("Meetings").field("from_ms", from_ms).field("meetings", &meetings.len()).finish()
            }
            Self::MeetingSaved { meeting } => f.debug_struct("MeetingSaved").field("meeting", &meeting.id).finish(),
            Self::MeetingRefused { meeting, conflict, .. } => {
                f.debug_struct("MeetingRefused").field("meeting", meeting).field("conflict", conflict).finish()
            }
            Self::GuestLobby(_) => f.write_str("GuestLobby(..)"),
            Self::AnyReaction(offered) => f.debug_tuple("AnyReaction").field(offered).finish(),
            Self::Reactions { room, reactions } => f.debug_struct("Reactions").field("room", room).field("messages", &reactions.len()).finish(),
            Self::RoomSettings { room, settings } => f.debug_struct("RoomSettings").field("room", room).field("settings", settings).finish(),
            Self::Pin { room, pinned } => f.debug_struct("Pin").field("room", room).field("target", &pinned.as_ref().map(|pin| pin.target)).finish(),
            Self::SavedMessages { messages } => f.debug_struct("SavedMessages").field("messages", &messages.len()).finish(),
            Self::Activity { filter, snapshot } => {
                f.debug_struct("Activity").field("filter", filter).field("head", &snapshot.head).field("items", &snapshot.items.len()).finish()
            }
            Self::ActivityFailed { text, refresh } => f.debug_struct("ActivityFailed").field("text", text).field("refresh", refresh).finish(),
            Self::ActivityReset => f.write_str("ActivityReset"),
            Self::InvitationLink(_) => f.write_str("InvitationLink(..)"),
            Self::WaitingForBrowser => f.write_str("WaitingForBrowser"),
            Self::Failed(text) => f.debug_tuple("Failed").field(text).finish(),
            Self::Done(text) => f.debug_tuple("Done").field(text).finish(),
            Self::FileSaved { name, opens } => f.debug_struct("FileSaved").field("name", name).field("opens", opens).finish(),
            Self::SignedOut => f.write_str("SignedOut"),
        }
    }
}

/// A file, as a message or the composer shows it (task T330e).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChip {
    pub file: [u8; 16],
    pub name: String,
    pub size: u64,
}

impl FileChip {
    /// The chip's text: the name and a short size, such as `report.pdf (1.2 MB)`. No emoji: the bundled font has
    /// none, and a missing glyph would draw as a box.
    pub fn label(&self) -> String {
        format!("{} ({})", self.name, short_size(self.size))
    }
}

/// A size in bytes, KB or MB, one decimal for the larger units.
pub fn short_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.0),
    }
}

/// One message a search found (task T320c).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub room: String,
    pub cursor: u64,
    pub author: String,
    pub snippet: String,
}

/// The longest message search the window sends, in bytes (`proto::request::MAX_QUERY`).
pub const MAX_SEARCH_BYTES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Enroll,
    Authenticator,
    SignIn,
    Chat,
}

/// The whole window's state.
#[derive(Default)]
pub struct Window {
    screen: Option<Screen>,
    /// The screen the last frame drew, and whether it was the update gate (T413b): a new screen starts with nothing
    /// focused.
    drawn: Option<(Screen, bool)>,
    /// A newer version of the app (T413b).
    app_update: app_update::AppUpdate,
    /// When this device's access runs out, if that is soon (T242d).
    access: Option<AccessEnds>,
    server: String,
    /// Where a link leads that was opened before anybody signed in (T498).
    place: Option<place_link::Leads>,
    /// The document of a link that was opened (T547).
    opened_link: library_page::links::OpenedLink,
    email: String,
    otpauth_uri: String,
    link: Zeroizing<String>,
    password: Zeroizing<String>,
    code: Zeroizing<String>,
    rooms: RoomList,
    composer: Composer,
    feeds: HashMap<String, Vec<FeedRow>>,
    /// The text box's copy of the open room's draft; synced into `composer` every frame.
    draft: String,
    notice: Option<String>,
    /// A change that happened away from focus (a new message in another room, the connection coming back), shown in
    /// the status line and announced by screen readers through a live region.
    announcement: Option<String>,
    /// What a screen reader says when the window is drawn next: it is written elsewhere, or seen (T592).
    heard: Vec<String>,
    /// How long it has been there to read (`status_line`).
    said: status_line::Shown,
    /// What the call this app is in announced last (`announce_of_call`).
    call_said: Option<String>,
    /// The rooms that went since the window was last drawn, by label: one announcement says them all (`room_gone`).
    gone: Vec<String>,
    busy: bool,
    /// An external sign-in is waiting for the person to finish in the browser (T611h).
    waiting_for_browser: bool,
    /// The person signs in through their organization (T523): the form asks for a password only when they say so.
    by_organization: bool,
    password_instead: bool,
    /// Focus goes to the password box, which took the place of the button that showed it.
    form_focus: Option<FormFocus>,
    /// Whether Cancel had the keyboard while the organization's page was open.
    on_cancel: bool,
    actions: Vec<Action>,
    /// Which pane a phone-width window shows (one at a time, T402).
    phone_pane: PhonePane,
    /// Whether the open room's options show under its name on a phone (T427).
    room_options: bool,
    /// How high a phone's message box and its buttons were in the last frame.
    composer_height: f32,
    /// The title-bar name: the organization's, or empty for "CrewCraft" (T314).
    title: String,
    logo: Option<logo::Logo>,
    /// The room search box's text: the list pane shows only rooms whose name contains it (T315).
    room_filter: String,
    show_rooms: Show,
    /// Focus goes to the button of `show_rooms`.
    focus_shown: bool,
    /// The bubble colours from the theme, or `None` to derive them from egui's visuals (T315).
    bubbles: Option<appearance::BubbleColors>,
    /// The person's own message they clicked, by cursor: its Edit and Delete show under it (T316).
    selected_message: Option<u64>,
    /// The thread it was chosen in, as in `open_thread`; `None` for the conversation (T516).
    selected_thread: Option<(String, u64)>,
    /// A message that gets other words in the thread's box (T516).
    thread_edit: Option<thread::Edit>,
    /// Return real keyboard focus to the room after a confirmed unread action closes its conversation (T344).
    focus_room: Option<String>,
    /// The person's own room settings as the worker last reported them, kept across a new room list (T346).
    room_settings: HashMap<String, crewcraft_client_core::room_view::RoomSettings>,
    /// Whether a room can notify only of what mentions the person (T443).
    mentions_only_offered: bool,
    /// The person's own sections of the room list (T447).
    sections: sections::Sections,
    /// The teams the person is in (T534).
    teams: teams::Teams,
    sharing: share_channel::Sharing,
    drag: section_drag::Drag,
    /// The person's own devices (T469).
    own_devices: own_devices::OwnDevices,
    status: status::Status,
    absences: absence::Absences,
    working: work_hours::Working,
    directory: directory::Directory,
    faces: pictures::Faces,
    voice: voice::Voice,
    unanswered: unanswered::Unanswered,
    saved_file: Option<saved_file::Saved>,
    /// The files being sent or saved (T528).
    transfers: Vec<crewcraft_ui_model::Transfer>,
    writing: writing::Writing,
    receipts: receipts::Receipts,
    reports: reports::Reports,
    feedback: feedback::Feedback,
    administration: administration::Administration,
    server_rooms: server_rooms::ServerRooms,
    server_look: server_look::ServerLook,
    server_rules: server_rules::ServerRules,
    server_groups: server_groups::ServerGroups,
    /// What the organization does not let the person do (T656).
    barred: crewcraft_client_core::rules::Barred,
    look_into: look_into::LookInto,
    later: later::Later,
    polls: polls::Polls,
    /// What a message said before it was edited (T479).
    versions: versions::Versions,
    /// The Calls page (T480).
    calls_page: calls_page::CallsPage,
    /// The Files area's pages (T493).
    files_page: files_page::FilesPage,
    /// What a search found (T492).
    find: find::Find,
    colors: colors::Colors,
    about: about::About,
    /// Asking "Delete this message?" for this selected message (T316).
    confirm_delete: bool,
    /// The box that a message is put into to get other words: what is typed next goes after them (T595).
    write_after: Option<mentions::Field>,
    /// The composer is replacing the text of this message, `(room, cursor)` (T316).
    editing: Option<(String, u64)>,
    /// New wordings that were not saved, by room, with the message each belongs to: edited on when the room is opened (T437).
    edits_back: HashMap<String, (u64, String)>,
    /// The message search box's text (T320c).
    message_query: String,
    /// The last search's query and what it found; while set, the main pane shows the results (T320c).
    results: Option<(String, Vec<SearchResult>)>,
    /// Files uploaded to attach to the next post, per room (T330e).
    pending_files: HashMap<String, Vec<FileChip>>,
    /// The phone's own pickers (task T429).
    phone_files: phone_files::PhoneFiles,
    /// Whether the app can show the computer's file chooser (T585).
    chooses_files: bool,
    /// The typed path of a file to attach, while the composer's path entry is open: attaching without dragging.
    attach_path: Option<String>,
    /// Give keyboard focus to the path entry (`Some(true)`) or back to the Attach file button (`Some(false)`) when they
    /// are next drawn.
    attach_focus: Option<bool>,
    /// The files each message carries, per room and cursor (T330e).
    message_files: HashMap<String, std::collections::BTreeMap<u64, Vec<FileChip>>>,
    /// Each reply's parent, per room, by the reply's cursor (T340b).
    threads: HashMap<String, std::collections::BTreeMap<u64, u64>>,
    /// Quote replies (T342b).
    quotes: quote::Quotes,
    /// Important and urgent messages (T441).
    marks: importance::Marks,
    /// The buttons that format the message being written (T475).
    format_bar: format_bar::FormatBar,
    /// The Forward form, and where each room's forwarded messages come from, by cursor (T440).
    forward: forward::ForwardForm,
    /// The library in the conversation's place (T542).
    library: library_page::LibraryPane,
    stickers: stickers::Stickers,
    tabs: room_tabs::RoomTabs,
    emojis: emoji::Emojis,
    origins: HashMap<String, std::collections::BTreeMap<u64, crewcraft_client_core::room_view::Origin>>,
    /// The thread shown beside the conversation: `(room, parent)` (T340b).
    open_thread: Option<(String, u64)>,
    /// The thread composer's text (T340b).
    thread_draft: String,
    /// The message a search result opened, `(room, cursor)`: highlighted, and scrolled to once (T321).
    focus: Option<(String, u64)>,
    focus_scrolled: bool,
    /// Who reacted to each message with what, per room and cursor (T341b).
    reactions: HashMap<String, std::collections::BTreeMap<u64, crewcraft_ui_model::MessageReactions>>,
    /// The Files area (T331b): `Some` while it is open, with the list once it arrived.
    files_view: Option<Option<Vec<crewcraft_proto::request::ListedFile>>>,
    /// The room's authoritative pinned message (T343).
    pins: HashMap<String, crewcraft_client_core::room_view::PinnedMessage>,
    /// Current saved-message references, with no stale copies of edited or deleted bodies (T343).
    saved_messages: Option<Vec<crewcraft_proto::request::SavedMessage>>,
    saved_view: bool,
    activity_filter: Option<ActivityFilter>,
    activity_snapshot: Option<ActivitySnapshot>,
    activity_counters: Option<(u64, u64)>,
    activity_unread: u16,
    activity_marking: Option<u64>,
    activity_failed: bool,
    gaps: HashMap<String, crewcraft_client_core::room_view::GapNotice>,
    /// Each room's ranges of messages that are not loaded, oldest first (T353).
    unloaded: HashMap<String, Vec<Unloaded>>,
    /// The range each room is loading more of, whether from its oldest end, and the control if it had focus when it was
    /// pressed (T353).
    loading: HashMap<String, (Unloaded, bool, Option<egui::Id>)>,
    /// The message being read, with its room, unless the conversation follows its end (T353).
    reading: Option<(String, Spot)>,
    /// The place to go back to once something is drawn above it, as in `reading` (T353).
    keep_place: Option<(String, Spot)>,
    /// Goes up with each room opened. How far a conversation is scrolled is kept for one visit: without a place of its
    /// own it would start where the last room, or a phone's list of rooms, was left.
    room_visit: u64,
    /// The rooms whose messages are from before a reconnect. They stay readable until the room comes again, but may be
    /// loaded no longer (T353).
    stale: std::collections::HashSet<String>,
    /// What gets focus after a load, unless focus has gone elsewhere from the control that started it (T353).
    after_load: Option<(Return, egui::Id)>,
    /// Whether this frame drew the conversation (T353).
    conversation_drawn: bool,
    /// Whether that showed its end, and what the app was last told the person looks at (T484).
    at_end: bool,
    looking: Option<(String, u64)>,
    /// The room the enrollment or sign-in form had in the last frame; when it changes, the field in use stays in view.
    form_view: egui::Vec2,
    /// The phone's back button was pressed with nothing left to go back from (T411).
    leaving: bool,
    /// The message being opened, `(room, cursor)`, until it and the message it replies to are shown. True once what is
    /// missing was asked for (T353).
    opening: Option<(String, u64, bool)>,
    /// The bytes the person's files take, and their quota (T332b).
    storage: Option<(u64, u64)>,
    /// Image previews (T333): asked for, decoded and waiting for a texture, shown, or given up on.
    previews: HashMap<[u8; 16], Preview>,
    /// Those that move (T640).
    moving: moving::Moving,
    viewer: viewer::Viewer,
    /// Each room's open call (T360a2).
    open_calls: HashMap<String, crewcraft_client_core::room_view::OpenCall>,
    /// Each room's call history lines by cursor (T360a2).
    call_lines: HashMap<String, std::collections::BTreeMap<u64, String>>,
    /// What the guests in each room's open call are called, by who they are in it (task T370k2).
    call_guests: HashMap<String, std::collections::BTreeMap<String, String>>,
    /// The call this app is in: `(room, call)` (T360a2).
    in_call: Option<(String, u64)>,
    /// The calls that ring (T476).
    rings: Vec<ring::Ring>,
    /// How it sounds, once the app has said (T451).
    call_sound: Option<crewcraft_ui_model::CallSoundState>,
    /// The pictures of the call this app is in (T459).
    pictures: call_stage::Pictures,
    call_window: call_window::CallWindow,
    /// The rooms whose conversations have windows of their own (T634).
    chat_windows: chat_window::ChatWindows,
    /// Raised hands and reactions in it (T510).
    acts: call_acts::Acts,
    call_roles: call_roles::Roles,
    /// Whose sender keys reached this app in the call it is in (T360d3).
    call_security: Option<(u64, Vec<String>)>,
    /// Rooms nobody can write in: imported archives (T350d2) and rooms somebody archived (T509). Listed under Archive.
    archived: std::collections::HashSet<String>,
    /// The rooms in which the person may delete what others wrote (T477).
    moderates: std::collections::HashSet<String>,
    /// When this computer shows no notifications (T444).
    quiet: quiet::QuietForm,
    /// Choosing the microphone and speaker (T452).
    sound: sound::SoundForm,
    share: share::ShareForm,
    /// The box that goes to a room, a person or a command, and the list of the keys (T445).
    go_to: go_to::GoTo,
    /// The time zone and the current time, for the times shown (T439); without one they are shown in UTC.
    clock: Option<Clock>,
    /// When each loaded message was sent, per room and cursor (T439); in an archive, first sent (T350d2).
    sent_times: HashMap<String, std::collections::BTreeMap<u64, u64>>,
    /// What is behind links, by room and message (T579).
    link_cards: HashMap<String, std::collections::BTreeMap<u64, link_cards::LinkCard>>,
    /// The lines that link back to the archives each room continues: by cursor, the archive and the text (T352).
    continued: HashMap<String, std::collections::BTreeMap<u64, (String, String)>>,
    /// The Calendar area (T370b).
    calendar: calendar::Calendar,
    attendance: attendance::Attending,
    notes: meeting_notes::Writing,
    meeting_roles: meeting_roles::Choosing,
    answers: meeting_answers::Answers,
    /// The places to meet (T648).
    venues: venues::Venues,
    /// The calls on hold (T649).
    held: held_calls::Held,
    /// The dialog that rings somebody into the call (T650).
    ring_in: ring_in::RingIn,
    /// The dialog that splits the call (T652).
    groups: call_groups::Groups,
    /// The New room form (T317).
    new_room: new_room::NewRoom,
    members: members::MembersPane,
    /// People offered while a mention is written (T442).
    mentions: mentions::Picker,
    details: room_details::RoomDetails,
    /// New messages the person is not looking at, for the system to show (T348).
    watch: notifications::Watch,
    /// The Direct message form (T318).
    direct: direct::DirectForm,
    /// What to show for each direct message instead of its name, kept across a new room list (T318).
    room_labels: std::collections::BTreeMap<String, String>,
    guest_lobby: guest_lobby::LobbyUi,
    /// Give keyboard focus to this control when it is next drawn: the safe answer of a confirmation that just opened,
    /// or the control that opened a pane, a confirmation or the search results that just closed (T407).
    focus_to: Option<Return>,
    /// The control that opened the thread pane, which focus returns to when it closes (T407).
    thread_opener: Option<Return>,
    /// The control that sent the last message search, which focus returns to when its results close (T407).
    search_opener: Option<Return>,
    /// The attach path entry had keyboard focus last frame: Esc there closes only the entry.
    attach_focused: bool,
    /// The announcement says which screen just opened (the chat, after signing in). It goes once focus lands on a
    /// control: by then the person is working on that screen (T407).
    arrival: bool,
}

/// Where the keyboard goes on the joining and sign-in screens, once it is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormFocus {
    /// The password, after "Use a password instead".
    Password,
    /// The first box to fill in again after a try that failed.
    Again,
    /// Cancel, while the organization's page is open in the browser, and the button that opened that page.
    Cancel,
    Organization,
}

/// A control in the chat area that keyboard focus moves to (rule 1 of the Craft accessibility standard, T407).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Return {
    /// The app bar's buttons that open the Activity, Calls, Files and Saved panes.
    Activity,
    Calls,
    Files,
    Saved,
    /// The first control in the area that is open: one of those panes, the Calendar or what a search found (T596).
    Area,
    /// Remove from saved, in this row of the Saved pane.
    Unsave(usize),
    /// The message search box, or its Search button.
    SearchBox,
    SearchButton,
    /// The button that opens the search on a phone.
    Find,
    /// A message's own text, by cursor: it takes focus, and Enter selects it.
    Message(u64),
    /// A message's reply count, which opens its thread.
    Replies(u64),
    /// The Reply button under a post of a channel (T535).
    Answer(u64),
    /// The View thread button over replies to the unavailable message at this cursor.
    Orphan(u64),
    /// A message's Delete button, and the Keep answer of its "Delete this message?" confirmation.
    Delete(u64),
    KeepMessage(u64),
    /// The control that loads more of this range, from its oldest end or its newest (T353).
    Load(Unloaded, bool),
    /// The composer (T342b), and the Importance button by it (T441).
    Composer,
    Importance,
    /// The Send later button by it (T487), and the Poll button (T488).
    SendLater,
    NewPoll,
    /// The Stickers button by the composer (T641).
    Stickers,
    /// A tab of the room, by its number, and the button that changes them (T645).
    Tab(u32),
    EditTabs,
    /// The Emoji button by the composer (T642), and More reactions under a message (T643).
    Emoji,
    MoreReactions(u64),
    /// A picture's View button, by its file (T644).
    View([u8; 16]),
    Record,
    StopRecording,
    /// A poll's Close poll button, and the Keep open answer of its question.
    ClosePoll(u64),
    KeepPoll(u64),
    /// The box for a reply in a thread (T442).
    ThreadReply,
    /// The Options button over a conversation on a phone (T427).
    Options,
}

/// A message in the conversation, and how far below the top of the view its bubble starts and it ends (T353).
#[derive(Clone, Copy)]
struct Spot {
    cursor: u64,
    start: f32,
    end: f32,
}

/// How a window draws a conversation.
struct View {
    /// As in `Bubbles`.
    window: u64,
    /// How far it is scrolled is kept under this.
    visit: u64,
    selected: Option<u64>,
    /// Asking "Delete this message?" for the selected one.
    confirming: bool,
    /// The highlighted message, and whether it was scrolled to.
    focus: Option<u64>,
    focus_scrolled: bool,
}

/// What came of drawing it.
struct Drawn {
    place: Place,
    action: Option<MessageAction>,
    /// The highlighted message is among those drawn.
    focus_found: bool,
}

/// Where the reader is in the conversation being drawn (T353).
struct Place {
    /// The message to put back where it was, now that something was added above it.
    keep: Option<Spot>,
    /// The first message in view.
    seen: Option<Spot>,
    /// The last message drawn so far.
    last: Option<Spot>,
    /// `seen` is the message beside the control that is loading, and stays.
    beside: bool,
    /// The range being loaded, and whether from its oldest end.
    loading: Option<(Unloaded, bool)>,
    /// Whether the control that is loading it is in view.
    at_control: bool,
    /// Where the conversation starts, on the screen.
    top: f32,
    /// Whether the end of the conversation is in view.
    at_end: bool,
}

impl Place {
    /// The message at `cursor` was just drawn, with its bubble at `start` on the screen; or passed over, without one,
    /// because it is read in its thread.
    fn pass(&mut self, ui: &Ui, cursor: u64, start: Option<f32>) {
        let view = ui.clip_rect().top();
        let end = ui.cursor().top();
        let spot = Spot { cursor, start: start.unwrap_or(end) - view, end: end - view };
        if let Some(kept) = self.keep.filter(|kept| kept.cursor == cursor) {
            // The bubble's top stays: an author line may go from above it, and the message may grow below. When the
            // message went to its thread, the one after it stays.
            let back = if start.is_some() { kept.start - spot.start } else { kept.end - spot.end };
            if back.abs() > 0.5 {
                // Applied at the end of this pass, as the conversation's scroll area does not animate.
                ui.scroll_with_delta(egui::vec2(0.0, back));
                ui.ctx().request_discard("the conversation goes back to the message being read");
            }
        }
        self.last = Some(spot);
        if self.beside {
            return;
        }
        // The control that loads older messages continues the message after it.
        self.beside = self.at_control;
        if self.beside || self.seen.is_none_or(|seen| seen.end <= 0.0) {
            self.seen = self.last;
        }
    }

    /// The conversation was drawn. What it scrolled by afterwards moves the message being read; at its end it follows
    /// new messages instead, and keeps no place.
    fn scrolled(&mut self, area: &egui::scroll_area::ScrollAreaOutput<()>) {
        let offset = area.state.clamped_offset().y;
        let by = offset - (area.inner_rect.top() - self.top);
        let at_end = offset + area.inner_rect.height() >= area.content_size.y - 1.0;
        self.at_end = at_end;
        self.seen = self.seen.filter(|_| !at_end).map(|seen| Spot { start: seen.start - by, end: seen.end - by, ..seen });
    }

    /// The control that loads from the `oldest` end of `range` or its newest was just drawn, in view or not.
    fn control(&mut self, range: Unloaded, oldest: bool, in_view: bool) {
        if in_view && self.loading == Some((range, oldest)) {
            self.at_control = true;
            // The one that loads the next messages continues the message before it.
            if oldest && self.last.is_some() {
                self.seen = self.last;
                self.beside = true;
            }
        }
    }
}

/// A room's button in the room list. Its id is the room's, so a room added above it does not move keyboard focus to
/// another room (T317).
fn room_button(ui: &mut Ui, height: f32, row: &RoomRow, text: impl Into<egui::WidgetText>) -> egui::Response {
    let id = egui::Id::unique(("crewcraft-room", &row.name));
    ui.scope_builder(egui::UiBuilder::new().scope_id(id), |ui| {
        ui.add_sized([ui.available_width(), height], egui::Button::selectable(row.selected, text.into()))
    })
    .inner
}

/// Focus `response` if it is the control `focus_to` names, once.
fn focus_if<C: PartialEq>(focus_to: &mut Option<C>, control: C, response: &egui::Response) {
    if *focus_to == Some(control) {
        response.request_focus();
        *focus_to = None;
    }
}

/// What a message is drawn with (T340b): who is reading, the theme's colours, which message is selected, the files and
/// the reply counts of the room.
#[derive(Clone, Copy)]
struct Bubbles<'a> {
    /// 0 in the first window, another number in each other one (T634): what is drawn in several has an id of its own in each.
    window: u64,
    me: &'a str,
    faces: &'a pictures::Faces,
    /// The names of the groups the reader is in (T520).
    groups: &'a std::collections::BTreeSet<String>,
    colors: Option<appearance::BubbleColors>,
    selected: Option<u64>,
    confirming: bool,
    files: &'a std::collections::BTreeMap<u64, Vec<FileChip>>,
    /// Image previews by file id (T333).
    previews: &'a HashMap<[u8; 16], egui::TextureHandle>,
    /// Which of them can move, and play (T640).
    moving: &'a moving::Playing,
    /// The voice message that plays (T567).
    voice: voice::Heard,
    replies: &'a std::collections::BTreeMap<u64, usize>,
    /// What the room's quote replies quote (T342b), and whether a message can be quoted.
    quotes: &'a std::collections::BTreeMap<u64, quote::Block>,
    can_quote: bool,
    /// Whether messages can be reported to the moderators (T486).
    can_report: bool,
    /// The room's important and urgent messages (T441).
    marks: &'a std::collections::BTreeMap<u64, crewcraft_client_core::room_view::Importance>,
    /// Where the room's forwarded messages come from (T440), and whether a message can be forwarded.
    origins: &'a std::collections::BTreeMap<u64, crewcraft_client_core::room_view::Origin>,
    can_forward: bool,
    /// Any emoji can be a reaction, not only the six with a name (T643).
    any_reaction: bool,
    /// Whether there are libraries to keep a file in (T543).
    can_keep: bool,
    /// Its pictures can become stickers (T641).
    can_stick: bool,
    /// Whether the person may delete what others wrote here (T477).
    moderates: bool,
    /// What the organization does not let them do (T656).
    barred: crewcraft_client_core::rules::Barred,
    /// Whether the server tells what a message said before it was edited (T479).
    versions: bool,
    /// Whether there are links to messages here (T498).
    can_link: bool,
    /// Who reacted to each message with what (T341b).
    reactions: &'a std::collections::BTreeMap<u64, crewcraft_ui_model::MessageReactions>,
    pinned: Option<u64>,
    saved: &'a std::collections::BTreeSet<u64>,
    /// In the thread pane: its box is for the reply, and a reply carries no quote.
    thread: bool,
    /// A team's channel: every message on the left, under its author and time (T535).
    posts: bool,
    /// A reply under its post, which is answered and quoted nowhere else.
    reply: bool,
    /// An archive room (T350d2): nothing can be selected, replied to or reacted to.
    read_only: bool,
    /// Whether the person can start a post here, so also quote and pin, and whether they can reply in a thread (T521).
    starts: bool,
    answers: bool,
    clock: Option<Clock>,
    /// When each message was sent, by cursor (T439); an imported one, first sent (T350d2).
    times: &'a std::collections::BTreeMap<u64, u64>,
    /// The room's polls (T488).
    polls: &'a polls::Shown,
    /// What is behind links in the room's messages (T579).
    cards: &'a std::collections::BTreeMap<u64, link_cards::LinkCard>,
    /// Who has read the person's own messages, in words by cursor (T485).
    seen: &'a std::collections::BTreeMap<u64, String>,
    /// The message to highlight (a search result), and whether to scroll to it (T321).
    focus: Option<u64>,
    scroll: bool,
}

impl Bubbles<'_> {
    /// Whether a chosen message has a Reply button: a post of a channel has one under it at all times (T535).
    fn can_reply(&self) -> bool {
        self.answers && !self.thread && !self.posts
    }

    fn quotable(&self) -> bool {
        self.can_quote && self.starts && !self.thread && !self.reply
    }

    fn can_answer(&self) -> bool {
        self.can_reply() || self.quotable()
    }
}

/// What the person did to a message in the feed (T316).
enum MessageAction {
    /// Clicked one of their own messages: select it, or clear the selection.
    Select(u64),
    /// Open the page a link of a message leads to (T473).
    OpenLink(String),
    /// Copy a link to the message at this cursor (T498).
    CopyLink(egui::Context, u64),
    /// Save a message's file (T330e).
    Save(FileChip),
    /// Play this voice message, or stop it (T567).
    Play(FileChip),
    /// Show this picture as large as the window (T644).
    View([u8; 16]),
    /// Play this moving picture, or pause it (T640).
    Move([u8; 16]),
    /// Load more messages of this range, from its oldest end or its newest (T353); the control, if it had focus.
    Load(Unloaded, bool, Option<egui::Id>),
    /// Open the thread of the message at this cursor (T340b), from this control, which focus returns to when it
    /// closes (T407).
    OpenThread(u64, Return),
    /// Show what the message at this cursor said before it was edited (T479); the button that was pressed.
    Versions(u64, egui::Id),
    /// Report the message at this cursor to the moderators (T486); the button that was pressed.
    Report(u64, egui::Id),
    /// Quote the message at this cursor in the next message (T342b).
    Quote(u64),
    /// Show the quoted message at this cursor (T342b).
    OpenQuoted(u64),
    /// Ask where the message at this cursor goes (T440).
    Forward(u64),
    /// Ask in which library the file of the message at this cursor is kept (T543).
    KeepFile(FileChip, u64),
    /// Ask how the sticker made from the picture of the message at this cursor is called (T641).
    MakeSticker(FileChip, u64),
    /// Add (`true`) or take back a reaction on the message at this cursor (T341b).
    React(u64, Reaction, bool),
    /// Choose any emoji as a reaction to the message at this cursor (T643).
    MoreReactions(u64),
    Pin(u64, bool),
    SaveMessage(u64, bool),
    MarkUnread(u64),
    Edit(u64, String),
    AskDelete,
    Delete(u64),
    Keep,
    /// Choose these in the poll at this cursor (T488); show who chose what in it, or not; end it, once asked again.
    Vote(u64, u16),
    PollNames(u64, bool),
    AskClosePoll(u64),
    ClosePoll(u64),
    KeepPoll,
}

/// The panes of the phone layout (REQUIREMENTS 2.9): the room list, one conversation, and the account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PhonePane {
    #[default]
    Chats,
    Conversation,
    Account,
}

/// Below this width (in points) the chat screen uses the phone layout.
pub const PHONE_MAX_WIDTH: f32 = 600.0;
/// Below this height too, on the whole screen: the bars, the room's options and the message box of the wide layout leave no
/// place for the conversation (T575). Such are a phone held sideways, and a computer's window at 200 %.
const WIDE_MIN_HEIGHT: f32 = 430.0;
/// Below this width the tabs of the phone layout stand close together, and a dialog's buttons take more than one row.
const TABS_WIDTH: f32 = 260.0;
/// How wide a search box of the title bar is.
const SEARCH_WIDTH: f32 = 180.0;
/// How much of a long address the title bar shows at least beside the search boxes.
const ADDRESS_WIDTH: f32 = 160.0;
/// How much of a server's long name the title bar shows, or it leaves the name out.
const SERVER_WIDTH: f32 = 80.0;
/// What the Options button takes of the phone's conversation bar, and the least there is for the room's name beside it.
const OPTIONS_WIDTH: f32 = 84.0;
const NAME_WIDTH: f32 = 90.0;
/// The smallest height of anything tapped in the phone layout, in points.
pub const TOUCH_TARGET: f32 = 44.0;
/// Less than this is no list to choose from.
const LIST_MIN_HEIGHT: f32 = 100.0;
/// What a dialog's frame and the space above it take of the window's height.
const DIALOG_MARGINS: f32 = 56.0;
/// What the edges of a phone's conversation take between the room's options and the message box, with no message in view.
const MARGINS: f32 = 30.0;

impl Window {
    /// The enrollment screen until the app says otherwise.
    pub fn new() -> Self {
        Self::default()
    }

    /// Show `name` in the title bar and on the sign-in screen instead of "CrewCraft" (an organization's name, T314).
    /// Empty restores "CrewCraft".
    pub fn set_title(&mut self, name: &str) {
        self.title = name.trim().to_owned();
    }

    /// Show times in the person's own time zone, as `clock` tells it (T439).
    pub fn set_clock(&mut self, clock: Clock) {
        self.clock = Some(clock);
    }

    /// Draw message bubbles in the theme's `bubble-mine` and `bubble-other` colours (T315).
    pub fn set_bubble_colors(&mut self, colors: appearance::BubbleColors) {
        self.bubbles = Some(colors);
    }

    /// The title-bar name.
    pub fn title(&self) -> &str {
        if self.title.is_empty() { "CrewCraft" } else { &self.title }
    }

    /// How many messages wait for the person, in the rooms they neither muted nor hid (T490). 0 while signed out.
    pub fn unread(&self) -> u32 {
        self.rooms.total_unread()
    }

    /// The pane the phone layout shows.
    pub fn phone_pane(&self) -> PhonePane {
        self.phone_pane
    }

    /// Whether the phone's back button was pressed where there is nothing to go back from, since the last call: the
    /// app then gives way to whatever was used before it (T411).
    pub fn take_leaving(&mut self) -> bool {
        std::mem::take(&mut self.leaving)
    }

    pub fn screen(&self) -> Screen {
        self.screen.unwrap_or(Screen::Enroll)
    }

    /// The message the composer is editing, `(room, cursor)` (T316).
    pub fn editing(&self) -> Option<(&str, u64)> {
        self.editing.as_ref().map(|(room, cursor)| (room.as_str(), *cursor))
    }

    /// Whether the sign-in screen is waiting for the person to finish signing in in the browser (T611h).
    pub fn waiting_for_browser(&self) -> bool {
        self.waiting_for_browser
    }

    /// The text shown above the current screen (the last failure or hint), if any.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Everything the window asked for since the last call, oldest first.
    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    pub fn apply(&mut self, update: Update) {
        // A link to fill in changes nothing else: an enrollment in progress stays in progress.
        if let Update::InvitationLink(link) = update {
            if self.screen() == Screen::Enroll && !self.busy {
                self.link = link;
            }
            return;
        }
        // The browser page opening changes nothing but what the sign-in screen says: the sign-in is still in progress.
        if update == Update::WaitingForBrowser {
            self.waiting_for_browser = self.busy && matches!(self.screen(), Screen::SignIn | Screen::Enroll);
            self.on_cancel = false;
            return;
        }
        if self.busy && self.screen() != Screen::Chat && matches!(update, Update::Failed(_)) {
            self.form_focus = match (self.waiting_for_browser, self.form_focus) {
                (true, _) => self.on_cancel.then_some(FormFocus::Organization),
                (false, Some(FormFocus::Cancel)) => Some(FormFocus::Organization),
                (false, _) => Some(FormFocus::Again),
            };
        }
        self.busy = false;
        self.waiting_for_browser = false;
        match update {
            Update::NeedsEnrollment => self.go(Screen::Enroll),
            Update::AuthenticatorSetup { otpauth_uri } => {
                self.otpauth_uri = otpauth_uri;
                self.go(Screen::Authenticator);
            }
            Update::ExistingAccount => {
                self.otpauth_uri.clear();
                self.go(Screen::Authenticator);
            }
            Update::Enrolled { server } => {
                self.server = server;
                self.otpauth_uri.clear();
                self.go(Screen::SignIn);
            }
            Update::SignedIn { email, rooms } => {
                self.reset_guest_lobby();
                // Signed in again while the chat was showing: the worker resumed the session after a lost connection.
                // Otherwise the chat is a new screen, and the status line says so: focus is on nothing until the person
                // presses Tab, and no field is focused for them (on a phone that would raise the keyboard unasked).
                // After a reconnect the room that was open stays open, when the person is still in it (T319a).
                let reopen = (self.screen() == Screen::Chat).then(|| self.rooms.selected().map(str::to_owned)).flatten();
                if self.screen() == Screen::Chat {
                    self.announce("Connected to the server again.".to_owned());
                } else {
                    self.announce(format!("Signed in to {}.", self.title()));
                    self.arrival = true;
                    self.room_visit += 1;
                }
                self.focus_to = None;
                self.thread_opener = None;
                self.search_opener = None;
                self.email = email;
                self.unloaded.clear();
                self.chat_windows.signed_in(&rooms);
                self.stale = self.feeds.keys().cloned().collect();
                self.forget_loads();
                self.pins.clear();
                self.saved_messages = None;
                self.saved_view = false;
                self.activity_filter = None;
                self.activity_snapshot = None;
                self.activity_counters = None;
                self.activity_unread = 0;
                self.activity_marking = None;
                self.activity_failed = false;
                self.forms_reconnected();
                self.rooms = RoomList::new();
                self.rooms.set_labels(self.room_labels.clone());
                self.name_rooms();
                for room in &rooms {
                    self.rooms.add(room);
                    if let Some(settings) = self.room_settings.get(room) {
                        self.rooms.set_settings(room, *settings);
                    }
                }
                self.go(Screen::Chat);
                // A room that was open and is not listed now is gone: `RoomGone` follows and says so, and no other room
                // is opened in its place.
                let first = match reopen {
                    Some(room) => rooms.contains(&room).then_some(room),
                    None => self.rooms.rows().first().map(|row| row.name.clone()),
                };
                if let Some(first) = first {
                    self.open_room(&first, false);
                }
                self.open_waiting_place();
                // Said when the app started, and gone too soon if the sign-in took its place.
                if let Some(why) = self.app_update.not_updated.take() {
                    self.apply(Update::Failed(why));
                }
            }
            Update::Snapshot { room, shown } => {
                self.feeds.insert(room.clone(), feed_rows(&shown));
                self.stale.remove(&room);
                self.keep_reading(&room);
                self.continue_opening(&room);
            }
            Update::Unloaded { room, ranges } => {
                self.unloaded.insert(room, ranges);
            }
            Update::LoadedOlder { room, added } => self.loaded_older(&room, added),
            Update::LoadedAround { room, target, found } => self.loaded_around(&room, target, found),
            Update::Gap { room, notice } => {
                self.gaps.insert(room, notice);
            }
            Update::Recovered { room } => {
                self.unloaded.remove(&room);
                if self.loading.remove(&room).is_some() && self.rooms.selected() == Some(room.as_str()) {
                    self.announcement = None;
                }
                self.message_files.remove(&room);
                self.threads.remove(&room);
                self.quotes.forget(&room);
                self.origins.remove(&room);
                self.marks.forget(&room);
                self.reactions.remove(&room);
                self.archived.remove(&room);
                self.sent_times.remove(&room);
                self.link_cards.remove(&room);
                self.open_calls.remove(&room);
                self.call_guests.remove(&room);
                self.call_lines.remove(&room);
                self.continued.remove(&room);
                if self.rooms.selected() == Some(room.as_str()) {
                    self.selected_message = None;
                }
                if self.open_thread.as_ref().is_some_and(|(of, _)| of == &room) {
                    self.open_thread = None;
                }
            }
            Update::Unread { room, unread } => {
                let before = self.rooms.rows().into_iter().find(|row| row.name == room).map(|row| row.unread);
                let away = self.rooms.selected() != Some(room.as_str()) && !self.archived.contains(&room);
                let away = !self.new_room.just_added(&room) && away && !self.in_front(&room);
                if self.rooms.set_unread(&room, unread) && away && before.is_some_and(|before| unread > before) {
                    let what = if self.watch.rings(&room) { "Urgent message" } else { "New messages" };
                    self.announce(format!("{what} in {}: {unread} unread", self.label(&room)));
                }
                self.watch_read(&room, u64::from(unread));
            }
            Update::Newest { room, line } => {
                self.hear_newest(&room, &line);
                self.watch_newest(&room, &line);
            }
            Update::Ring { room, call } => self.call_rings(room, call, None),
            Update::Rung { room, call, by } => self.call_rings(room, call, Some(by)),
            Update::CallRing { person, outcome } => self.ring_told(person, outcome),
            Update::Mention { room, line } => self.watch_mention(&room, &line),
            Update::ReadState { room, unread } => {
                self.rooms.set_read_state(&room, unread);
                self.watch_read(&room, unread);
            }
            Update::RoomSettings { room, settings } => {
                let was_hidden = self.rooms.settings(&room).hidden;
                self.room_settings.insert(room.clone(), settings);
                self.rooms.set_settings(&room, settings);
                self.watch_settings(&room, settings);
                // A room the person hides leaves the list, and its conversation closes with it. A room already hidden
                // and opened from the room search stays open when its settings are reported again.
                if settings.hidden && !was_hidden && self.rooms.selected() == Some(room.as_str()) {
                    self.rooms.clear_selection(&room);
                    self.selected_message = None;
                    self.open_thread = None;
                    self.phone_pane = PhonePane::Chats;
                }
            }
            Update::MarkedUnread { room } => {
                self.chat_windows.close(&room);
                if self.rooms.selected() == Some(room.as_str()) {
                    self.rooms.clear_selection(&room);
                    self.selected_message = None;
                    self.open_thread = None;
                    self.phone_pane = PhonePane::Chats;
                    self.focus_room = Some(room);
                }
            }
            Update::SearchResults { query, results } => {
                self.hear(match results.len() {
                    0 => "No messages found.".to_owned(),
                    1 => "1 message found.".to_owned(),
                    count => format!("{count} messages found."),
                });
                self.results = Some((query, results));
                self.show_chat();
            }
            Update::Uploaded { room, file } => {
                self.phone_files.one_done(&room);
                self.hear(format!("{} is ready to be sent.", file.name));
                self.pending_files.entry(room).or_default().push(file);
            }
            Update::Library(news) => self.library_told(news),
            Update::Stickers(news) => self.stickers_told(news),
            Update::Tabs(news) => self.tabs_told(news),
            Update::NotAdded { room } => self.phone_files.one_done(&room),
            Update::Transfers(transfers) => self.transfers = transfers,
            Update::PicksFiles => self.phone_files.offered = true,
            Update::ChoosesFiles => self.chooses_files = true,
            Update::FilesChosen { wanted, files } => self.files_chosen(wanted, files),
            Update::NoFileChooser(wanted) => self.no_file_chooser(wanted),
            Update::Adding { room, files } => self.phone_files.adding(room, files),
            Update::Attachments { room, files } => {
                self.message_files.insert(room, files.into_iter().collect());
            }
            Update::Threads { room, parents } => {
                self.threads.insert(room, parents.into_iter().collect());
            }
            Update::AppVersion(newer) => self.newer_app(newer),
            Update::AppPackage(package) => self.app_package(package),
            Update::NotUpdated(why) => {
                self.app_update.not_updated = Some(why.clone());
                self.apply(Update::Failed(why));
            }
            Update::Access(ends) => self.access = ends,
            Update::QuotesOffered(offered) => self.quotes.offered = offered,
            Update::Quotes { room, quotes } => self.quotes.set(room, quotes),
            Update::MentionsOffered(offered) => self.mentions.offered = offered,
            Update::MentionsOnlyOffered(offered) => self.mentions_only_offered = offered,
            Update::Sections { offered, sections } => {
                if let Some(done) = self.sections.told(offered, sections) {
                    self.announce(done);
                }
            }
            Update::VersionsOffered(offered) => self.versions.offered = offered,
            Update::FilePagesOffered(offered) => {
                // The area as another server showed it is of no use.
                if self.files_page.offered != offered {
                    self.files_view = None;
                }
                self.files_page.offered = offered;
            }
            Update::LookIntoOffered(offered) => self.look_into.offered = offered,
            Update::AdministrationOffered(offered) => {
                // Somebody who is no administrator any more sees nobody's devices, and no rooms.
                if self.administration.offered && !offered {
                    self.administration = administration::Administration::default();
                    self.server_rooms = server_rooms::ServerRooms::default();
                    self.server_look = server_look::ServerLook::default();
                    self.server_rules = server_rules::ServerRules::default();
                    self.server_groups = server_groups::ServerGroups::default();
                }
                self.administration.offered = offered;
            }
            Update::LookOffered(offered) => self.server_look.offered = offered,
            Update::RulesOffered(offered) => self.server_rules.offered = offered,
            Update::GroupChangesOffered(offered) => self.server_groups.offered = offered,
            Update::Barred(barred) => self.now_barred(barred),
            Update::ThemeRead(read) => self.theme_read(read),
            Update::LogoRead(read) => self.logo_read(read),
            Update::Administered { act, answer } => self.administered(&act, answer),
            Update::ServiceLooks(looks) => self.look_into.service_looks = looks,
            Update::TeamsLike(offered) => self.new_room.likes_offered = offered,
            Update::Looked { ask, answer } => self.looked_into(&ask, answer),
            Update::FilePage { ask, answer } => self.paged_files(&ask, answer),
            Update::FindOffered(offered) => {
                self.find.offered = offered;
                self.find.open &= offered;
            }
            Update::Found { ask, answer } => self.found(&ask, answer),
            Update::NotesOffered(offered) => self.notes.offered = offered,
            Update::Notes { meeting, answer } => self.notes_told(meeting, answer),
            Update::NotesSaved { meeting, answer } => self.notes_saved(meeting, answer),
            Update::SeriesOffered(offered) => self.series_offered(offered),
            Update::SeriesPlansOffered(offered) => self.series_plans_offered(offered),
            Update::FreeTimesOffered(offered) => self.calendar.finding = free_times::Finding { offered, ..Default::default() },
            Update::FreeTimes { ask, answer } => self.free_times_told(&ask, answer),
            Update::AnswersOffered(offered) => self.answers = meeting_answers::Answers { offered, ..Default::default() },
            Update::ProposedTimesOffered(offered) => self.answers.proposes = offered,
            Update::Answers { act, answer } => self.answers_told(act, answer),
            Update::CallHoldOffered(offered) => self.held.offered = offered,
            Update::CallGroupsOffered(offered) => self.groups.offered = offered,
            Update::HeldCalls { calls, over } => self.calls_held(calls, over),
            Update::VenuesOffered(offered) => self.venues = venues::Venues::offered(offered),
            Update::Venues { ask, answer } => self.venues_told(ask, answer),
            Update::Series { act, answer } => self.series_told(act, answer),
            Update::MeetingRolesOffered(offered) => self.meeting_roles.offered = offered,
            Update::MeetingRoles { meeting, answer, members } => self.meeting_roles_told(meeting, answer, members),
            Update::AttendanceOffered(offered) => self.attendance.offered = offered,
            Update::Attendance { meeting, answer } => self.attendance_told(meeting, answer),
            Update::CallHistoryOffered(offered) => {
                self.calls_page.offered = offered;
                self.calls_page.open &= offered;
            }
            Update::PastCalls { missed, before, answer } => self.past_calls(missed, before, answer),
            Update::Versions { room, target, answer } => self.versions.told(room, target, answer),
            Update::PresenceOffered(offered) => self.status.offered = offered,
            Update::Presence(presence) => self.status.told(presence),
            Update::PollsOffered(offered) => self.polls.offered = offered,
            Update::PollPosted(answer) => self.poll_posted(answer),
            Update::Polls { room, polls } => self.polls.told(room, polls),
            Update::PollFailed(why) => self.notice = Some(why),
            Update::LinkCards { room, cards } => {
                self.link_cards.insert(room, cards.into_iter().collect());
            }
            Update::LaterOffered(offered) => self.later.offered = offered,
            Update::RepeatsOffered(offered) => self.later.repeats = offered,
            Update::KeptForLater(answer) => self.kept_for_later(answer),
            Update::Waiting(waiting) => self.waiting_told(waiting),
            Update::Suggestions(suggestions) => self.suggestions_told(suggestions),
            Update::WaitingFailed(why) => self.later.failed(why),
            Update::FeedbackOffered(offered) => self.feedback.offered = offered,
            Update::FeedbackAnswered(answer) => self.feedback_answered(answer),
            Update::ReportsOffered(offered) => self.reports.offered = offered,
            Update::Reported(answer) => self.reported(answer),
            Update::Reports(reports) => self.reports_told(reports),
            Update::ReportsFailed(why) => self.reports.failed(why),
            Update::ReceiptsOffered(offered) => self.receipts.offered = offered,
            Update::Receipts { room, receipts } => (self.receipts.room, self.receipts.read) = (room, Some(receipts)),
            Update::AbsencesOffered(offered) => self.absences.offered = offered,
            Update::AbsenceSet(answer) => self.absence_set(answer),
            Update::WorkHoursOffered(offered) => self.working.offered(offered),
            Update::WorkHours(all) => self.working.told(all),
            Update::WorkHoursSet(answer) => self.work_hours_set(answer),
            Update::DirectoryOffered(offered) => self.directory.offered(offered),
            Update::Directory { ask, answer } => self.directory_told(ask, answer),
            Update::PicturesOffered(offered) => self.faces.offered(offered),
            Update::Pictures(people) => self.faces.listed(people),
            Update::Voice(news) => self.voice_told(news),
            Update::Picture { person, bytes } => self.faces.told(person, &bytes),
            Update::PictureSet(answer) => self.picture_set(answer),
            Update::WritingOffered(offered) => self.writing.offered = offered,
            Update::Writing { room, people } => self.writing.told(room, people),
            Update::StatusSet(answer) => self.status_set(answer),
            Update::OwnDevicesOffered(offered) => self.own_devices.offered = offered,
            Update::OwnDevices(devices) => self.own_devices.told(devices),
            Update::DeviceCodesOffered(offered) => self.own_devices.invites = offered,
            Update::DeviceInvited(answer) => self.own_devices.invited(answer),
            Update::OwnDevicesFailed(reason) => self.own_devices.failed(reason),
            Update::Groups { room, groups } => self.mentions.grouped(room, groups),
            Update::Mentionable { room, members } => self.mentions.listed(room, members),
            Update::MarksOffered(offered) => self.marks.offered = offered,
            Update::Marks { room, marks } => {
                self.marks.messages.insert(room, marks.into_iter().collect());
            }
            Update::Urgent { room, line } => self.watch_urgent(&room, line),
            Update::MarkBack { room, importance } => self.mark_back(room, importance),
            Update::ForwardOffered(offered) => {
                self.put_forward_away();
                self.forward.offered = offered;
            }
            Update::Origins { room, origins } => {
                self.origins.insert(room, origins.into_iter().collect());
            }
            Update::Forwarded { from, cursor, to } => self.forwarded(&from, cursor, &to),
            Update::NotForwarded { from, cursor, to, reason } => self.not_forwarded(&from, cursor, &to, &reason),
            Update::Storage { used, quota } => self.storage = Some((used, quota)),
            // Fetched again to be looked at in full: the small one stays as it is.
            Update::Preview { file, bytes } if self.viewer.took(&file, &bytes) && !matches!(self.previews.get(&file), Some(Preview::Requested)) => {}
            Update::Preview { file, bytes } => {
                let state = match decode_preview(&bytes) {
                    Some(image) => {
                        self.moving.add(file, &bytes);
                        Preview::Decoded(image)
                    }
                    None => Preview::Failed,
                };
                self.previews.insert(file, state);
            }
            Update::Files { files } => {
                if self.files_view.is_some() {
                    self.files_view = Some(Some(files));
                }
            }
            Update::Calls { room, open, lines } => {
                // Ring: a call someone else started that this app did not know about (T360a2).
                if let Some(open) = &open
                    && open.started_by != self.email
                    && self.open_calls.get(&room).is_none_or(|known| known.call != open.call)
                    && self.in_call.as_ref().is_none_or(|(_, call)| *call != open.call)
                {
                    self.notice = Some(format!("{} started a call in {}.", open.started_by, self.rooms.label(&room)));
                    self.watch_ring();
                }
                match open {
                    Some(open) => {
                        self.open_calls.insert(room.clone(), open);
                    }
                    None => {
                        self.open_calls.remove(&room);
                        self.call_guests.remove(&room);
                    }
                }
                self.call_lines.insert(room, lines.into_iter().collect());
                self.calls_changed();
                self.call_told();
            }
            Update::CallGuests { room, guests } => {
                self.call_guests.insert(room, guests);
            }
            Update::CallSecurity { room, call, from, .. } => {
                if self.in_call.as_ref().is_some_and(|(r, c)| *r == room && *c == call) {
                    self.call_security = Some((call, from));
                }
            }
            Update::CallSound(sound) => self.call_sounds(sound),
            Update::CallPictures(pictures) => self.call_pictures(pictures),
            Update::CallNow(now) => self.call_now(now),
            Update::SoundDevices(found) => self.sound_found(found),
            Update::Screens(found) => self.screens_found(found),
            Update::InCall { room, call, reason } => {
                // Who is in the call comes with the next read of the room. Until then the person is not offered to move a call
                // here that they just left here.
                self.in_call_told(&room, call, reason.is_some());
                let entered = call.map(|call| (room, call));
                if entered.is_none() {
                    self.call_security = None;
                }
                let another = entered != self.in_call;
                self.in_call = entered;
                if another {
                    self.call_sound = None;
                    self.forget_call_said();
                    self.call_pictures_anew();
                    self.call_acts_anew();
                    self.calling();
                }
                if let Some(reason) = reason {
                    self.notice = Some(reason);
                }
            }
            Update::Archive { room, times } => {
                self.archived.insert(room.clone());
                self.sent_times.insert(room, times.into_iter().collect());
            }
            Update::Times { room, times } => {
                self.sent_times.insert(room, times.into_iter().collect());
            }
            update @ (Update::Meetings { .. } | Update::MeetingSaved { .. } | Update::MeetingRefused { .. }) => self.apply_calendar(update),
            Update::Continued { room, .. } => {
                self.rooms.add(&room);
                self.phone_pane = PhonePane::Conversation;
                self.open_room(&room, true);
            }
            Update::CreateRoomsOffered(offered) => {
                self.new_room.offered = offered;
                self.new_room.open &= offered;
            }
            Update::People { query, found } => self.found_people(query, found),
            Update::RoomMade { room } => self.room_made(&room),
            Update::RoomNotMade { reason } => self.room_not_made(reason),
            Update::RoomsShown { rooms } => self.rooms_shown(&rooms),
            Update::MembersOffered(offered) => self.members_offered(offered),
            Update::Moderates { room, may } => self.moderates_told(room, may),
            Update::Posters { room, people } => self.posters_listed(&room, people),
            Update::Members { room, members } => self.members_listed(&room, members),
            Update::MembersFailed { room, reason } => self.members_failed(&room, reason),
            Update::MemberChanged { room, person, change } => self.member_changed(&room, &person, change),
            Update::MemberNotChanged { room, person, change, reason } => self.member_not_changed(&room, &person, change, reason),
            Update::RoomGone { room } => self.room_gone(&room),
            Update::Drafts(drafts) => {
                self.composer.restore(drafts);
                if let Some(open) = self.rooms.selected().map(str::to_owned).filter(|_| self.editing.is_none()) {
                    self.back_to_draft(&open);
                }
            }
            Update::GivenBack { room, parent, text, may_have_arrived } => self.given_back(&room, parent, &text, may_have_arrived),
            Update::EditGivenBack { room, target, text, may_have_arrived } => self.edit_given_back(room, target, text, may_have_arrived),
            Update::Unsent { room, text } => self.unsent(&room, &text),
            Update::RoomsAdded { rooms } => {
                self.rooms_added(&rooms);
            }
            Update::Directs { offered, labels } => self.directs(offered, labels),
            Update::Teams { offered, teams } => self.teams_listed(offered, teams),
            Update::SharedChannels { offered, channels } => self.sharing.listed(offered, channels),
            Update::ChannelShared { room, team, on } => self.channel_shared(&room, &team, on),
            Update::ChannelNotShared { room, team, on, reason } => self.channel_not_shared(&room, &team, on, reason),
            Update::RoomDetails { offered, details } => self.room_details(offered, details),
            Update::ArchivedRooms { offered, rooms } => self.archived_rooms(offered, rooms),
            Update::Posting { offered, rules } => self.posting(offered, rules),
            Update::KeptRooms { offered, rooms } => (self.details.says_how_long, self.details.kept) = (offered, rooms),
            Update::RoomDescribed { room, what } => self.room_described(&room, what),
            Update::RoomNotDescribed { room, what, reason } => self.room_not_described(&room, what, reason),
            Update::DirectOpened { room } => self.direct_opened(&room),
            Update::DirectNotOpened { reason } => self.direct_not_opened(reason),
            Update::Continuations { room, lines } => {
                self.continued.insert(room, lines.into_iter().map(|(cursor, archive, text)| (cursor, (archive, text))).collect());
            }
            Update::AnyReaction(offered) => self.emojis.any_reaction = offered,
            Update::Reactions { room, reactions } => {
                self.reactions.insert(room, reactions.into_iter().collect());
            }
            Update::Pin { room, pinned } => match pinned {
                Some(pinned) => {
                    self.pins.insert(room, pinned);
                }
                None => {
                    self.pins.remove(&room);
                }
            },
            Update::SavedMessages { messages } => self.saved_messages = Some(messages),
            Update::Activity { filter, snapshot } => {
                if self.screen() != Screen::Chat {
                    return;
                }
                let fresh = self.activity_counters.is_none_or(|(head, seen)| snapshot.head >= head && snapshot.seen >= seen);
                if fresh {
                    self.activity_counters = Some((snapshot.head, snapshot.seen));
                    self.activity_unread = snapshot.unread;
                    if self.activity_marking.is_some_and(|through| snapshot.seen >= through) {
                        self.activity_marking = None;
                    }
                    if self.activity_filter == Some(filter) {
                        self.activity_snapshot = Some(snapshot);
                        self.activity_failed = false;
                    }
                }
            }
            Update::ActivityFailed { text, refresh } => {
                self.notice = Some(text);
                self.activity_marking = None;
                if refresh {
                    self.activity_snapshot = None;
                    self.activity_failed = self.activity_filter.is_some();
                }
            }
            Update::ActivityReset => {
                self.activity_filter = None;
                self.activity_snapshot = None;
                self.activity_counters = None;
                self.activity_unread = 0;
                self.activity_marking = None;
                self.activity_failed = false;
            }
            Update::GuestLobby(update) => self.apply_guest_lobby(update),
            Update::OrganizationSignIn(on) => self.by_organization = on,
            Update::LastEmail(email) => {
                // What the person has typed on the sign-in form stays; a new enrollment may be for someone else (T428).
                if self.email.is_empty() || self.screen() != Screen::SignIn {
                    self.email = email;
                }
            }
            Update::InvitationLink(_) | Update::WaitingForBrowser => {}
            Update::Failed(text) => {
                self.app_update.failed();
                self.sections.failed(&text);
                self.notice = Some(text);
            }
            Update::FileSaved { name, opens } => self.file_saved(name, opens),
            Update::Done(text) => {
                self.notice = None;
                self.announce(text);
            }
            Update::SignedOut => {
                self.reset_guest_lobby();
                self.voice_over();
                self.watch.signed_out();
                self.chat_windows.signed_out();
                self.announcement = None;
                self.arrival = false;
                self.focus_to = None;
                self.thread_opener = None;
                self.search_opener = None;
                self.attach_focused = false;
                self.activity_filter = None;
                self.activity_snapshot = None;
                self.activity_counters = None;
                self.activity_unread = 0;
                self.activity_marking = None;
                self.activity_failed = false;
                self.show_rooms = Show::All;
                self.sections = sections::Sections::default();
                self.teams = teams::Teams::default();
                self.sharing = share_channel::Sharing::default();
                self.own_devices = own_devices::OwnDevices::default();
                self.status = self.status.signed_out();
                self.absences = absence::Absences::default();
                self.working = work_hours::Working::default();
                self.directory = directory::Directory::default();
                self.faces = pictures::Faces::default();
                self.saved_file = None;
                self.transfers.clear();
                self.writing = writing::Writing::default();
                self.receipts = receipts::Receipts::default();
                self.reports = reports::Reports::default();
                self.feedback = feedback::Feedback::default();
                self.administration = administration::Administration::default();
                self.server_rooms = server_rooms::ServerRooms::default();
                self.server_look = server_look::ServerLook::default();
                self.server_rules = server_rules::ServerRules::default();
                self.server_groups = server_groups::ServerGroups::default();
                self.barred = crewcraft_client_core::rules::Barred::default();
                self.look_into = look_into::LookInto::default();
                self.later = later::Later::default();
                self.polls = polls::Polls::default();
                self.link_cards.clear();
                self.looking = None;
                self.versions = versions::Versions::default();
                self.calls_page = calls_page::CallsPage::default();
                self.find = find::Find::default();
                self.files_page = files_page::FilesPage::default();
                self.colors.open = false;
                self.phone_pane = PhonePane::Chats;
                self.selected_message = None;
                self.focus_room = None;
                self.room_settings.clear();
                self.editing = None;
                self.results = None;
                self.message_query.clear();
                self.pending_files.clear();
                self.phone_files.signed_out();
                self.attach_path = None;
                self.attach_focus = None;
                self.message_files.clear();
                self.threads.clear();
                self.quotes = quote::Quotes::default();
                self.forward = forward::ForwardForm::default();
                self.library = library_page::LibraryPane::default();
                self.stickers = stickers::Stickers::default();
                self.tabs = room_tabs::RoomTabs::default();
                self.emojis = emoji::Emojis::default();
                self.opened_link = library_page::links::OpenedLink::default();
                self.origins.clear();
                self.marks = importance::Marks::default();
                self.reactions.clear();
                self.archived.clear();
                self.moderates.clear();
                self.sent_times.clear();
                self.open_calls.clear();
                self.call_guests.clear();
                self.files_view = None;
                self.pins.clear();
                self.saved_messages = None;
                self.saved_view = false;
                self.storage = None;
                self.previews.clear();
                self.moving.clear();
                self.viewer = viewer::Viewer::default();
                self.call_lines.clear();
                self.continued.clear();
                self.calendar = calendar::Calendar::default();
                self.attendance.shown = None;
                self.meeting_roles.page = None;
                self.answers.page = None;
                (self.venues.page, self.venues.list) = (None, None);
                self.notes.page = None;
                self.new_room = new_room::NewRoom::default();
                self.members = members::MembersPane::default();
                self.mentions = mentions::Picker::default();
                self.details = room_details::RoomDetails::default();
                self.direct = direct::DirectForm::default();
                self.room_labels.clear();
                self.in_call = None;
                self.held.clear();
                self.ring_in.clear();
                self.groups.clear();
                self.unanswered = unanswered::Unanswered::default();
                self.open_thread = None;
                self.thread_edit = None;
                self.thread_draft.clear();
                self.feeds.clear();
                self.stale.clear();
                self.gaps.clear();
                self.unloaded.clear();
                self.forget_loads();
                self.rooms = RoomList::new();
                self.composer = Composer::new();
                self.draft.clear();
                self.go(Screen::SignIn);
            }
        }
    }

    /// Draw the current screen. Call once per frame.
    /// The app hands over the whole window area; each screen paints its own panels.
    pub fn ui(&mut self, ui: &mut Ui) {
        reading::install(ui.ctx());
        self.prepare_previews(ui.ctx());
        self.size_keys(ui);
        self.show_tried(ui.ctx());
        // What is drawn now has been said: rooms that go later are a new announcement.
        self.gone.clear();
        self.members.drawn = false;
        let screen = self.screen();
        // A new screen starts with nothing focused. The control that had focus is gone, and egui would otherwise hand
        // focus to whatever on the new screen happens to share its id. The first Tab then reaches the first field.
        let gate = self.must_update();
        if self.drawn.is_some_and(|drawn| drawn != (screen, gate)) {
            ui.memory_mut(|memory| memory.stop_text_input());
        }
        self.drawn = Some((screen, gate));
        if !self.heard.is_empty() {
            reading::say(ui.ctx(), std::mem::take(&mut self.heard).join(" "));
        }
        self.threads_end();
        if back_pressed(ui) && !self.go_back(ui) {
            self.leaving = true;
        }
        // The screen's arrival was announced; once focus lands on a control the person is working there, and the
        // status line is left for changes away from focus.
        if self.arrival && ui.memory(|memory| memory.focused().is_some()) {
            self.arrival = false;
            self.announcement = None;
        }
        if screen == Screen::Chat && !gate {
            self.watch_focus(ui);
            self.say_in_use(ui);
            self.status_line_ui(ui);
            self.saved_file_ui(ui);
            self.transfers_ui(ui);
            if self.tells_of_newer_app() {
                egui::Panel::top("crewcraft-newer-app-panel").show(ui, |ui| self.newer_app_ui(ui));
            }
            if let Some(text) = self.access_in_chat() {
                egui::Panel::top("crewcraft-access-panel")
                    .show(ui, |ui| live_label(ui, "crewcraft-access", RichText::new(text).color(ui.visuals().warn_fg_color)));
            }
            self.ring_ui(ui);
            self.held_ui(ui);
            self.call_bar(ui);
            self.call_stage(ui);
            self.call_window_ui(ui);
            // The chat draws in a scope of its own id, so its controls keep their ids whether or not the status line
            // shows: otherwise a line appearing or going would move keyboard focus off the control that has it.
            let chat = ui.scope_id().with("crewcraft-chat");
            self.command_keys(ui);
            self.conversation_drawn = false;
            ui.scope_builder(egui::UiBuilder::new().scope_id(chat), |ui| self.chat_ui(ui));
            if self.conversation_drawn && !self.go_to.narrow {
                // A window that becomes too small for the wide layout goes on with the conversation.
                self.phone_pane = PhonePane::Conversation;
            }
            self.watch_recording();
            self.chat_windows_ui(ui);
            self.say_looking();
            self.quiet_ui(ui);
            self.go_to_ui(ui);
            self.opened_link_ui(ui);
            // After it: the focus these give back goes to its control in the next frame, without the dialog over that.
            self.sections_ui(ui);
            self.own_devices_ui(ui);
            self.status_ui(ui);
            self.absence_ui(ui);
            self.work_hours_ui(ui);
            self.directory_ui(ui);
            self.versions_ui(ui);
            self.reports_ui(ui);
            self.feedback_ui(ui);
            self.administration_ui(ui);
            self.server_rooms_ui(ui);
            self.server_look_ui(ui);
            self.server_rules_ui(ui);
            self.server_groups_ui(ui);
            self.look_into_ui(ui);
            self.later_ui(ui);
            self.polls_ui(ui);
            self.stickers_ui(ui);
            self.tabs_ui(ui);
            self.emoji_ui(ui);
            self.viewer_ui(ui);
            self.ring_in_ui(ui);
            self.groups_ui(ui);
            self.colors_ui(ui);
            self.about_ui(ui);
            self.sound_ui(ui);
            self.share_ui(ui);
            // A load that ended behind another pane moves no focus later.
            if !self.conversation_drawn {
                self.after_load = None;
            }
            self.ask_for_pictures();
            return;
        }
        egui::CentralPanel::default_margins().show(ui, |ui| {
            // The form scrolls where it does not fit, such as above the on-screen keyboard of a phone held sideways.
            // Not animated: `keep_focus_in_view` needs its scroll in the same frame.
            let view = ui.available_size();
            ScrollArea::vertical().id_salt("sign-in").auto_shrink(false).animated(false).show(ui, |ui| {
                ui.add_space((view.y * 0.12).min(80.0));
                ui.vertical_centered(|ui| {
                    // On a phone the form is as wide as the screen: a wider one would push its fields past both edges,
                    // where egui shows no text cursor and so never asks for the on-screen keyboard.
                    ui.set_max_width(ui.available_width().min(FORM_WIDTH));
                    egui::Frame::group(ui.style()).inner_margin(24.0).corner_radius(8.0).show(ui, |ui| {
                        ui.set_width(ui.available_width().min(FORM_WIDTH - 48.0));
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 8.0;
                            if ui.ctx().content_rect().width() < PHONE_MAX_WIDTH {
                                ui.spacing_mut().interact_size.y = TOUCH_TARGET;
                            }
                            if let Some(notice) = &self.notice {
                                live_label(ui, "crewcraft-notice-text", RichText::new(notice).color(ui.visuals().warn_fg_color));
                            }
                            match screen {
                                Screen::Enroll => {
                                    self.enroll_ui(ui);
                                    self.keep_device_ui(ui);
                                }
                                Screen::Authenticator => self.authenticator_ui(ui),
                                Screen::SignIn => self.sign_in_ui(ui),
                                // In a scope of its own id, as the chat: a notice that appears above leaves focus where it is.
                                Screen::Chat => {
                                    let gate = ui.scope_id().with("crewcraft-update-gate");
                                    ui.scope_builder(egui::UiBuilder::new().scope_id(gate), |ui| self.must_update_ui(ui));
                                }
                            }
                        });
                    });
                    self.about_link(ui);
                });
                if std::mem::replace(&mut self.form_view, view) != view {
                    keep_focus_in_view(ui);
                }
            });
        });
        if !self.about.open {
            self.hand_focus_back(ui);
        }
        self.about_ui(ui);
    }

    /// Say `text` through the status line's live region (rule 4 of the Craft accessibility standard).
    fn hear(&mut self, text: String) {
        self.heard.push(text);
    }

    fn announce(&mut self, text: String) {
        self.announcement = Some(text);
        self.arrival = false;
    }

    /// What the status line last announced, while it shows.
    pub fn announcement(&self) -> Option<&str> {
        self.announcement.as_deref()
    }

    fn go(&mut self, screen: Screen) {
        self.screen = Some(screen);
        self.password_instead = false;
        self.form_focus = None;
        self.notice = None;
        self.code = Zeroizing::default();
    }

    /// The way in that the invitation link in the form names, if it names one (T611k).
    fn way_in(&self) -> Option<crewcraft_enroll::SignInWay> {
        crewcraft_enroll::InvitationLink::parse(self.link.trim()).ok().and_then(|link| link.signin())
    }

    fn enroll_ui(&mut self, ui: &mut Ui) {
        screen_heading(ui, "Join a CrewCraft server");
        ui.label(if self.way_in() == Some(crewcraft_enroll::SignInWay::Organization) {
            "Paste the invitation link your administrator sent you."
        } else {
            "Paste the invitation link your administrator sent you, and choose a password."
        });
        let link_field = secret_field(ui, "Invitation link", &mut self.link, false);
        // The link is to be pasted again, whichever way was tried.
        if self.form_focus == Some(FormFocus::Organization) {
            self.form_focus = Some(FormFocus::Again);
        }
        self.again_from(ui, &link_field);
        // A link that names the way in offers only that way (T611k); otherwise both are offered.
        let way = self.way_in();
        if way != Some(crewcraft_enroll::SignInWay::Organization) {
            ui.label("If you have an account on this server already, type the password you have.");
            let password_field = secret_field(ui, "New password", &mut self.password, true);
            let ready = !self.busy && !self.link.trim().is_empty() && !self.password.is_empty();
            let enter = entered(ui, &[link_field, password_field], ready);
            if ui.add_enabled(ready, egui::Button::new("Enroll this device")).clicked() || enter {
                let link = Zeroizing::new(self.link.trim().to_owned());
                self.link = Zeroizing::default();
                let password = std::mem::take(&mut self.password);
                self.busy = true;
                self.actions.push(Action::Enroll { link, password });
            }
        } else {
            ui.label("Your organization signs you in: no password is needed here.");
        }
        if way == Some(crewcraft_enroll::SignInWay::Password) {
            return;
        }
        // An organization whose server signs people in with its own accounts (T611i): only the link is needed; the
        // sign-in, and any second factor, happen on the organization's page in the browser.
        ui.separator();
        if self.waiting_for_browser {
            self.browser_wait_ui(ui);
        } else {
            let ready = !self.busy && !self.link.trim().is_empty();
            if ui.add_enabled(ready, egui::Button::new("Enroll with your organization")).clicked() {
                let link = Zeroizing::new(self.link.trim().to_owned());
                self.link = Zeroizing::default();
                self.password = Zeroizing::default();
                self.busy = true;
                self.form_focus = Some(FormFocus::Cancel);
                self.actions.push(Action::EnrollExternal { link });
            }
        }
    }

    fn authenticator_ui(&mut self, ui: &mut Ui) {
        if self.otpauth_uri.is_empty() {
            // Someone who has an account here already (T418b): nothing to add to the authenticator.
            screen_heading(ui, "Confirm that it is you");
            ui.label("You have an account on this server. Type the code your authenticator app shows for it.");
        } else {
            screen_heading(ui, "Set up your authenticator");
            ui.label("Read this picture with your authenticator app, or copy the entry into it. Then type the code it shows.");
            qr::picture(ui, "The authenticator entry as a picture for a camera", &self.otpauth_uri);
            // The entry is read-only, but it takes focus so it can be read and copied; its label names it.
            let mut uri = self.otpauth_uri.as_str();
            let label = ui.label("Authenticator entry");
            form_field(ui, one_line(&mut uri)).labelled_by(label.id);
            if ui.button("Copy entry").clicked() {
                ui.ctx().copy_text(self.otpauth_uri.clone());
            }
        }
        let code_field = secret_field(ui, "Authenticator code", &mut self.code, false);
        self.again_from(ui, &code_field);
        let ready = !self.busy && is_code(&self.code);
        let enter = entered(ui, &[code_field], ready);
        if ui.add_enabled(ready, egui::Button::new("Confirm")).clicked() || enter {
            let code = std::mem::take(&mut self.code);
            self.busy = true;
            self.actions.push(Action::ConfirmAuthenticator { code });
        }
    }

    /// What to do while the organization's page is open in the browser. A phone may let CrewCraft go on only once the
    /// person is back in it (T414a), so it says to come back.
    fn browser_wait_ui(&mut self, ui: &mut Ui) {
        ui.label("Finish signing in on the page that opened in your browser.");
        ui.label("Then come back to CrewCraft.");
        let cancel = ui.button("Cancel");
        focus_if(&mut self.form_focus, FormFocus::Cancel, &cancel);
        self.on_cancel = cancel.has_focus();
        if cancel.clicked() {
            self.actions.push(Action::CancelSignIn);
        }
    }

    /// After a try that failed the person starts again at `field`, unless the keyboard is somewhere already. On a phone that
    /// would cover what went wrong with the keyboard.
    fn again_from(&mut self, ui: &Ui, field: &egui::Response) {
        if self.form_focus != Some(FormFocus::Again) {
            return;
        }
        self.form_focus = None;
        if !phone_screen(ui) && ui.memory(|memory| memory.focused().is_none()) {
            field.request_focus();
        }
    }

    fn sign_in_ui(&mut self, ui: &mut Ui) {
        self.logo_at_sign_in(ui);
        screen_heading(ui, &format!("Sign in to {}", self.title()));
        if !self.server.is_empty() {
            ui.label(format!("Server: {}", self.server));
        }
        ui.scope(|ui| self.access_sign_in_ui(ui));
        let label = ui.label("Email");
        let email_field = form_field(ui, one_line(&mut self.email)).labelled_by(label.id);
        if self.by_organization && !self.password_instead {
            self.organization_sign_in_ui(ui, Some(email_field));
            ui.separator();
            if !self.waiting_for_browser && ui.add_enabled(!self.busy, egui::Button::new("Use a password instead")).clicked() {
                self.password_instead = true;
                self.form_focus = Some(FormFocus::Password);
                ui.ctx().request_repaint();
            }
        } else {
            self.password_sign_in_ui(ui, email_field);
            ui.separator();
            self.organization_sign_in_ui(ui, None);
            ui.separator();
        }
        // The way out for a device the server no longer lets in: revoked, or its certificate ran out (T417). Only the
        // person goes there: a link opened here is ignored, because any web page can open one, and the form asks for a
        // password for the server the link names.
        if ui.add_enabled(!self.busy, egui::Button::new("Use a new invitation link")).clicked() {
            self.go(Screen::Enroll);
        }
    }

    /// Sign-in with a password and the authenticator's code. `email_field` is the box above it.
    fn password_sign_in_ui(&mut self, ui: &mut Ui, email_field: egui::Response) {
        let password_field = secret_field(ui, "Password", &mut self.password, true);
        focus_if(&mut self.form_focus, FormFocus::Password, &password_field);
        self.again_from(ui, &password_field);
        let code_field = secret_field(ui, "Authenticator code", &mut self.code, false);
        let ready = !self.busy && !self.email.trim().is_empty() && !self.password.is_empty() && is_code(&self.code);
        let enter = entered(ui, &[email_field, password_field, code_field], ready);
        if ui.add_enabled(ready, egui::Button::new("Sign in")).clicked() || enter {
            let password = std::mem::take(&mut self.password);
            let code = std::mem::take(&mut self.code);
            self.busy = true;
            self.actions.push(Action::SignIn { email: self.email.trim().to_owned(), password, code });
        }
    }

    /// Sign-in through the organization's own page (T611h): only the email is needed here; the password and any second
    /// factor are typed on that page, in the browser, never in CrewCraft. Enter in `email_field` presses the button, where
    /// this is the one way shown.
    fn organization_sign_in_ui(&mut self, ui: &mut Ui, email_field: Option<egui::Response>) {
        if self.waiting_for_browser {
            self.browser_wait_ui(ui);
            return;
        }
        let ready = !self.busy && !self.email.trim().is_empty();
        let enter = email_field.is_some_and(|field| entered(ui, &[field], ready));
        let button = ui.add_enabled(ready, egui::Button::new("Sign in with your organization"));
        if ready {
            focus_if(&mut self.form_focus, FormFocus::Organization, &button);
        }
        if button.clicked() || enter {
            self.busy = true;
            self.form_focus = Some(FormFocus::Cancel);
            self.actions.push(Action::SignInExternal { email: self.email.trim().to_owned() });
        }
    }

    /// Below the enrollment form on a device that is enrolled already: the way back (T417). The saved enrollment is
    /// replaced only when a new one has worked.
    fn keep_device_ui(&mut self, ui: &mut Ui) {
        if self.server.is_empty() {
            return;
        }
        ui.separator();
        ui.label("This device is enrolled already. That stays as it is until a new invitation link has worked.");
        if ui.add_enabled(!self.busy, egui::Button::new("Back to sign-in")).clicked() {
            self.link = Zeroizing::default();
            self.password = Zeroizing::default();
            self.go(Screen::SignIn);
        }
    }

    /// The room filter and the message search (T320c): Enter or the button sends the search, and the main pane then shows
    /// what it found.
    /// The two boxes. They stay the same ones, with the keyboard and what is typed, when they move to the other row.
    fn search_boxes(&mut self, ui: &mut Ui, width: f32) {
        new_room::part(ui, ("title-bar", "search"), |ui| self.search_boxes_ui(ui, width));
    }

    fn search_boxes_ui(&mut self, ui: &mut Ui, width: f32) {
        let label = ui.label("Search rooms");
        ui.add(one_line(&mut self.room_filter).hint_text("Type to filter").desired_width(width)).labelled_by(label.id);
        ui.add_space(16.0);
        let label = ui.label("Search messages");
        let search = ui.add(one_line(&mut self.message_query).hint_text("Find a message").desired_width(width)).labelled_by(label.id);
        focus_if(&mut self.focus_to, Return::SearchBox, &search);
        let enter = search.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let button = ui.button("Search");
        focus_if(&mut self.focus_to, Return::SearchButton, &button);
        if button.clicked() || enter {
            let query = self.message_query.trim();
            if !query.is_empty() && query.len() <= MAX_SEARCH_BYTES {
                self.search_opener = Some(if enter { Return::SearchBox } else { Return::SearchButton });
                if self.find.offered {
                    let query = query.to_owned();
                    self.find_messages(&query);
                } else {
                    self.actions.push(Action::Room(Command::Search { query: query.to_owned() }));
                }
            }
        }
    }

    /// How wide the title bar must be for the search boxes to stand in it, beside a good part of the person's address.
    fn title_bar_width(&self, ui: &Ui) -> f32 {
        let (gap, padding) = (ui.spacing().item_spacing.x, 2.0 * ui.spacing().button_padding.x);
        let texts =
            [self.title(), &unread_words(self.rooms.total_unread()), "Search rooms", "Search messages"].map(|text| text_width(ui, text) + gap);
        let (status, devices) = (self.status_button_text(), self.own_devices_button_text());
        let buttons = [Some("Search"), Some("Sign out"), status.as_deref(), devices];
        let buttons = buttons.into_iter().flatten().map(|text| text_width(ui, text) + padding + gap);
        let boxes = 2.0 * (SEARCH_WIDTH + gap) + 32.0;
        let logo = self.logo_width(ui.available_width());
        logo + texts.iter().sum::<f32>() + buttons.sum::<f32>() + boxes + text_width(ui, &self.email).min(ADDRESS_WIDTH)
    }

    fn chat_ui(&mut self, ui: &mut Ui) {
        if phone_layout(ui) {
            self.phone_chat_ui(ui);
            return;
        }
        self.chat_escape(ui);
        egui::Panel::top("crewcraft-title-bar").show(ui, |ui| {
            // Too narrow for one row, the search boxes have a row of their own.
            let one_row = ui.available_width() >= self.title_bar_width(ui);
            ui.horizontal(|ui| {
                self.logo_in_bar(ui);
                ui.strong(self.title().to_owned());
                if one_row {
                    ui.add_space(16.0);
                    self.search_boxes(ui, SEARCH_WIDTH);
                }
                let total = self.rooms.total_unread();
                if total > 0 {
                    ui.label(unread_words(total));
                }
                // The address and the server's name are cut short where they would cover something else; without place for a
                // good part of it, the server is not named. The keyboard stays on a button when what is beside it changes.
                let account = egui::UiBuilder::new().scope_id(egui::Id::unique("crewcraft-account")).layout(Layout::right_to_left(Align::Center));
                ui.scope_builder(account, |ui| {
                    if ui.button("Sign out").clicked() {
                        self.actions.push(Action::SignOut);
                    }
                    self.own_devices_button(ui, false);
                    self.status_button(ui, false);
                    ui.add(egui::Label::new(&self.email).truncate());
                    if !self.server.is_empty() && ui.available_width() >= text_width(ui, &self.server).min(SERVER_WIDTH) {
                        ui.add(egui::Label::new(RichText::new(&self.server).weak()).truncate());
                    }
                });
            });
            if !one_row {
                // Half of what the labels and the button leave.
                let width = ((ui.available_width() - 320.0) / 2.0).clamp(80.0, SEARCH_WIDTH);
                ui.horizontal_wrapped(|ui| self.search_boxes(ui, width));
            }
        });
        // The app bar: Chat, Calendar, Calls, Files and Saved; Teams and Apps join it as they ship, so the bar never offers
        // a button that does nothing.
        egui::Panel::left("crewcraft-app-bar").resizable(false).exact_size(100.0).show(ui, |ui| {
            ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(8.0);
                // Activity, Files and Saved take focus back when their pane closes from inside it (T407).
                let activity = self.activity_label();
                let activity = app_bar_button(ui, TOUCH_TARGET, self.activity_filter.is_some(), &activity);
                focus_if(&mut self.focus_to, Return::Activity, &activity);
                if activity.clicked() && self.activity_filter.is_none() {
                    self.open_activity(ActivityFilter::All);
                }
                let total = self.rooms.total_unread();
                let chat = if total > 0 { format!("Chat ({total})") } else { "Chat".to_owned() };
                let in_chat =
                    self.files_view.is_none() && !self.saved_view && self.activity_filter.is_none() && !self.calendar.open && !self.calls_page.open;
                if app_bar_button(ui, 40.0, in_chat, &chat).clicked() {
                    self.show_chat();
                }
                // The Calendar area (T370b): the week's meetings in my rooms. Closing it from inside brings focus back here.
                let calendar = app_bar_button(ui, 40.0, self.calendar.open, "Calendar");
                if std::mem::take(&mut self.calendar.focus_button) {
                    calendar.request_focus();
                }
                if calendar.clicked() && !self.calendar.open {
                    self.open_calendar();
                }
                if self.calls_page.offered {
                    let calls = app_bar_button(ui, 40.0, self.calls_page.open, "Calls");
                    focus_if(&mut self.focus_to, Return::Calls, &calls);
                    if calls.clicked() && !self.calls_page.open {
                        self.open_calls_page();
                    }
                }
                self.directory_button(ui);
                // The Files area (T331b): every file in my rooms.
                let files = app_bar_button(ui, 40.0, self.files_view.is_some(), "Files");
                focus_if(&mut self.focus_to, Return::Files, &files);
                if files.clicked() && self.files_view.is_none() {
                    self.open_files();
                }
                let saved = app_bar_button(ui, 40.0, self.saved_view, "Saved");
                focus_if(&mut self.focus_to, Return::Saved, &saved);
                if saved.clicked() && !self.saved_view {
                    self.open_saved();
                }
                self.reports_button(ui, false);
                self.quiet_button(ui, false);
                self.colors_button(ui, false);
                self.go_to_button(ui);
                self.feedback_button(ui, false);
                self.about_button(ui, false);
            })
        });
        if self.area_open() {
            self.go_to.beside = Some(ui.available_rect_before_wrap());
        }
        if self.activity_filter.is_some() {
            self.activity_ui(ui);
            return;
        }
        if self.calendar.open {
            self.calendar_ui(ui);
            return;
        }
        if self.saved_view {
            self.saved_ui(ui);
            return;
        }
        if self.files_view.is_some() && self.files_page.offered {
            self.files_page_ui(ui, false);
            return;
        }
        if self.files_view.is_some() {
            self.files_ui(ui);
            return;
        }
        if self.calls_page.open {
            self.calls_page_ui(ui);
            return;
        }
        egui::Panel::left("crewcraft-rooms").resizable(true).default_size(220.0).show(ui, |ui| {
            ui.add_space(4.0);
            ui.strong("Rooms");
            ui.add_space(4.0);
            self.new_room_button(ui, 28.0);
            self.direct_button(ui, 28.0);
            self.new_team_button(ui, 28.0);
            if let Some(room) = self.room_list_ui(ui, 28.0, false) {
                self.find.open = false;
                self.open_room(&room, true);
            }
        });
        if self.find.open {
            self.go_to.beside = Some(ui.available_rect_before_wrap());
            self.find_page_ui(ui, false);
            return;
        }
        if self.new_room.open {
            self.new_room_ui(ui);
            return;
        }
        if self.direct.open {
            self.direct_ui(ui);
            return;
        }
        let Some(room) = self.rooms.selected().map(str::to_owned) else {
            egui::CentralPanel::default_margins().show(ui, |ui| {
                ui.label(if self.rooms.rows().is_empty() { "You are not in any rooms yet." } else { "Choose a room to read." });
            });
            return;
        };
        if self.results.is_some() {
            self.results_ui(ui);
            return;
        }
        if self.forwarding(&room) {
            self.forward_ui(ui, &room);
            return;
        }
        if self.library_shows(&room) {
            self.library_ui(ui, &room, false);
            return;
        }
        if self.tab_notes_show(&room) {
            return self.tab_notes_ui(ui, &room);
        }
        self.tabs_focus(&room, true);
        egui::Panel::top("crewcraft-conversation-header").show(ui, |ui| {
            // Beside a call's state, or in a narrow pane, the room's name would have no place.
            let one_row = ui.available_width() >= PHONE_MAX_WIDTH * 0.75 && !self.open_calls.contains_key(&room);
            ui.horizontal(|ui| {
                direct::room_heading(ui, RichText::new(self.rooms.label(&room)).heading(), if one_row { 0.6 } else { 1.0 });
                if one_row {
                    self.call_controls(ui, &room);
                }
            });
            if !one_row {
                ui.horizontal(|ui| self.call_controls(ui, &room));
            }
            self.topic_line(ui, &room);
            self.status_line(ui, &room);
            self.pin_bar(ui, &room);
            self.tabs_in_header(ui, &room);
            ui.horizontal_wrapped(|ui| {
                self.room_parts(ui, &room);
                self.options_button(ui);
            });
            if self.room_options {
                self.read_controls(ui, &room);
                self.room_settings_controls(ui, &room, false);
                self.tabs_in_options(ui, &room, false);
            }
            self.gap_ui(ui, &room);
        });
        let place = ui.unique_id();
        egui::Panel::bottom("crewcraft-composer").show(ui, |ui| {
            reading::read_last(ui, place);
            self.composer_ui(ui, &room, false);
        });
        // Who is in the room shows beside the conversation, where a thread does (T319b); a thread opens beside it
        // (T340b).
        self.go_to.beside = if self.members.shows(&room) {
            let pane = egui::Panel::right("crewcraft-members").resizable(true).default_size(340.0).show(ui, |ui| {
                reading::read_last(ui, place);
                self.members_ui(ui, &room);
            });
            Some(pane.response.rect)
        } else if let Some(parent) = self.open_thread.as_ref().filter(|(thread_room, _)| *thread_room == room).map(|(_, parent)| *parent) {
            let pane = egui::Panel::right("crewcraft-thread").resizable(true).default_size(340.0).show(ui, |ui| {
                reading::read_last(ui, place);
                self.thread_ui(ui, &room, parent, false);
            });
            Some(pane.response.rect)
        } else {
            None
        };
        let view = self.view(&room);
        let place = self.place(&room);
        let mut focus_to = self.conversation_focus(ui, &place);
        // The conversation draws in a scope of its own id, so its controls keep their ids when the thread pane opens or
        // closes beside it: otherwise focus sent back to the thread's opener by Close thread would be lost a frame later.
        let feed = ui.scope_id().with("crewcraft-feed");
        let drawn = ui.scope_builder(egui::UiBuilder::new().scope_id(feed), |ui| {
            egui::CentralPanel::default_margins().show(ui, |ui| self.conversation_ui(ui, &room, &view, place, &mut focus_to)).inner
        });
        let Drawn { place, action, focus_found } = drawn.inner;
        self.focus_to = focus_to.or(self.focus_to.take());
        self.note_place(&room, &place);
        if matches!(action, Some(MessageAction::Select(_))) && self.selected_thread.take().is_some() {
            self.selected_message = None;
        }
        self.message_action(&room, action);
        if focus_found {
            self.focus_scrolled = true;
        }
        if self.takes_posts(&room) {
            self.take_dropped_files(ui, &room);
        }
    }

    /// How the window itself draws the conversation of `room`.
    fn view(&self, room: &str) -> View {
        View {
            window: 0,
            visit: self.room_visit,
            selected: self.chosen(false),
            confirming: self.confirm_delete,
            focus: self.focus.as_ref().filter(|(of, _)| of == room).map(|(_, cursor)| *cursor),
            focus_scrolled: self.focus_scrolled,
        }
    }

    /// The messages of `room`, in this window or in one of its own (T634).
    fn conversation_ui(&self, ui: &mut Ui, room: &str, view: &View, mut place: Place, focus_to: &mut Option<Return>) -> Drawn {
        let me = self.email.clone();
        let mut action = None;
        let files = self.message_files.get(room).cloned().unwrap_or_default();
        let previews = self.shown_previews();
        let moving = self.moving.playing(self.less_motion());
        let replies = self.reply_counts(room);
        let quotes = self.quotes.in_room(room);
        let origins = self.origins.get(room).cloned().unwrap_or_default();
        let marks = self.marks.messages.get(room).cloned().unwrap_or_default();
        let reactions = self.reactions.get(room).cloned().unwrap_or_default();
        let saved = self.saved_in(room);
        let times = self.sent_times.get(room).cloned().unwrap_or_default();
        let cards = self.link_cards.get(room).cloned().unwrap_or_default();
        let seen = self.seen_words(room);
        let polls = self.polls_in(room);
        let focus = view.focus;
        let mut focus_found = false;
        let read_only = self.archived.contains(room);
        let (starts, answers) = (self.takes_posts(room), self.takes_replies(room));
        let threads = self.threads.get(room).cloned().unwrap_or_default();
        let present = self.message_cursors(room);
        let call_lines = self.system_lines(room);
        let groups = self.mentions.mine.clone();
        let faces = self.faces.clone();
        let look = Bubbles {
            window: view.window,
            me: &me,
            faces: &faces,
            groups: &groups,
            colors: self.bubbles,
            selected: view.selected,
            confirming: view.confirming,
            files: &files,
            previews: &previews,
            moving: &moving,
            voice: self.voice.heard,
            replies: &replies,
            quotes: &quotes,
            can_quote: self.quotes.offered,
            can_report: self.reports.offered,
            marks: &marks,
            origins: &origins,
            can_forward: self.forward.offered,
            any_reaction: self.emojis.any_reaction,
            can_keep: self.library.offered,
            can_stick: self.stickers.offered,
            moderates: self.moderates.contains(room),
            barred: self.barred,
            versions: self.versions.offered,
            can_link: !self.server.is_empty(),
            reactions: &reactions,
            pinned: self.pins.get(room).map(|pin| pin.target),
            saved: &saved,
            read_only,
            starts,
            answers,
            clock: self.clock,
            times: &times,
            polls: &polls,
            cards: &cards,
            seen: &seen,
            thread: false,
            posts: self.teams.of(room).is_some(),
            reply: false,
            focus,
            scroll: !view.focus_scrolled,
        };
        let gaps = self.unloaded.get(room).cloned().unwrap_or_default();
        let latest = posts::latest(self.feeds.get(room).map(Vec::as_slice).unwrap_or_default(), &threads);
        let scrolled = ScrollArea::vertical()
            .id_salt(("conversation", view.visit))
            .animated(false)
            .stick_to_bottom(place.keep.is_none() && (focus.is_none() || view.focus_scrolled))
            .auto_shrink(false)
            .show(ui, |ui| {
                // Replies live in their thread, not in the conversation (T340b).
                let mut shown_lines = 0;
                place.top = ui.cursor().top();
                let mut gaps = gaps.iter().peekable();
                let mut previous_orphan = None;
                for row in self.feeds.get(room).map(Vec::as_slice).unwrap_or_default() {
                    if let FeedRow::Message { cursor, .. } = row {
                        while let Some(range) = gaps.next_if(|range| range.before <= *cursor) {
                            action = unloaded_ui(ui, *range, &mut place, focus_to).or(action.take());
                        }
                        shown_lines = call_lines_ui(ui, &call_lines, shown_lines, *cursor);
                    }
                    let parent = match row {
                        FeedRow::Message { cursor, .. } => threads.get(cursor).copied(),
                        _ => None,
                    };
                    if parent.is_some_and(|parent| present.contains(&parent)) {
                        if let FeedRow::Message { cursor, .. } = row {
                            place.pass(ui, *cursor, None);
                        }
                        continue;
                    }
                    action = orphan_thread_ui(ui, parent, &mut previous_orphan, focus_to).or(action.take());
                    if matches!(row, FeedRow::Message { cursor, .. } if Some(*cursor) == focus) {
                        focus_found = true;
                    }
                    let (start, did) = posts::row_ui(ui, row, parent.is_some(), &look, &latest, focus_to);
                    action = did.or(action.take());
                    if let FeedRow::Message { cursor, .. } = row {
                        place.pass(ui, *cursor, Some(start));
                    }
                }
                for range in gaps {
                    action = unloaded_ui(ui, *range, &mut place, focus_to).or(action.take());
                }
                call_lines_ui(ui, &call_lines, shown_lines, u64::MAX);
            });
        place.scrolled(&scrolled);
        Drawn { place, action, focus_found }
    }

    /// Files dropped onto the window are uploaded to the open room, to attach to the next post (T330e).
    fn take_dropped_files(&mut self, ui: &Ui, room: &str) {
        let dropped = ui.ctx().input(|input| input.raw.dropped_files.clone());
        // A file dropped on the web has only its name; the desktop app uploads from a real path.
        self.add_files(room, dropped.iter().map(|file| file.path().to_path_buf()).filter(|path| path.is_absolute()).collect());
    }

    /// The phone layout: one pane at a time, a bottom tab bar, and larger touch targets (T402).
    fn phone_chat_ui(&mut self, ui: &mut Ui) {
        ui.spacing_mut().interact_size.y = TOUCH_TARGET;
        self.phone_escape(ui);
        let in_conversation = self.activity_filter.is_none() && self.phone_pane == PhonePane::Conversation && self.rooms.selected().is_some();
        // The phone layout has no title-bar search to give focus back to, and the buttons of the areas are not on every
        // screen.
        let gone = match self.focus_to {
            Some(Return::SearchBox | Return::SearchButton) => true,
            Some(Return::Activity) => in_conversation,
            Some(Return::Files) if !self.files_page.offered => true,
            Some(Return::Saved | Return::Files | Return::Calls | Return::Find) => in_conversation || self.phone_pane == PhonePane::Account,
            _ => false,
        };
        if gone {
            self.focus_to = None;
        }
        self.search_opener = None;
        if !in_conversation {
            let place = ui.unique_id();
            egui::Panel::bottom("crewcraft-tabs").show(ui, |ui| {
                reading::read_last(ui, place);
                if ui.available_width() < TABS_WIDTH {
                    // So that no name of a tab is broken inside a word.
                    (ui.spacing_mut().item_spacing.x, ui.spacing_mut().button_padding.x) = (2.0, 1.0);
                }
                ui.columns(3, |columns| {
                    let total = self.rooms.total_unread();
                    let chats = if total > 0 { format!("Chats ({total})") } else { "Chats".to_owned() };
                    let size = [columns[0].available_width(), TOUCH_TARGET];
                    let activity = self.activity_label();
                    let activity = columns[0].add_sized(size, egui::Button::selectable(self.activity_filter.is_some(), activity));
                    focus_if(&mut self.focus_to, Return::Activity, &activity);
                    if activity.clicked() && self.activity_filter.is_none() {
                        self.open_activity(ActivityFilter::All);
                    }
                    if columns[1]
                        .add_sized(size, egui::Button::selectable(self.phone_pane == PhonePane::Chats && self.activity_filter.is_none(), chats))
                        .clicked()
                    {
                        self.close_activity();
                        self.phone_pane = PhonePane::Chats;
                        self.saved_view = false;
                        self.close_calendar();
                        self.put_forms_away();
                    }
                    if columns[2]
                        .add_sized(size, egui::Button::selectable(self.phone_pane == PhonePane::Account && self.activity_filter.is_none(), "Account"))
                        .clicked()
                    {
                        self.close_activity();
                        self.phone_pane = PhonePane::Account;
                        self.saved_view = false;
                        self.close_calendar();
                    }
                });
            });
        }
        if self.activity_filter.is_some() {
            self.activity_ui(ui);
            return;
        }
        if self.saved_view {
            self.saved_ui(ui);
            return;
        }
        if self.calendar.open {
            self.calendar_ui(ui);
            return;
        }
        if self.calls_page.open {
            self.calls_page_ui(ui);
            return;
        }
        if self.files_shown_on_phone() {
            self.files_page_ui(ui, true);
            return;
        }
        if self.find.open {
            self.find_page_ui(ui, true);
            return;
        }
        if (self.new_room.open || self.direct.open) && self.phone_pane == PhonePane::Chats {
            return if self.direct.open { self.direct_ui(ui) } else { self.new_room_ui(ui) };
        }
        match self.phone_pane {
            PhonePane::Conversation if in_conversation => {
                let room = self.rooms.selected().map(str::to_owned).unwrap_or_default();
                if self.forwarding(&room) {
                    return self.forward_ui(ui, &room);
                }
                if self.library_shows(&room) {
                    return self.library_ui(ui, &room, true);
                }
                if self.tab_notes_show(&room) {
                    return self.tab_notes_ui(ui, &room);
                }
                self.tabs_focus(&room, false);
                let height = ui.available_height();
                egui::Panel::top("crewcraft-conversation-bar").show(ui, |ui| {
                    let name = RichText::new(self.rooms.label(&room)).strong();
                    let mut beside = true;
                    ui.horizontal(|ui| {
                        if ui.add_sized([96.0, TOUCH_TARGET], egui::Button::new("< Chats")).clicked() {
                            self.phone_pane = PhonePane::Chats;
                            self.room_options = false;
                        }
                        let place = ui.available_width();
                        beside = place - OPTIONS_WIDTH >= NAME_WIDTH;
                        if beside {
                            direct::room_heading(ui, name.clone(), 1.0 - OPTIONS_WIDTH / place);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.options_button(ui));
                    });
                    if !beside {
                        direct::room_heading(ui, name, 1.0);
                    }
                    self.topic_line(ui, &room);
                    self.status_line(ui, &room);
                    // A call that is going on stays in sight; starting one is among the options.
                    if (self.room_options || self.open_calls.contains_key(&room)) && !self.archived.contains(&room) {
                        ui.horizontal(|ui| self.call_controls(ui, &room));
                    }
                    if self.room_options {
                        // They scroll where they would push the message box out of the window (T466).
                        let most = (height - ui.min_rect().height() - self.composer_height - MARGINS).max(TOUCH_TARGET);
                        // The bar shows that there are more.
                        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                        ScrollArea::vertical().id_salt("crewcraft-room-options").max_height(most).min_scrolled_height(most).show(ui, |ui| {
                            self.tabs_in_options(ui, &room, true);
                            self.read_controls(ui, &room);
                            self.room_settings_controls(ui, &room, true);
                        });
                    }
                    self.pin_bar(ui, &room);
                    self.gap_ui(ui, &room);
                });
                // On a phone who is in the room takes the conversation's place, without the composer (T319b).
                if self.members.shows(&room) {
                    egui::CentralPanel::default_margins().show(ui, |ui| self.members_ui(ui, &room));
                    return;
                }
                let place = ui.unique_id();
                let composer = egui::Panel::bottom("crewcraft-composer").show(ui, |ui| {
                    reading::read_last(ui, place);
                    self.composer_ui(ui, &room, true);
                });
                self.composer_height = composer.response.rect.height();
                // On a phone an open thread takes the conversation's place (T340b).
                if let Some(parent) = self.open_thread.as_ref().filter(|(thread_room, _)| *thread_room == room).map(|(_, parent)| *parent) {
                    egui::CentralPanel::default_margins().show(ui, |ui| self.thread_ui(ui, &room, parent, true));
                    return;
                }
                let view = self.view(&room);
                let place = self.place(&room);
                let mut focus_to = self.conversation_focus(ui, &place);
                let drawn = egui::CentralPanel::default_margins().show(ui, |ui| self.conversation_ui(ui, &room, &view, place, &mut focus_to));
                let Drawn { place, action, focus_found } = drawn.inner;
                self.focus_to = focus_to.or(self.focus_to.take());
                self.note_place(&room, &place);
                self.message_action(&room, action);
                if focus_found {
                    self.focus_scrolled = true;
                }
            }
            PhonePane::Account => {
                egui::CentralPanel::default_margins().show(ui, |ui| {
                    ui.heading("Account");
                    ui.label(format!("Signed in as {}", self.email));
                    if !self.server.is_empty() {
                        ui.label(format!("Server: {}", self.server));
                    }
                    ui.add_space(12.0);
                    self.status_button(ui, true);
                    self.reports_button(ui, true);
                    self.quiet_button(ui, true);
                    self.colors_button(ui, true);
                    self.own_devices_button(ui, true);
                    self.administration_button(ui);
                    self.server_rooms_button(ui);
                    self.server_look_button(ui);
                    self.server_rules_button(ui);
                    self.server_groups_button(ui);
                    self.feedback_button(ui, true);
                    self.about_button(ui, true);
                    if ui.add_sized([ui.available_width(), TOUCH_TARGET], egui::Button::new("Sign out")).clicked() {
                        self.actions.push(Action::SignOut);
                    }
                });
            }
            _ => {
                self.phone_pane = PhonePane::Chats;
                egui::CentralPanel::default_margins().show(ui, |ui| {
                    ui.heading("Your rooms");
                    // Side by side, so that they leave the rooms their place; five would not fit beside one another.
                    let mut areas = vec![("Saved", Some(Return::Saved)), ("Calendar", None)];
                    areas.extend(self.calls_page.offered.then_some(("Calls", Some(Return::Calls))));
                    areas.extend(self.directory.offered.then_some(("People", None)));
                    areas.extend(self.files_page.offered.then_some(("Files", Some(Return::Files))));
                    areas.extend(self.find.offered.then_some(("Search", Some(Return::Find))));
                    let in_a_row = if areas.len() > 4 { 3 } else { areas.len() };
                    let mut pressed = None;
                    for row in areas.chunks(in_a_row) {
                        ui.columns(in_a_row, |columns| {
                            for (column, (area, back)) in columns.iter_mut().zip(row) {
                                let button = column.add_sized([column.available_width(), TOUCH_TARGET], egui::Button::new(*area));
                                if let Some(back) = back {
                                    focus_if(&mut self.focus_to, *back, &button);
                                } else if *area == "Calendar" && std::mem::take(&mut self.calendar.focus_button) {
                                    button.request_focus();
                                }
                                if button.clicked() {
                                    pressed = Some((*area, button.id));
                                }
                            }
                        });
                    }
                    match pressed {
                        Some(("Saved", _)) => self.open_saved(),
                        Some(("Calendar", _)) => self.open_calendar(),
                        Some(("Calls", _)) => self.open_calls_page(),
                        Some(("People", button)) => self.open_directory(Some(button)),
                        Some(("Files", _)) => self.open_files(),
                        Some(("Search", _)) => self.open_find(),
                        _ => {}
                    }
                    self.new_room_button(ui, TOUCH_TARGET);
                    self.direct_button(ui, TOUCH_TARGET);
                    self.new_team_button(ui, TOUCH_TARGET);
                    if let Some(room) = self.room_list_ui(ui, TOUCH_TARGET, true) {
                        self.open_room(&room, true);
                        self.phone_pane = PhonePane::Conversation;
                    }
                });
            }
        }
    }

    /// What the last message search found, in the main pane (T320c). Opening a result opens its room and closes the
    /// results.
    fn results_ui(&mut self, ui: &mut Ui) {
        let Some((query, results)) = self.results.clone() else { return };
        let mut open = None;
        egui::Panel::top("crewcraft-results-header").show(ui, |ui| {
            ui.horizontal(|ui| {
                // What was searched for can be long: the button keeps its place.
                let share = 1.0 - 120.0 / ui.available_width();
                direct::room_heading(ui, RichText::new(format!("Messages matching \"{query}\"")).heading(), share);
                if ui.button("Close search").clicked() {
                    self.close_results();
                }
            });
        });
        egui::CentralPanel::default_margins().show(ui, |ui| {
            if results.is_empty() {
                ui.label("No messages match.");
            }
            ScrollArea::vertical().id_salt(("results", &query)).auto_shrink(false).show(ui, |ui| {
                for result in &results {
                    let who = if result.author.is_empty() { String::new() } else { format!("{} ", author_text(&result.author)) };
                    let text = format!("{who}in {}: {}", self.rooms.label(&result.room), result.snippet);
                    if ui.add(egui::Button::new(text).wrap()).clicked() {
                        open = Some((result.room.clone(), result.cursor));
                    }
                }
            });
        });
        // The room opens on the result's message (T321): a reply opens its thread, on its parent.
        if let Some((room, cursor)) = open {
            self.open_message(&room, cursor);
        }
    }

    /// Show the chat in place of the area or form that covers it. What was typed in a form stays.
    pub(crate) fn show_chat(&mut self) {
        self.close_activity();
        self.files_view = None;
        self.saved_view = false;
        self.close_calendar();
        self.put_forms_away();
    }

    /// Close the search results, with focus back on the search box or button that sent the search (T407).
    fn close_results(&mut self) {
        self.results = None;
        self.focus_to = self.search_opener.take();
    }

    /// Close the thread pane, with focus back on the control that opened it (T407). A thread opened from elsewhere
    /// (a search result, Activity, a saved message) gives focus to its message in the conversation.
    fn close_thread(&mut self) {
        self.cancel_opening();
        let Some((room, parent)) = self.open_thread.take() else { return };
        let shown = self.rooms.selected() == Some(room.as_str()) && self.message_cursors(&room).contains(&parent);
        self.focus_to = self.thread_opener.take().or(shown.then_some(Return::Message(parent)));
    }

    /// Esc in the wide chat window closes the innermost thing open, and focus goes back to the control that opened it
    /// (rule 1 of the Craft accessibility standard, T407): the Activity, Saved or Files pane, else the search results,
    /// else the Forward form (T440), else the choices of Importance (T441), else a message's Delete confirmation, else the
    /// Members pane (a question in it first, then a person's choices),
    /// else the composer's quote (T342b), else the thread pane. The Calendar and the attach path entry handle their
    /// own Esc, and an open drop-down list takes its own.
    fn chat_escape(&mut self, ui: &Ui) {
        if self.escape_is_ours(ui) && !self.close_mentions(ui.ctx()) {
            self.close_innermost();
        }
    }

    /// Esc in the phone layout does what Back does (T593), but it does not lead from a conversation to the room list: who
    /// writes on a keyboard presses it easily.
    fn phone_escape(&mut self, ui: &Ui) {
        if !self.escape_is_ours(ui) || self.close_mentions(ui.ctx()) {
            return;
        }
        if self.phone_area_open() {
            self.close_innermost();
        } else if self.phone_pane == PhonePane::Conversation && self.rooms.selected().is_some() {
            self.close_in_conversation();
        } else if self.phone_pane == PhonePane::Chats {
            self.close_form();
        }
    }

    /// Esc was pressed, and nothing over the chat or in it takes it.
    fn escape_is_ours(&self, ui: &Ui) -> bool {
        let taken = self.dialog_open() || self.go_to_open() || self.calendar.open || (self.attach_path.is_some() && self.attach_focused);
        !taken && ui.input(|input| input.key_pressed(Key::Escape)) && !egui::Popup::is_any_open(ui.ctx())
    }

    /// An area of the phone layout is open in place of the rooms or the conversation.
    fn phone_area_open(&self) -> bool {
        self.activity_filter.is_some() || self.saved_view || self.calls_page.open || self.find.open || self.files_shown_on_phone()
    }

    /// Close the innermost thing open in a phone's conversation, the options last. False if nothing was open.
    fn close_in_conversation(&mut self) -> bool {
        // What only a wide window shows stays as it is.
        let wide = (self.files_view.take(), self.results.take());
        let form = self.new_room.open || self.direct.open;
        let closed = !form && self.close_innermost();
        (self.files_view, self.results) = wide;
        if !closed && self.room_options {
            self.close_options();
            return true;
        }
        closed
    }

    /// Close the form for a direct message or a new room. False if neither is open.
    fn close_form(&mut self) -> bool {
        if self.direct.open {
            self.cancel_direct();
        } else if self.new_room.open {
            self.cancel_new_room();
        } else {
            return false;
        }
        true
    }

    /// Whether a dialog that takes its own Esc is open over the chat. The go-to box is not one of these.
    pub(crate) fn dialog_open(&self) -> bool {
        self.quiet.open
            || self.sound.open
            || self.share.open
            || self.sections.open
            || self.own_devices.open
            || self.status.open
            || self.absences.open
            || self.working.open
            || self.directory.open
            || self.colors.open
            || self.about.open
            || self.versions.open
            || self.reports.dialog_open()
            || self.feedback.open
            || self.administration.open
            || self.server_rooms.open
            || self.server_look.open
            || self.server_rules.open
            || self.server_groups.open
            || self.look_into.open
            || self.later.dialog_open()
            || self.polls.dialog_open()
            || self.stickers.dialog_open()
            || self.tabs.dialog_open()
            || self.emojis.dialog_open()
            || self.viewer.open()
            || self.ring_in.open
            || self.groups.open
            || self.opened_link.open()
    }

    /// Android's back button (T411): close the innermost thing open, as Esc does; else, in the phone layout, go back to
    /// the room list. False if there is nothing to go back from.
    fn go_back(&mut self, ui: &Ui) -> bool {
        // Neither a form nor the notice that the app must be updated (T413b) has anything to go back to but this dialog.
        if !self.about.open && (self.screen() != Screen::Chat || self.must_update()) {
            return false;
        }
        if egui::Popup::is_any_open(ui.ctx()) {
            egui::Popup::close_all(ui.ctx());
            return true;
        }
        if self.go_to_open() {
            self.close_go_to();
            return true;
        }
        if self.close_mentions(ui.ctx()) {
            return true;
        }
        if self.calendar.open || self.dialog_open() {
            // The Calendar and the dialogs take Esc themselves, later in this frame.
            let (key, modifiers) = (Key::Escape, egui::Modifiers::NONE);
            ui.input_mut(|input| input.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }));
            return true;
        }
        let phone = phone_layout(ui);
        let composing = !phone || self.phone_pane == PhonePane::Conversation;
        if composing && self.attach_focused && self.attach_path.take().is_some() {
            self.attach_focused = false;
            self.attach_focus = Some(false);
            return true;
        }
        if !phone || self.phone_area_open() {
            return self.close_innermost();
        }
        match self.phone_pane {
            PhonePane::Account => self.phone_pane = PhonePane::Chats,
            PhonePane::Conversation if self.rooms.selected().is_some() => {
                if !self.close_in_conversation() {
                    self.phone_pane = PhonePane::Chats;
                    self.focus_room = self.rooms.selected().map(str::to_owned);
                }
            }
            _ => return self.close_form(),
        }
        true
    }

    /// Close the innermost thing open in the chat and give focus back to what opened it. False if nothing was open.
    fn close_innermost(&mut self) -> bool {
        let selected = self.rooms.selected().map(str::to_owned);
        if self.activity_filter.is_some() {
            self.close_activity();
            self.focus_to = Some(Return::Activity);
        } else if self.saved_view {
            self.saved_view = false;
            self.focus_to = Some(Return::Saved);
        } else if self.files_view.is_some() {
            self.files_view = None;
            self.focus_to = Some(Return::Files);
        } else if self.calls_page.open {
            self.calls_page.open = false;
            self.focus_to = Some(Return::Calls);
        } else if self.find.open {
            self.close_find();
        } else if self.new_room.open {
            self.cancel_new_room();
        } else if self.direct.open {
            self.cancel_direct();
        } else if self.results.is_some() && selected.is_some() {
            self.close_results();
        } else if selected.as_ref().is_some_and(|room| self.forwarding(room)) {
            self.cancel_forward();
        } else if selected.as_ref().is_some_and(|room| self.library_shows(room)) {
            self.library_escape();
        } else if selected.as_ref().is_some_and(|room| self.tab_notes_show(room)) {
            self.tab_notes_escape();
        } else if selected.as_ref().is_some_and(|room| self.choosing_importance(room)) {
            self.close_importance();
        } else if selected.as_ref().is_some_and(|room| self.closing_poll(room)) {
            self.keep_poll();
        } else if let Some(cursor) = self.selected_message.filter(|_| self.confirm_delete) {
            self.confirm_delete = false;
            self.focus_to = Some(Return::Delete(cursor));
        } else if let Some(room) = selected.as_deref().filter(|room| self.escape_cancels_editing(room)) {
            self.cancel_editing(room);
        } else if selected.as_ref().is_some_and(|room| self.members.shows(room)) {
            self.members_escape();
        } else if let Some(room) = selected.as_deref().filter(|room| self.quoting(room).is_some()) {
            self.cancel_quote(room);
        } else if self.open_thread.as_ref().is_some_and(|(room, _)| Some(room) == selected.as_ref()) {
            if self.thread_edit.is_some() {
                self.end_thread_edit();
                self.focus_to = Some(Return::ThreadReply);
            } else {
                self.close_thread();
            }
        } else {
            return false;
        }
        true
    }

    fn open_message(&mut self, room: &str, cursor: u64) {
        self.close_activity();
        self.results = None;
        self.saved_view = false;
        // The message is what the person asked to see: who is in its room would cover it, or its thread.
        self.put_members_away();
        self.open_room(room, true);
        let parent = self.parent_of(room, cursor);
        self.open_thread = parent.map(|parent| (room.to_owned(), parent));
        self.thread_opener = None;
        self.focus = Some((room.to_owned(), parent.unwrap_or(cursor)));
        self.focus_scrolled = false;
        self.phone_pane = PhonePane::Conversation;
        self.go_to.in_composer = false;
        self.opening = Some((room.to_owned(), cursor, false));
        self.continue_opening(room);
    }

    /// Go on opening a message once its room is shown (T353): what is not loaded of it, or of the message it replies to, is
    /// asked for once; when both are there it opens.
    fn continue_opening(&mut self, room: &str) {
        let Some((_, cursor, asked)) =
            self.opening.clone().filter(|(of, ..)| of == room && self.feeds.contains_key(room) && !self.stale.contains(room))
        else {
            return;
        };
        let shown = self.message_cursors(room);
        if shown.contains(&cursor) && self.parent_of(room, cursor).is_none_or(|parent| shown.contains(&parent)) {
            self.finish_opening(room, cursor);
        } else if !asked {
            self.opening = Some((room.to_owned(), cursor, true));
            // A view from before a reconnect may have scrolled to it already.
            self.focus_scrolled = false;
            self.actions.push(Action::Room(Command::LoadAround { room: room.to_owned(), target: cursor }));
        }
    }

    /// Open the shown message at `cursor`: a reply opens its thread, on its parent when that is there.
    fn finish_opening(&mut self, room: &str, cursor: u64) {
        self.opening = None;
        let parent = self.parent_of(room, cursor);
        self.open_thread = parent.map(|parent| (room.to_owned(), parent));
        let on = parent.filter(|parent| self.message_cursors(room).contains(parent)).unwrap_or(cursor);
        if self.focus.as_ref().is_none_or(|(_, focus)| *focus != on) {
            self.focus = Some((room.to_owned(), on));
            self.focus_scrolled = false;
        }
        // Unless it had to be loaded and the person began to write meanwhile.
        if !self.go_to.in_composer {
            self.focus_to = Some(Return::Message(cursor));
        }
    }

    /// The answer to `LoadAround` (T353), for the message still being opened: `found` says whether the room has it, and is
    /// `None` when that could not be asked.
    fn loaded_around(&mut self, room: &str, target: u64, found: Option<bool>) {
        if self.opening.take_if(|(of, cursor, _)| of == room && *cursor == target).is_none() {
            return;
        }
        if self.message_cursors(room).contains(&target) {
            return self.finish_opening(room, target);
        }
        self.focus = None;
        if found == Some(false) {
            let beyond = self.gaps.get(room).is_some_and(|gap| gap.older) && self.unloaded.get(room).is_none_or(Vec::is_empty);
            let text = if beyond { "This server cannot load that message." } else { "That message is no longer in this room." };
            self.notice = Some(text.to_owned());
        }
    }

    /// The conversation of `room` may have changed above what is being read there: go back to it (T353).
    fn keep_reading(&mut self, room: &str) {
        if let Some(reading) = self.reading.take_if(|(of, _)| of == room) {
            self.keep_place = Some(reading);
        }
        self.chat_windows.keep_reading(room);
    }

    /// The person went on to something else, so the message still being opened is not shown when it comes (T353).
    fn cancel_opening(&mut self) {
        if self.opening.take().is_some() {
            self.focus = None;
        }
    }

    /// Nothing is being loaded or opened any more (T353).
    fn forget_loads(&mut self) {
        self.loading.clear();
        self.reading = None;
        self.keep_place = None;
        self.after_load = None;
        self.opening = None;
    }

    fn parent_of(&self, room: &str, cursor: u64) -> Option<u64> {
        self.threads.get(room).and_then(|threads| threads.get(&cursor)).copied()
    }

    /// More messages arrived, or did not (T353). The status line says how many there are. When the control was pressed
    /// from the keyboard, focus goes to the message next to it, since the control moves or goes; after a failure, back to
    /// the control.
    fn loaded_older(&mut self, room: &str, added: Option<usize>) {
        let Some((range, oldest, pressed)) = self.loading.remove(room) else { return };
        if self.rooms.selected() != Some(room) {
            return;
        }
        let Some(added) = added else {
            self.announcement = None;
            self.after_load = pressed.map(|control| (Return::Load(range, oldest), control));
            return;
        };
        self.announce(match added {
            0 => "There are no more messages here.".to_owned(),
            1 => "1 message loaded.".to_owned(),
            count => format!("{count} messages loaded."),
        });
        // Replies are read in their thread, so they are no place to continue reading the conversation.
        let shown = self.message_cursors(room);
        let in_feed = |cursor: &&u64| self.parent_of(room, **cursor).is_none_or(|parent| !shown.contains(&parent));
        let from = if oldest { range.after + 1 } else { range.before };
        let next = shown.range(from..).find(in_feed).or_else(|| shown.range(..from).rev().find(in_feed)).copied();
        self.after_load = pressed.zip(next).map(|(control, next)| (Return::Message(next), control));
    }

    /// Take the focus a finished load moves (T353), unless something else has or gets focus by now: the control that
    /// was pressed lost it while it was disabled.
    fn focus_after_load(&mut self, ui: &Ui) {
        if let Some((target, control)) = self.after_load.take()
            && self.focus_to.is_none()
            && ui.memory(|memory| memory.focused().is_none_or(|focused| focused == control))
        {
            self.focus_to = Some(target);
        }
    }

    /// What gets focus in the conversation about to be drawn (T353). It waits until what is being read is back in its
    /// place: a message that takes focus scrolls into view, and both would be applied to where it was before.
    fn conversation_focus(&mut self, ui: &Ui, place: &Place) -> Option<Return> {
        if place.keep.is_some() {
            if self.focus_to.is_some() || self.after_load.is_some() {
                ui.ctx().request_repaint();
            }
            return None;
        }
        self.focus_after_load(ui);
        self.focus_to.take()
    }

    /// What to keep in place while `room` is drawn (T353): nothing when a message just opened is about to be scrolled to.
    fn place(&mut self, room: &str) -> Place {
        let keep = self.keep_place.take_if(|(of, _)| of == room).map(|(_, spot)| spot);
        let opened = self.focus.as_ref().filter(|(of, _)| of == room && !self.focus_scrolled);
        let scrolls = opened.is_some_and(|(_, cursor)| self.message_cursors(room).contains(cursor));
        self.place_from(room, keep.filter(|_| !scrolls))
    }

    fn place_from(&self, room: &str, keep: Option<Spot>) -> Place {
        Place {
            keep,
            seen: None,
            last: None,
            beside: false,
            loading: self.loading.get(room).map(|(range, oldest, _)| (*range, *oldest)),
            at_control: false,
            top: 0.0,
            at_end: false,
        }
    }

    /// The conversation was drawn (T353): remember what is being read, and leave focus alone once the control that was
    /// pressed is out of view.
    fn note_place(&mut self, room: &str, place: &Place) {
        self.conversation_drawn = true;
        self.at_end = place.at_end;
        if let Some((range, _, control)) = self.loading.get_mut(room)
            && !place.at_control
            && self.unloaded.get(room).is_some_and(|ranges| ranges.contains(range))
        {
            *control = None;
        }
        self.reading = place.seen.map(|spot| (room.to_owned(), spot));
    }

    fn saved_in(&self, room: &str) -> std::collections::BTreeSet<u64> {
        self.saved_messages.iter().flatten().filter(|message| message.room == room).map(|message| message.cursor).collect()
    }

    fn message_cursors(&self, room: &str) -> std::collections::BTreeSet<u64> {
        self.feeds
            .get(room)
            .into_iter()
            .flatten()
            .filter_map(|row| match row {
                FeedRow::Message { cursor, .. } => Some(*cursor),
                FeedRow::Pending { .. } => None,
            })
            .collect()
    }

    fn gap_ui(&self, ui: &mut Ui, room: &str) {
        if let Some(gap) = self.gaps.get(room) {
            ui.label("Earlier event history could not be replayed.");
            if gap.recovered {
                ui.label("Showing recovered current messages.");
                ui.weak("Earlier call history is unavailable in this window.");
            } else {
                ui.label("Current-state recovery is incomplete; the previous view is shown.");
            }
            // Where they can be loaded, the conversation offers that itself (T353).
            if gap.older && self.unloaded.get(room).is_none_or(Vec::is_empty) {
                ui.label("Earlier current messages are not loaded in this window.");
            }
        }
    }

    fn open_files(&mut self) {
        self.close_activity();
        self.files_view = Some(None);
        self.saved_view = false;
        self.close_calendar();
        if self.files_page.offered {
            self.phone_pane = PhonePane::Chats;
            self.open_files_page();
        } else {
            self.actions.push(Action::Room(Command::ListFiles));
        }
    }

    /// The phone layout has the Files area only page after page: with an older server it stays as a wide window left it.
    fn files_shown_on_phone(&self) -> bool {
        self.files_view.is_some() && self.files_page.offered
    }

    fn open_saved(&mut self) {
        self.close_activity();
        self.files_view = None;
        self.close_calendar();
        self.saved_view = true;
        self.actions.push(Action::Room(Command::ListSaved));
    }

    fn activity_label(&self) -> String {
        if self.activity_unread == 0 { "Activity".to_owned() } else { format!("Activity ({})", self.activity_unread) }
    }

    fn open_activity(&mut self, filter: ActivityFilter) {
        self.calls_page.open = false;
        self.find.open = false;
        self.activity_filter = Some(filter);
        self.activity_snapshot = None;
        self.activity_failed = false;
        self.files_view = None;
        self.saved_view = false;
        self.close_calendar();
        self.phone_pane = PhonePane::Chats;
        self.actions.push(Action::Room(Command::ListActivity { filter }));
    }

    /// Close the Activity pane, the Calls page, the Files area and what a search found.
    fn close_activity(&mut self) {
        self.calls_page.open = false;
        self.find.open = false;
        self.files_view = None;
        if self.activity_filter.take().is_some() {
            self.activity_snapshot = None;
            self.activity_failed = false;
            self.actions.push(Action::Room(Command::ListActivity { filter: ActivityFilter::Badge }));
        }
    }

    /// Whether the Activity pane is open, and which authoritative selection it is displaying (T347).
    pub fn activity_filter(&self) -> Option<ActivityFilter> {
        self.activity_filter
    }

    fn activity_ui(&mut self, ui: &mut Ui) {
        let Some(filter) = self.activity_filter else { return };
        let mut selection = None;
        let mut mark = None;
        egui::Panel::top("crewcraft-activity-header").show(ui, |ui| {
            ui.heading("Activity");
            ui.horizontal_wrapped(|ui| {
                for (choice, label) in [
                    (ActivityFilter::All, "All activity"),
                    (ActivityFilter::Unread, "Unread"),
                    (ActivityFilter::Mentions, "Mentions"),
                    (ActivityFilter::Saved, "Saved activity"),
                ] {
                    let button = ui.add(egui::Button::selectable(filter == choice, label).min_size(egui::vec2(0.0, TOUCH_TARGET)));
                    focus_if(&mut self.focus_to, Return::Area, &button);
                    if button.clicked() && filter != choice {
                        selection = Some(choice);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Refresh activity").clicked() {
                    selection = Some(filter);
                }
                let captured = self.activity_snapshot.as_ref().map(|snapshot| snapshot.head);
                let seen = self.activity_counters.map_or(0, |(_, seen)| seen);
                let enabled = captured.is_some_and(|head| head > seen) && self.activity_marking.is_none();
                if ui.add_enabled(enabled, egui::Button::new("Mark seen")).clicked() {
                    mark = captured;
                }
                if self.activity_marking.is_some() {
                    ui.label("Waiting for confirmation...");
                }
            });
        });
        if let Some(filter) = selection {
            self.open_activity(filter);
        }
        if let Some(through) = mark {
            self.activity_marking = Some(through);
            // The button cannot be pressed twice.
            self.focus_to = Some(Return::Area);
            self.actions.push(Action::Room(Command::MarkActivitySeen { through }));
        }
        let mut destination = None;
        egui::CentralPanel::default_margins().show(ui, |ui| match &self.activity_snapshot {
            None => {
                ui.label(if self.activity_failed {
                    "Activity could not be loaded. Use Refresh activity to try again."
                } else {
                    "Loading activity..."
                });
            }
            Some(snapshot) => {
                if snapshot.items.is_empty() {
                    ui.label("No matching activity.");
                }
                if snapshot.more {
                    ui.weak("Showing the newest matching activity.");
                }
                let seen = self.activity_counters.map_or(snapshot.seen, |(_, seen)| seen);
                ScrollArea::vertical().id_salt("activity").auto_shrink(false).show(ui, |ui| {
                    for item in &snapshot.items {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            let kind = match &item.kind {
                                ActivityKind::Message { mentioned: true, replied: true } => "Mention and reply".to_owned(),
                                ActivityKind::Message { mentioned: true, .. } => "Mention".to_owned(),
                                ActivityKind::Message { .. } => "Reply to your message".to_owned(),
                                ActivityKind::Reaction { reaction } => {
                                    format!("Reaction: {}", emoji::shown(ui, reaction))
                                }
                                ActivityKind::MissedCall => "Missed call".to_owned(),
                                ActivityKind::Quote { mentioned: true } => "Mention and quote".to_owned(),
                                ActivityKind::Quote { .. } => "Quoted your message".to_owned(),
                            };
                            let kind = emoji::laid_out(ui, &kind, ui.visuals().strong_text_color());
                            ui.label(kind);
                            ui.label(format!("{} in {}", author_text(&item.actor), self.rooms.label(&item.room)));
                            ui.weak(shown_time(self.clock, item.at_ms));
                            if item.id > seen {
                                ui.label("New activity");
                            }
                            ui.label(if matches!(item.kind, ActivityKind::MissedCall) {
                                "You missed this call."
                            } else if item.snippet.is_empty() {
                                "Message with attachments"
                            } else {
                                &item.snippet
                            });
                            ui.horizontal_wrapped(|ui| {
                                if ui.add(egui::Button::new("Open room").min_size(egui::vec2(0.0, TOUCH_TARGET))).clicked() {
                                    destination = Some((item.clone(), false));
                                }
                                if item.parent.is_some() && ui.add(egui::Button::new("View thread").min_size(egui::vec2(0.0, TOUCH_TARGET))).clicked()
                                {
                                    destination = Some((item.clone(), true));
                                }
                            });
                        });
                    }
                });
            }
        });
        if let Some((item, thread)) = destination {
            self.open_activity_item(&item, thread);
        }
    }

    fn open_activity_item(&mut self, item: &ActivityItem, thread: bool) {
        self.close_activity();
        self.results = None;
        self.put_members_away();
        self.open_room(&item.room, true);
        self.opening = None;
        self.open_thread = if thread { item.parent.map(|parent| (item.room.clone(), parent)) } else { None };
        self.thread_opener = None;
        self.focus = None;
        self.phone_pane = PhonePane::Conversation;
        if thread && self.message_cursors(&item.room).contains(&item.target) {
            self.focus_to = Some(Return::Message(item.target));
        } else {
            self.back_to_box();
        }
    }

    /// Whether the person's Saved area is open (T343).
    pub fn saved_open(&self) -> bool {
        self.saved_view
    }

    pub fn selected_room(&self) -> Option<&str> {
        self.rooms.selected()
    }

    /// The room's own menu of personal settings (T346): each button says what it will do, so the state never rests on
    /// colour alone. The list changes when the server confirms, through `Update::RoomSettings`.
    fn room_settings_controls(&mut self, ui: &mut Ui, room: &str, parts: bool) {
        use crewcraft_client_core::room_view::RoomSetting;
        let settings = self.rooms.settings(room);
        // In a direct message everything is for the person, so there is no choice between everything and mentions.
        let choice = self.mentions_only_offered && !self.room_labels.contains_key(room);
        ui.horizontal_wrapped(|ui| {
            for (setting, on_label, off_label) in [
                (RoomSetting::Pinned, "Pin to top", "Unpin from top"),
                (RoomSetting::Muted, "Mute", "Unmute"),
                (RoomSetting::Hidden, "Hide from list", "Show in list"),
            ] {
                if choice && setting == RoomSetting::Muted {
                    continue;
                }
                let on = settings.get(setting);
                if ui.button(if on { off_label } else { on_label }).clicked() {
                    self.actions.push(Action::Room(Command::SetRoomSetting { room: room.to_owned(), setting, on: !on }));
                }
            }
            self.section_button(ui, room);
            if parts {
                self.room_parts(ui, room);
            }
        });
        if choice {
            self.notify_choice(ui, room, settings);
        }
        if let Some(days) = self.details.kept.get(room) {
            ui.add(egui::Label::new(server_keeping::room_words(*days)).wrap());
        }
    }

    /// What opens a part of the room: its people, the card of the one it is with, its library.
    fn room_parts(&mut self, ui: &mut Ui, room: &str) {
        self.members_button(ui, room);
        if let Some(person) = self.room_labels.get(room).filter(|label| self.directory.offered && label.contains('@'))
            && let Some((person, button)) = Self::card_button(ui, person)
        {
            self.open_card(&person, Some(button));
        }
        self.library_button(ui, room);
    }

    /// Shows and hides what else can be done with the room, which would take the conversation's space: on a phone all of it
    /// (T427), in a wide window what does not open a part of the room (T597).
    fn options_button(&mut self, ui: &mut Ui) {
        let button = ui.button("Options");
        ui.ctx().accesskit_node_builder(button.id, |node| node.set_expanded(self.room_options));
        if self.focus_to == Some(Return::Options) {
            self.focus_to = None;
            button.request_focus();
        }
        if button.clicked() {
            self.room_options = !self.room_options;
        }
    }

    fn close_options(&mut self) {
        self.room_options = false;
        self.focus_to = Some(Return::Options);
    }

    fn read_controls(&mut self, ui: &mut Ui, room: &str) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Mark as unread").clicked() {
                self.actions.push(Action::Room(Command::MarkUnread { room: room.to_owned(), target: 0 }));
            }
            if ui.button("Mark as read").clicked() {
                self.actions.push(Action::Room(Command::Read { room: room.to_owned() }));
            }
            if !self.server.is_empty() && ui.button("Copy link to room").clicked() {
                self.copy_place(ui.ctx(), room, None);
            }
            self.chat_window_button(ui, room);
        });
    }

    /// The pin's body comes from the current authoritative snapshot, including pins outside the loaded page (T343).
    fn pin_bar(&mut self, ui: &mut Ui, room: &str) {
        let Some(pin) = self.pins.get(room).cloned() else { return };
        let text = message_text(&pin.html);
        let preview: String = text.chars().take(160).collect();
        let mut open = false;
        let mut unpin = false;
        ui.horizontal_wrapped(|ui| {
            open = ui.add(egui::Button::new(format!("Pinned: {preview}")).wrap()).clicked();
            if self.takes_posts(room) {
                unpin = ui.add(small(ui, "Unpin")).clicked();
            }
        });
        if open {
            self.open_message(room, pin.target);
        }
        if unpin {
            self.actions.push(Action::Room(Command::Pin { room: room.to_owned(), target: pin.target, on: false }));
            // The bar goes away: to the message it was for, a reply's in its thread, if it is loaded.
            let shown = self.parent_of(room, pin.target).unwrap_or(pin.target);
            if self.message_cursors(room).contains(&shown) {
                self.focus_to = Some(Return::Message(shown));
            } else {
                self.back_to_box();
            }
        }
    }

    fn saved_ui(&mut self, ui: &mut Ui) {
        egui::Panel::top("crewcraft-saved-header").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Saved messages");
                let refresh = ui.button("Refresh saved messages");
                focus_if(&mut self.focus_to, Return::Area, &refresh);
                if refresh.clicked() {
                    self.actions.push(Action::Room(Command::ListSaved));
                }
                if ui.button("Close saved messages").clicked() {
                    self.saved_view = false;
                    self.focus_to = Some(Return::Saved);
                }
            });
        });
        let messages = self.saved_messages.clone();
        let mut open = None;
        let mut remove = None;
        egui::CentralPanel::default_margins().show(ui, |ui| match messages {
            None => {
                ui.label("Loading saved messages...");
            }
            Some(messages) if messages.is_empty() => {
                ui.label("No saved messages yet.");
            }
            Some(messages) => {
                let messages = &messages;
                ScrollArea::vertical().id_salt("saved").auto_shrink(false).show(ui, |ui| {
                    for (index, message) in messages.iter().enumerate() {
                        // Its own id: the keyboard stays in this row when one above it goes away.
                        let row = egui::UiBuilder::new().scope_id(egui::Id::unique(("crewcraft-saved", &message.room, message.cursor)));
                        ui.scope_builder(row, |ui| {
                            let room = format!("in {}", self.rooms.label(&message.room));
                            row_or_lines(ui, &format!("{} {room} Edited", message.author), |ui| {
                                self.faces.draw(ui, &message.author, &message.author, pictures::SMALL);
                                author_name_ui(ui, &message.author);
                                ui.weak(&room);
                                if message.edited {
                                    ui.weak("Edited");
                                }
                            });
                            ui.add(egui::Label::new(message_text(&message.html)).wrap());
                            ui.horizontal(|ui| {
                                // Which message, for who hears the button without its row.
                                let words = message_text(&message.html);
                                let words = words.lines().next().unwrap_or_default().chars().take(60).collect::<String>();
                                let named = |ui: &Ui, button: &egui::Response, text: &str| {
                                    let name = format!("{text}: {} {room}: {words}", author_text(&message.author));
                                    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(name));
                                };
                                let button = ui.button("Open message");
                                named(ui, &button, "Open message");
                                if button.clicked() {
                                    open = Some((message.room.clone(), message.cursor));
                                }
                                let button = ui.button("Remove from saved");
                                named(ui, &button, "Remove from saved");
                                focus_if(&mut self.focus_to, Return::Unsave(index), &button);
                                if button.gained_focus() {
                                    button.scroll_to_me(None);
                                }
                                if button.clicked() {
                                    remove = Some((message.room.clone(), message.cursor));
                                    // The row goes away once the server has done it: on to the one after it, or before it.
                                    let next = if index + 1 < messages.len() { Some(index + 1) } else { index.checked_sub(1) };
                                    self.focus_to = Some(next.map_or(Return::Area, Return::Unsave));
                                }
                            });
                            ui.separator();
                        });
                    }
                });
            }
        });
        if let Some((room, cursor)) = open {
            self.open_message(&room, cursor);
        }
        if let Some((room, target)) = remove {
            self.actions.push(Action::Room(Command::SaveMessage { room, target, on: false }));
        }
    }

    /// The message a search result opened, `(room, cursor)` (T321).
    pub fn focus(&self) -> Option<(&str, u64)> {
        self.focus.as_ref().map(|(room, cursor)| (room.as_str(), *cursor))
    }

    /// Ask for the previews of the open room's images, and turn decoded ones into textures (T333).
    fn prepare_previews(&mut self, ctx: &egui::Context) {
        let mut appeared = false;
        for (file, state) in self.previews.iter_mut() {
            if let Preview::Decoded(image) = state {
                appeared = true;
                let texture = ctx.load_texture(format!("preview-{}", file[0]), std::mem::take(image), egui::TextureOptions::LINEAR);
                *state = Preview::Shown(texture);
            }
        }
        let (less_motion, previews) = (self.less_motion(), &self.previews);
        self.moving.go_on(ctx, less_motion, self.viewer.file(), |file| match previews.get(file) {
            Some(Preview::Shown(texture)) => Some(texture.clone()),
            _ => None,
        });
        for room in self.rooms.selected().into_iter().chain(self.chat_windows.rooms()).map(str::to_owned).collect::<Vec<_>>() {
            self.prepare_previews_in(&room, appeared);
        }
    }

    fn prepare_previews_in(&mut self, room: &str, appeared: bool) {
        // An image that appears above what is being read, such as one in older messages, does not move it (T353).
        if appeared {
            self.keep_reading(room);
        }
        let wanted: Vec<FileChip> = self
            .message_files
            .get(room)
            .into_iter()
            .flat_map(|files| files.values().flatten())
            .filter(|chip| previewable(chip) && !self.previews.contains_key(&chip.file))
            .cloned()
            .collect();
        for chip in wanted {
            self.previews.insert(chip.file, Preview::Requested);
            self.actions.push(Action::Room(Command::Preview { file: chip.file, size: chip.size }));
        }
    }

    /// The previews ready to draw, by file id (T333).
    fn shown_previews(&self) -> HashMap<[u8; 16], egui::TextureHandle> {
        self.previews
            .iter()
            .filter_map(|(file, state)| match state {
                Preview::Shown(texture) => Some((*file, texture.clone())),
                _ => None,
            })
            .collect()
    }

    /// Whether the image `file` is shown as a preview (T333).
    pub fn previewed(&self, file: &[u8; 16]) -> bool {
        matches!(self.previews.get(file), Some(Preview::Shown(_)))
    }

    /// Whether the Files area is open (T331b).
    pub fn files_open(&self) -> bool {
        self.files_view.is_some()
    }

    /// The Files area (T331b): every file in my rooms, newest first, each with Save and the room it is in.
    fn files_ui(&mut self, ui: &mut Ui) {
        let mut save = None;
        let mut refresh = false;
        egui::Panel::top("crewcraft-files-header").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Files");
                let again = ui.button("Refresh files");
                focus_if(&mut self.focus_to, Return::Area, &again);
                if again.clicked() {
                    refresh = true;
                }
                // Storage use against the quota (T332b).
                if let Some((used, quota)) = self.storage {
                    ui.weak(format!("Storage: {} of {}", short_size(used), short_size(quota)));
                }
            });
        });
        let files = self.files_view.clone().flatten();
        egui::CentralPanel::default_margins().show(ui, |ui| match &files {
            None => {
                ui.label("Loading files...");
            }
            Some(files) if files.is_empty() => {
                ui.label("No files in your rooms yet.");
            }
            Some(files) => {
                ScrollArea::vertical().id_salt("files").auto_shrink(false).show(ui, |ui| {
                    for file in files {
                        let button = format!("Save {}", file.name);
                        let name = format!("{} ({})", file.name, short_size(file.size));
                        let room = format!("in {}", self.rooms.label(&file.room));
                        row_or_lines(ui, &format!("{button} {name} {room}"), |ui| {
                            if ui.small_button(button).clicked() {
                                save = Some(file.clone());
                            }
                            ui.label(name);
                            ui.weak(room);
                        });
                    }
                });
            }
        });
        if refresh {
            self.actions.push(Action::Room(Command::ListFiles));
        }
        if let Some(file) = save {
            self.actions.push(Action::Room(Command::Save { file: file.file, size: file.size, name: file.name, to: None }));
        }
    }

    /// The call this app is in, `(room, call)` (T360a2).
    pub fn in_call(&self) -> Option<(&str, u64)> {
        self.in_call.as_ref().map(|(room, call)| (room.as_str(), *call))
    }

    /// The room header's call controls (T360a2): Call and Video call when the room has no call; "Call in progress"
    /// with Join when it has one this app is not in; "In call" with Leave when it is. An archive room has none, nor has one
    /// where nobody could answer.
    fn call_controls(&mut self, ui: &mut Ui, room: &str) {
        if self.archived.contains(room) {
            return;
        }
        let mut begins = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match self.open_calls.get(room) {
            Some(open) if self.in_call.as_ref().is_some_and(|(r, c)| r == room && *c == open.call) => {
                if ui.button("Leave call").clicked() {
                    self.actions.push(Action::Room(Command::CallLeave { room: room.to_owned(), call: open.call }));
                }
                let count = open.participants.len() + self.call_guests.get(room).map_or(0, |guests| guests.len());
                ui.label(format!("In call ({count})"));
                // End-to-end encryption (T360d3): whose keys have arrived, of the others in the call.
                if let Some((_, from)) = self.call_security.as_ref().filter(|(c, _)| *c == open.call) {
                    let others = count.saturating_sub(1);
                    let text = RichText::new(format!("End-to-end encrypted: keys from {} of {others}", from.len().min(others)));
                    ui.add(egui::Label::new(text.weak()).truncate());
                }
            }
            Some(open) => {
                let (press, says) = self.way_into(open);
                if ui.button(press).clicked() {
                    self.actions.push(Action::Room(Command::CallJoin { room: room.to_owned(), call: open.call }));
                    begins = true;
                }
                let count = open.participants.len() + self.call_guests.get(room).map_or(0, |guests| guests.len());
                ui.add(egui::Label::new(format!("{says} ({count})")).truncate());
            }
            None if !self.may_call(room) => {}
            None => {
                if ui.button("Video call").clicked() {
                    self.video_call_started(room);
                    self.actions.push(Action::Room(Command::CallStart { room: room.to_owned(), video: true }));
                    begins = true;
                }
                if ui.button("Call").clicked() {
                    self.actions.push(Action::Room(Command::CallStart { room: room.to_owned(), video: false }));
                    begins = true;
                }
            }
        });
        // A phone needs the space that the room's options take (T466).
        if begins && self.room_options {
            self.close_options();
        }
    }

    /// The thread shown beside the conversation, `(room, parent)` (T340b).
    pub fn open_thread(&self) -> Option<(&str, u64)> {
        self.open_thread.as_ref().map(|(room, parent)| (room.as_str(), *parent))
    }

    /// The reply counts of `room`'s messages, by the parent's cursor.
    fn reply_counts(&self, room: &str) -> std::collections::BTreeMap<u64, usize> {
        let mut counts = std::collections::BTreeMap::new();
        for parent in self.threads.get(room).map(|threads| threads.values()).into_iter().flatten() {
            *counts.entry(*parent).or_insert(0) += 1;
        }
        counts
    }

    /// The thread of `parent` in `room`, beside the conversation (T340b): the message, its replies, and a composer.
    fn thread_ui(&mut self, ui: &mut Ui, room: &str, parent: u64, phone: bool) {
        let threads = self.threads.get(room).cloned().unwrap_or_default();
        let rows: Vec<FeedRow> = self
            .feeds
            .get(room)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|row| matches!(row, FeedRow::Message { cursor, .. } if *cursor == parent || threads.get(cursor) == Some(&parent)))
            .cloned()
            .collect();
        let close = ui.horizontal(|ui| {
            ui.strong("Thread");
            ui.button("Close thread")
        });
        let close = close.inner;
        if close.clicked() {
            self.close_thread();
        }
        if !rows.iter().any(|row| matches!(row, FeedRow::Message { cursor, .. } if *cursor == parent)) {
            ui.label("The original message is unavailable in this view.");
        }
        // A thread shows only loaded replies, and says so when there may be others (T353).
        if self.unloaded.get(room).is_some_and(|ranges| ranges.iter().any(|range| range.before > parent)) {
            ui.label("Some replies may not be loaded.");
        }
        let me = self.email.clone();
        let files = self.message_files.get(room).cloned().unwrap_or_default();
        let previews = self.shown_previews();
        let moving = self.moving.playing(self.less_motion());
        let replies = std::collections::BTreeMap::new();
        let quotes = self.quotes.in_room(room);
        let origins = self.origins.get(room).cloned().unwrap_or_default();
        let marks = self.marks.messages.get(room).cloned().unwrap_or_default();
        let reactions = self.reactions.get(room).cloned().unwrap_or_default();
        let saved = self.saved_in(room);
        let times = self.sent_times.get(room).cloned().unwrap_or_default();
        let cards = self.link_cards.get(room).cloned().unwrap_or_default();
        let seen = Default::default();
        let polls = self.polls_in(room).in_thread();
        let read_only = self.archived.contains(room);
        let (starts, answers) = (self.takes_posts(room), self.takes_replies(room));
        let groups = self.mentions.mine.clone();
        let faces = self.faces.clone();
        let look = Bubbles {
            window: 0,
            me: &me,
            faces: &faces,
            groups: &groups,
            colors: self.bubbles,
            selected: self.chosen(true),
            confirming: self.confirm_delete,
            files: &files,
            previews: &previews,
            moving: &moving,
            voice: self.voice.heard,
            replies: &replies,
            quotes: &quotes,
            can_quote: self.quotes.offered,
            can_report: self.reports.offered,
            marks: &marks,
            origins: &origins,
            can_forward: self.forward.offered,
            any_reaction: self.emojis.any_reaction,
            can_keep: self.library.offered,
            can_stick: self.stickers.offered,
            moderates: self.moderates.contains(room),
            barred: self.barred,
            versions: self.versions.offered,
            can_link: !self.server.is_empty(),
            reactions: &reactions,
            pinned: self.pins.get(room).map(|pin| pin.target),
            saved: &saved,
            read_only,
            starts,
            answers,
            clock: self.clock,
            times: &times,
            polls: &polls,
            cards: &cards,
            seen: &seen,
            thread: true,
            posts: self.teams.of(room).is_some(),
            reply: true,
            focus: None,
            scroll: false,
        };
        let mut action = None;
        // A button is under the box, and one is beside the line over it while a message gets other words.
        let buttons = if self.thread_edit.is_some() { 2.0 } else { 1.0 };
        let below = 72.0 + buttons * ui.spacing().interact_size.y + self.mentions.height(mentions::Field::Thread);
        ScrollArea::vertical().id_salt(("thread", room, parent)).max_height(ui.available_height() - below).auto_shrink(false).show(ui, |ui| {
            // The message is in the conversation too, and there it takes the returning focus unless it was chosen here.
            let mut elsewhere = None;
            let answer = matches!(&self.focus_to, Some(Return::Message(at)) if self.parent_of(room, *at) == Some(parent));
            let focus_to = if answer || self.selected_thread.is_some() { &mut self.focus_to } else { &mut elsewhere };
            for row in &rows {
                if look.posts {
                    posts::head_ui(ui, row, &look);
                } else {
                    author_ui(ui, row, &look);
                }
                action = bubble_ui(ui, row, &look, focus_to).or(action.take());
            }
        });
        self.thread_action(room, parent, action);
        let archived = self.archived.contains(room);
        // Other words for a reply they wrote before are still theirs to give (T521).
        if archived || (!self.takes_replies(room) && self.thread_edit.is_none()) {
            ui.weak(if archived { self.archive_words(room) } else { "Only admins can write in this room." });
            // There is no box, or it went with the end of an edit.
            if self.focus_to.take_if(|to| *to == Return::ThreadReply).is_some() {
                close.request_focus();
            }
            return;
        }
        let mut cancel = false;
        let editing = self.thread_edit.is_some();
        let label = if editing {
            ui.horizontal(|ui| {
                let label = ui.label("Editing your message");
                cancel = ui.button("Cancel editing").clicked();
                label
            })
            .inner
        } else {
            ui.label("Reply in thread")
        };
        let id = ui.make_persistent_id("crewcraft-thread-reply");
        self.cursor_to_end(ui.ctx(), mentions::Field::Thread, id);
        self.format_keys(ui, mentions::Field::Thread, id);
        self.mention_ui(ui, room, mentions::Field::Thread, id, phone);
        let edit = TextEdit::multiline(&mut self.thread_draft).id(id).desired_rows(2).desired_width(f32::INFINITY);
        let reply = ui.add(edit).labelled_by(label.id);
        focus_if(&mut self.focus_to, Return::ThreadReply, &reply);
        if cancel {
            self.end_thread_edit();
            self.focus_to = Some(Return::ThreadReply);
        } else if ui.button(if editing { "Save" } else { "Send reply" }).clicked() {
            let text = self.thread_draft.trim().to_owned();
            if text.chars().count() > crewcraft_ui_model::MAX_DRAFT_CHARS {
                self.notice = Some(format!("Messages can be up to {} characters.", crewcraft_ui_model::MAX_DRAFT_CHARS));
            } else if !text.is_empty() {
                self.thread_draft.clear();
                let room = room.to_owned();
                self.actions.push(Action::Room(match self.thread_edit.as_ref().map(|edit| edit.cursor) {
                    Some(target) => Command::Edit { room, target, text },
                    None => Command::Reply { room, parent, text },
                }));
                self.end_thread_edit();
            }
        }
    }

    /// The files waiting to be attached to the next post in `room` (T330e).
    pub fn pending_files(&self, room: &str) -> &[FileChip] {
        self.pending_files.get(room).map_or(&[], Vec::as_slice)
    }

    /// The last message search's query and how many messages it found, while the results are showing (T320c).
    pub fn search_results(&self) -> Option<(&str, usize)> {
        self.results.as_ref().map(|(query, results)| (query.as_str(), results.len()))
    }

    /// The server said whether the person may delete what others wrote in `room` (T477). A question about someone else's
    /// message that they may not delete any more is put away, and focus goes back to the message.
    fn moderates_told(&mut self, room: String, may: bool) {
        if may {
            self.moderates.insert(room);
        } else if self.moderates.remove(&room)
            && self.confirm_delete
            && self.rooms.selected() == Some(&*room)
            && let Some(cursor) = self.selected_message
            && self.feeds.get(&room).is_some_and(|rows| {
                rows.iter().any(|row| matches!(row, FeedRow::Message { cursor: at, .. } if *at == cursor) && side(row, &self.email) != Side::Mine)
            })
        {
            self.confirm_delete = false;
            self.focus_to = Some(Return::Message(cursor));
        }
    }

    /// Where focus goes when the message at `cursor` is deleted in the conversation: to the message before it, else the
    /// one after it, and with no other message to the box to write in. In a thread it goes to the thread's box.
    fn beside(&self, room: &str, cursor: u64) -> Return {
        let present = self.message_cursors(room);
        // Replies are read in their thread.
        let in_feed = |at: &&u64| self.parent_of(room, **at).is_none_or(|parent| !present.contains(&parent));
        let before = present.range(..cursor).rev().find(in_feed);
        before.or_else(|| present.range(cursor + 1..).find(in_feed)).map_or(Return::Composer, |at| Return::Message(*at))
    }

    /// The choice of the message at `cursor` ends with what was done to it, and its buttons go: the keyboard is on the
    /// message then (T595).
    fn done_with(&mut self, cursor: u64) {
        if self.selected_message.take() == Some(cursor) {
            self.focus_to = Some(Return::Message(cursor));
        }
    }

    /// The button that was pressed goes away, and the keyboard is in the box to write in (T595). On a phone that would
    /// bring its keyboard up.
    fn back_to_box(&mut self) {
        if !self.go_to.narrow {
            self.focus_to = Some(Return::Composer);
        }
    }

    /// Apply what the person did to a message (T316).
    fn message_action(&mut self, room: &str, action: Option<MessageAction>) {
        match action {
            None => {}
            Some(MessageAction::Select(cursor)) => {
                self.selected_message = (self.selected_message != Some(cursor)).then_some(cursor);
                self.confirm_delete = false;
            }
            Some(MessageAction::Report(cursor, button)) => self.open_report(room, cursor, button),
            Some(MessageAction::Versions(cursor, button)) => self.open_versions(room, cursor, button),
            Some(MessageAction::OpenLink(address)) => self.follow_link(address),
            Some(MessageAction::CopyLink(ctx, cursor)) => self.copy_place(&ctx, room, Some(cursor)),
            Some(MessageAction::Edit(cursor, text)) => {
                self.quotes.writing.remove(room);
                self.editing = Some((room.to_owned(), cursor));
                self.draft = text;
                self.write_after = Some(mentions::Field::Composer);
                self.selected_message = None;
                self.back_to_box();
            }
            // The confirmation opens with focus on its safe answer, Keep; Keep (or Esc) puts focus back on Delete (T407).
            Some(MessageAction::AskDelete) => {
                self.confirm_delete = true;
                self.focus_to = self.selected_message.map(Return::KeepMessage);
            }
            Some(MessageAction::Delete(cursor)) => {
                self.actions.push(Action::Room(Command::Delete { room: room.to_owned(), target: cursor }));
                self.focus_to = Some(self.beside(room, cursor));
                self.selected_message = None;
                self.confirm_delete = false;
            }
            Some(MessageAction::Keep) => {
                self.confirm_delete = false;
                self.focus_to = self.selected_message.map(Return::Delete);
            }
            Some(MessageAction::React(target, reaction, on)) => {
                self.done_with(target);
                self.actions.push(Action::Room(Command::React { room: room.to_owned(), target, reaction, on }));
            }
            Some(MessageAction::MoreReactions(target)) => self.emojis.open_for((room.to_owned(), target)),
            Some(MessageAction::Pin(target, on)) => {
                self.done_with(target);
                self.actions.push(Action::Room(Command::Pin { room: room.to_owned(), target, on }));
            }
            Some(MessageAction::SaveMessage(target, on)) => {
                self.done_with(target);
                self.actions.push(Action::Room(Command::SaveMessage { room: room.to_owned(), target, on }));
            }
            Some(MessageAction::MarkUnread(target)) => {
                self.actions.push(Action::Room(Command::MarkUnread { room: room.to_owned(), target }));
            }
            Some(MessageAction::OpenThread(parent, opener)) => {
                self.cancel_opening();
                // A thread and who is in the room share one place.
                self.put_members_away();
                self.open_thread = Some((room.to_owned(), parent));
                self.thread_opener = Some(opener);
                // The Reply button goes away with the choice, and the box for a reply is what it is pressed for.
                if self.selected_message.take().is_some() && !self.go_to.narrow {
                    self.focus_to = Some(Return::ThreadReply);
                }
            }
            Some(MessageAction::Quote(cursor)) => self.start_quote(room, cursor),
            Some(
                action @ (MessageAction::Vote(..)
                | MessageAction::PollNames(..)
                | MessageAction::AskClosePoll(_)
                | MessageAction::ClosePoll(_)
                | MessageAction::KeepPoll),
            ) => self.poll_action(room, action),
            Some(MessageAction::OpenQuoted(cursor)) => self.open_quoted(room, cursor),
            Some(MessageAction::Forward(cursor)) => self.start_forward(room, cursor),
            Some(MessageAction::MakeSticker(chip, cursor)) => self.name_sticker(chip, cursor),
            Some(MessageAction::KeepFile(chip, cursor)) => self.start_file(room, forward::What::Keep(chip, Some(cursor))),
            Some(MessageAction::Load(range, oldest, control)) => {
                self.loading.insert(room.to_owned(), (range, oldest, control));
                self.announce("Loading messages...".to_owned());
                self.actions.push(Action::Room(Command::LoadOlder { room: room.to_owned(), range, oldest }));
            }
            Some(MessageAction::Play(chip)) => self.play(&chip),
            Some(MessageAction::View(file)) => self.view_in(room, file),
            Some(MessageAction::Move(file)) => self.play_or_pause(file),
            Some(MessageAction::Save(chip)) => {
                self.actions.push(Action::Room(Command::Save { file: chip.file, size: chip.size, name: chip.name, to: None }));
            }
        }
    }

    /// A room's quiet lines between its messages, by cursor: its call history (T360a2) and the lines that link back to
    /// the archives it continues (T352).
    fn system_lines(&self, room: &str) -> std::collections::BTreeMap<u64, String> {
        let mut lines = self.call_lines.get(room).cloned().unwrap_or_default();
        if let Some(continued) = self.continued.get(room) {
            lines.extend(continued.iter().map(|(cursor, (_, text))| (*cursor, text.clone())));
        }
        lines
    }

    /// The unsent text of every room, for the app to keep (T435).
    pub fn unsent_rooms(&self) -> Vec<(&str, &str)> {
        self.composer.unsent()
    }

    /// How often unsent text changed since the person signed in; 0 when it did not (T435).
    pub fn unsent_changes(&self) -> u64 {
        self.composer.changes()
    }

    /// Whether something the person wrote or attached for `room` has not been sent (T434).
    fn has_unsent(&self, room: &str) -> bool {
        !self.composer.draft(room).trim().is_empty() || !self.pending_files(room).is_empty() || self.edits_back.contains_key(room)
    }

    /// Editing a message is over: the text box shows what was being written before it (T434).
    fn back_to_draft(&mut self, room: &str) {
        self.draft = self.composer.draft(room).to_owned();
    }

    fn cancel_editing(&mut self, room: &str) {
        self.editing = None;
        self.back_to_draft(room);
        self.back_to_box();
    }

    /// Whether Esc cancels the edit in `room`'s message box: beside a thread or the Members pane, only from the box.
    fn escape_cancels_editing(&self, room: &str) -> bool {
        let beside = self.members.shows(room) || self.open_thread.as_ref().is_some_and(|(of, _)| of == room);
        self.editing.as_ref().is_some_and(|(of, _)| of == room) && (self.go_to.in_composer || !beside)
    }

    fn composer_ui(&mut self, ui: &mut Ui, room: &str, phone: bool) {
        // An archive room takes no messages (T350d2); an imported one can be continued as an active conversation (T352).
        if self.archived.contains(room) {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.weak(self.archive_words(room));
                if !self.put_away(room) && ui.button("Continue this conversation").clicked() {
                    self.actions.push(Action::Room(Command::Continue { archive: room.to_owned() }));
                }
            });
            ui.add_space(6.0);
            return;
        }
        self.away_ui(ui, room);
        self.resting_ui(ui, room);
        self.writing_ui(ui, room);
        self.waiting_ui(ui);
        // A room that continues an archive links back to it (T352).
        let archives: std::collections::BTreeSet<String> =
            self.continued.get(room).map(|lines| lines.values().map(|(archive, _)| archive.clone()).collect()).unwrap_or_default();
        for archive in archives {
            if ui.button(format!("Open the archive {archive}")).clicked() {
                self.rooms.add(&archive);
                self.open_room(&archive, true);
            }
        }
        let editing = self.editing.as_ref().filter(|(edited_room, _)| edited_room == room).map(|(_, cursor)| *cursor);
        if let Some(words) = self.posting_words(room).filter(|_| editing.is_none()) {
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(words).weak()).wrap());
            ui.add_space(6.0);
            // Whatever would give the keyboard to the message box gives it to the room in the list.
            if self.focus_to.take_if(|to| *to == Return::Composer).is_some() && !phone {
                self.focus_room = Some(room.to_owned());
            }
            return;
        }
        if editing.is_some() {
            ui.horizontal(|ui| {
                ui.label("Editing your message");
                if ui.button("Cancel editing").clicked() {
                    self.cancel_editing(room);
                }
                self.format_bar.button_ui(ui);
                self.emojis.button_ui(ui, &mut self.focus_to);
            });
        }
        let editing = self.editing.as_ref().filter(|(edited_room, _)| edited_room == room).map(|(_, cursor)| *cursor);
        self.quoting_ui(ui, room);
        if editing.is_none() {
            self.importance_ui(ui, room);
        }
        // Files to attach to this post (T330e): each with a way to take it off again.
        let pending = self.pending_files(room).to_vec();
        if !pending.is_empty() {
            let (mut play, mut taken_off) = (None, false);
            ui.horizontal_wrapped(|ui| {
                for chip in &pending {
                    ui.label(chip.label());
                    if self.voice.heard.play_button(ui, chip) {
                        play = Some(chip);
                    }
                    if let Some(at) = self.voice.heard.at(chip) {
                        ui.label(at);
                    }
                    if ui.add(small(ui, format!("Remove {}", chip.name))).clicked()
                        && let Some(files) = self.pending_files.get_mut(room)
                    {
                        files.retain(|file| file.file != chip.file);
                        taken_off = true;
                    }
                }
            });
            if let Some(chip) = play {
                self.play(chip);
            }
            if taken_off {
                self.back_to_box();
            }
        }
        self.unanswered_ui(ui, room);
        self.recording_ui(ui, room);
        let something = !self.draft.trim().is_empty() || !pending.is_empty();
        let can_wait = self.sends_later() && something && self.phone_files.adding_to(room) == 0 && !self.voice.records_for(room);
        let mut record = false;
        let sends = self.may(Doing::SendFiles);
        if editing.is_none() && self.phone_files.offered && sends {
            let (marks, focus_to, format_bar) = (&mut self.marks, &mut self.focus_to, &mut self.format_bar);
            let (later, polls, stickers, voice) = (&mut self.later, &mut self.polls, &mut self.stickers, &self.voice);
            let emojis = &mut self.emojis;
            let asked = self.phone_files.ui(ui, room, pending.len(), |ui| {
                record = voice.button_ui(ui, focus_to);
                marks.button_ui(ui, room, focus_to);
                format_bar.button_ui(ui);
                emojis.button_ui(ui, focus_to);
                later.button_ui(ui, can_wait, focus_to);
                polls.button_ui(ui, focus_to);
                stickers.button_ui(ui, focus_to);
            });
            self.actions.extend(asked);
        } else if editing.is_none() {
            self.phone_files.adding_ui(ui, room);
            // The files above come and go; the keyboard stays on the button.
            record = new_room::part(ui, ("composer", "attach"), |ui| self.attach_ui(ui, room, pending.is_empty() && !phone, can_wait));
        }
        if record {
            self.record(room);
        }
        let id = ui.make_persistent_id("crewcraft-composer");
        self.take_pasted_pictures(ui, room, id, editing.is_none());
        self.format_ui(ui, id, phone);
        self.cursor_to_end(ui.ctx(), mentions::Field::Composer, id);
        self.format_keys(ui, mentions::Field::Composer, id);
        self.mention_ui(ui, room, mentions::Field::Composer, id, phone);
        // Files on their way belong to the message being written, so it waits for them (T429).
        let ready = editing.is_some() || (self.phone_files.adding_to(room) == 0 && !self.voice.records_for(room));
        ui.horizontal(|ui| {
            // A phone has no room for the label, and no Shift key to explain (T427).
            let label = (!phone).then(|| ui.label("Message").id);
            let enter = enter_sends(ui, id);
            // In a channel this box starts a post; a reply is written in the post's thread (T535).
            let what = if editing.is_none() && self.teams.of(room).is_some() { "Start a post" } else { "Write a message" };
            let edit = TextEdit::multiline(&mut self.draft)
                .id(id)
                .desired_rows(2)
                .hint_text(if phone { what.to_owned() } else { format!("{what} (Enter sends, Shift+Enter for a new line)") })
                .desired_width(ui.available_width() - 80.0);
            let mut composer = ui.add(edit);
            match label {
                Some(label) => composer = composer.labelled_by(label),
                None => {
                    ui.ctx().accesskit_node_builder(composer.id, |node| node.set_label("Message"));
                }
            }
            self.focus_composer(&composer);
            self.keep_selection(ui.ctx(), id);
            // The text of an edited message is not the room's draft, which waits until the edit is over (T434).
            if editing.is_none() {
                self.composer.set(room, &self.draft);
                if composer.changed() {
                    self.say_writing(ui, room);
                }
            }
            let send = if editing.is_some() { "Save" } else { "Send" };
            let pressed = ui.add_enabled(ready, egui::Button::new(send)).clicked();
            if pressed {
                // With nothing to send it takes no keys.
                self.back_to_box();
            }
            if pressed || (enter && ready) {
                self.send(room, editing);
            }
        });
    }

    /// Send what is written to `room`, or save it as the new text of the message at `editing`.
    fn send(&mut self, room: &str, editing: Option<u64>) {
        self.writing.sent();
        // A post with files may have no text (T330e).
        let files: Vec<[u8; 16]> = self.pending_files(room).iter().map(|chip| chip.file).collect();
        let submitted = match (editing, self.quoting(room)) {
            (None, _) if !files.is_empty() => {
                let text = self.composer.draft(room).trim().to_owned();
                if text.chars().count() > crewcraft_ui_model::MAX_DRAFT_CHARS {
                    Err(DraftError::TooLong)
                } else {
                    self.composer.set(room, "");
                    self.pending_files.remove(room);
                    let room = room.to_owned();
                    Ok(match self.quotes.writing.remove(&room) {
                        Some(quoted) => Command::Quote { room, quoted, text, files },
                        None => Command::PostFiles { room, text, files },
                    })
                }
            }
            (Some(cursor), _) => {
                let waiting = self.composer.draft(room).to_owned();
                self.composer.set(room, &self.draft);
                let submitted = self.composer.submit_edit(room, cursor);
                self.composer.set(room, &waiting);
                submitted
            }
            (None, Some(quoted)) => self.composer.submit_quote(room, quoted),
            (None, None) => self.composer.submit(room),
        };
        match submitted {
            Ok(command) => {
                self.notice = None;
                let command = if editing.is_none() {
                    self.quotes.writing.remove(room);
                    self.marked(room, command)
                } else {
                    self.editing = None;
                    command
                };
                // The box of this window shows another room, or a message being edited, when a chat window sent this.
                if self.box_shows_draft(room) {
                    self.back_to_draft(room);
                }
                self.actions.push(Action::Room(command));
            }
            Err(DraftError::Empty) => {}
            Err(DraftError::TooLong) => {
                self.notice = Some(format!("Messages can be up to {} characters.", crewcraft_ui_model::MAX_DRAFT_CHARS));
            }
        }
    }

    /// Whether `draft` is what is being written to `room`.
    fn box_shows_draft(&self, room: &str) -> bool {
        self.rooms.selected() == Some(room) && self.editing.is_none()
    }

    /// Attach a file without dragging: the Attach file button shows the computer's file chooser (`attach.rs`). Without one
    /// it opens a path entry in the composer, and Enter or Attach uploads the file through the same command a dropped file
    /// uses. Esc or Cancel closes it. Focus moves into the entry when it opens and back to the button when it closes, so
    /// the whole path works from the keyboard.
    ///
    /// Whether Record was pressed, which stands beside it.
    fn attach_ui(&mut self, ui: &mut Ui, room: &str, hint: bool, can_wait: bool) -> bool {
        let Some(mut typed) = self.attach_path.take() else {
            let mut record = false;
            let sends = self.may(Doing::SendFiles);
            let hint = hint && sends;
            let buttons = |ui: &mut Ui| {
                if sends {
                    let button = ui.button("Attach file");
                    if self.attach_focus == Some(false) {
                        button.request_focus();
                        self.attach_focus = None;
                    }
                    if button.clicked() {
                        self.attach_files(room);
                    }
                    record = self.voice.button_ui(ui, &mut self.focus_to);
                }
                self.marks.button_ui(ui, room, &mut self.focus_to);
                self.format_bar.button_ui(ui);
                self.emojis.button_ui(ui, &mut self.focus_to);
                self.later.button_ui(ui, can_wait, &mut self.focus_to);
                self.polls.button_ui(ui, &mut self.focus_to);
                self.stickers.button_ui(ui, &mut self.focus_to);
                if hint {
                    ui.add(egui::Label::new(RichText::new("Drop a file onto the window, or paste a picture, to attach it.").weak()).truncate());
                }
            };
            if hint {
                ui.horizontal(buttons);
            } else if ui.ctx().viewport_rect().height() < WIDE_MIN_HEIGHT {
                // One row that scrolls sideways: more of them would leave no place for the conversation.
                ScrollArea::horizontal().id_salt("composer-buttons").animated(false).show(ui, |ui| {
                    ui.horizontal(buttons);
                    show_new_focus(ui);
                });
            } else {
                ui.horizontal_wrapped(buttons);
            }
            return record;
        };
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            let label = ui.label("Path of the file to attach");
            let id = ui.make_persistent_id("crewcraft-attach-path");
            let entry = ui.add(one_line(&mut typed).id(id).desired_width(320.0)).labelled_by(label.id);
            self.attach_focused = entry.has_focus();
            if self.attach_focus == Some(true) {
                entry.request_focus();
                self.attach_focus = None;
            }
            let (enter, escape) = ui.input(|input| (input.key_pressed(Key::Enter), input.key_pressed(Key::Escape)));
            let attach = ui.button("Attach").clicked() || (entry.lost_focus() && enter);
            if ui.button("Cancel").clicked() || (entry.lost_focus() && escape) {
                close = true;
            } else if attach {
                match attach_path(&typed) {
                    Ok(path) => {
                        self.notice = None;
                        self.phone_files.adding(room.to_owned(), 1);
                        self.actions.push(Action::Room(Command::Attach { room: room.to_owned(), path }));
                        close = true;
                    }
                    Err(problem) => {
                        // Say what is wrong and leave the text there to fix, with focus back in it.
                        self.notice = Some(problem.to_owned());
                        self.attach_focus = Some(true);
                    }
                }
            }
        });
        if close {
            self.attach_focus = Some(false);
        } else {
            self.attach_path = Some(typed);
        }
        false
    }

    fn open_room(&mut self, room: &str, deliberate: bool) {
        // The person has moved on: the last announcement no longer describes what they are looking at.
        if deliberate {
            self.announcement = None;
            self.close_calendar();
            self.put_forms_away();
            self.put_saved_file_away();
        }
        if deliberate || !self.library_shows(room) {
            self.put_library_away();
        }
        if !self.tab_notes_show(room) {
            self.leave_tab_notes();
        }
        // Who is in another room is not what the person is looking at any more.
        if !self.members.shows(room) {
            self.put_members_away();
        }
        if let Some(command) = self.rooms.select(room) {
            // Controls waiting for focus belong to the room that was open.
            self.focus_to = None;
            self.thread_opener = None;
            self.focus = None;
            self.opening = None;
            self.reading = None;
            self.keep_place = None;
            // After a reconnect the same room is opened again, and is still being read.
            self.room_visit += u64::from(deliberate);
            self.selected_message = None;
            self.confirm_delete = false;
            self.room_options = false;
            self.editing = None;
            self.back_to_draft(room);
            self.edit_on(room);
            self.actions.push(Action::Room(if deliberate { Command::Read { room: room.to_owned() } } else { command }));
        } else if deliberate && self.rooms.selected() == Some(room) {
            self.actions.push(Action::Room(Command::Read { room: room.to_owned() }));
        }
    }
}

/// Whether Enter was pressed in the message box `id`. Enter sends, as in other chat apps; Shift+Enter starts a new line. The
/// key is taken before the text box sees it, so the draft never gets a stray newline. Ctrl+Enter (Cmd+Enter on macOS) also
/// sends.
fn enter_sends(ui: &Ui, id: egui::Id) -> bool {
    // `consume_key` compares modifiers loosely (it ignores Shift), so Shift is checked here first.
    ui.memory(|memory| memory.has_focus(id))
        && ui.input_mut(|input| {
            !input.modifiers.shift && (input.consume_key(Modifiers::NONE, Key::Enter) || input.consume_key(Modifiers::COMMAND, Key::Enter))
        })
}

/// The file a path typed into the composer's path entry names, or what is wrong with it. Surrounding space and
/// quotes (as a file manager's "copy as path" adds them) are dropped. It must be a full path, and not end in a folder
/// separator; whether the file exists and can be read is checked when it is uploaded, outside the window.
pub fn attach_path(typed: &str) -> Result<std::path::PathBuf, &'static str> {
    let trimmed = typed.trim();
    let unquoted = trimmed.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).unwrap_or(trimmed).trim();
    if unquoted.is_empty() {
        return Err("Type the path of the file to attach.");
    }
    if unquoted.ends_with(['/', '\\']) {
        return Err("That path ends in a folder separator. Type the path of a file.");
    }
    let path = std::path::PathBuf::from(unquoted);
    if !path.is_absolute() {
        return Err("Type the file's full path, starting from the drive or the top folder.");
    }
    Ok(path)
}

/// Which side of the feed a row is drawn on: the person's own messages on the right, everyone else's on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Mine,
    Theirs,
}

/// The side for a feed row, given the signed-in person's email. Pending rows are always the person's own. Authors are
/// compared ignoring case and surrounding space, as email addresses are.
pub fn side(row: &FeedRow, me: &str) -> Side {
    match row {
        FeedRow::Pending { .. } => Side::Mine,
        FeedRow::Message { author, .. } if !me.trim().is_empty() && author.trim().eq_ignore_ascii_case(me.trim()) => Side::Mine,
        FeedRow::Message { .. } => Side::Theirs,
    }
}

/// A room row's text: its label, its unread count, and which of the person's own settings are on (T346), so pinned,
/// muted and hidden read as words and never rest on colour alone, and "draft" when something `unsent` waits there (T434).
pub fn room_label(row: &crewcraft_ui_model::RoomRow, settings: crewcraft_client_core::room_view::RoomSettings, unsent: bool) -> String {
    let mut text = if row.unread > 0 { format!("{}  ({})", row.label, row.unread) } else { row.label.clone() };
    let marks: Vec<&str> = [
        (settings.pinned, "pinned"),
        (settings.muted, "muted"),
        (settings.mentions_only && !settings.muted, "mentions only"),
        (settings.hidden, "hidden"),
        (unsent, "draft"),
    ]
    .into_iter()
    .filter_map(|(on, mark)| on.then_some(mark))
    .collect();
    if !marks.is_empty() {
        text.push_str("  ");
        text.push_str(&marks.join(", "));
    }
    text
}

/// The rooms the list pane shows for the search box's text: those whose label contains it, ignoring case.
pub fn visible_rooms(rows: Vec<RoomRow>, filter: &str) -> Vec<RoomRow> {
    let needle = filter.trim().to_lowercase();
    if needle.is_empty() {
        return rows;
    }
    rows.into_iter().filter(|row| row.label.to_lowercase().contains(&needle)).collect()
}

/// A text label for a live message, including valid file-only messages (T343).
fn message_text(html: &str) -> String {
    or_attachments(&text::html_to_text(html)).to_owned()
}

/// What stands for a message whose words are `text`: one without words has files.
fn or_attachments(text: &str) -> &str {
    if text.trim().is_empty() { "Message with attachments" } else { text }
}

/// Where messages are not loaded (T353), the controls that load more of them. Above the oldest loaded message there is
/// one; between two loaded parts, one for each end, next to the messages it continues.
fn unloaded_ui(ui: &mut Ui, range: Unloaded, place: &mut Place, focus_to: &mut Option<Return>) -> Option<MessageAction> {
    let mut action = None;
    let mut load = |ui: &mut Ui, text: &str, oldest: bool| {
        let button = ui.add_enabled(place.loading.is_none(), egui::Button::new(text).min_size(egui::vec2(0.0, TOUCH_TARGET)));
        place.control(range, oldest, ui.is_rect_visible(button.rect));
        focus_if(focus_to, Return::Load(range, oldest), &button);
        if button.clicked() {
            action = Some(MessageAction::Load(range, oldest, button.has_focus().then_some(button.id)));
        }
        if button.gained_focus() {
            button.scroll_to_me(None);
        }
    };
    ui.push_id((range.after, range.before), |ui| {
        ui.vertical_centered(|ui| {
            if range.after == 0 {
                load(ui, "Load older messages", false);
            } else {
                load(ui, "Load the next messages", true);
                ui.weak("Some messages here are not loaded.");
                load(ui, "Load the previous messages", false);
            }
        });
    });
    action
}

/// Keep orphaned replies visible with their true parent and an ordinary accessible thread action (T345).
fn orphan_thread_ui(ui: &mut Ui, parent: Option<u64>, previous: &mut Option<u64>, focus_to: &mut Option<Return>) -> Option<MessageAction> {
    let show = parent.is_some() && parent != *previous;
    *previous = parent;
    if let Some(parent) = parent.filter(|_| show) {
        ui.label("Replies to an unavailable message");
        let view = ui.add(egui::Button::new("View thread").min_size(egui::vec2(0.0, TOUCH_TARGET)));
        focus_if(focus_to, Return::Orphan(parent), &view);
        if view.clicked() {
            return Some(MessageAction::OpenThread(parent, Return::Orphan(parent)));
        }
    }
    None
}

/// Who wrote the messages that follow, above the first of them; one's own have only the space.
fn author_ui(ui: &mut Ui, row: &FeedRow, look: &Bubbles<'_>) {
    if let FeedRow::Message { author, first_of_group: true, .. } = row {
        ui.add_space(6.0);
        if side(row, look.me) != Side::Mine {
            ui.horizontal(|ui| {
                look.faces.draw(ui, author, author, pictures::SMALL);
                author_name_ui(ui, author);
            });
        }
    }
}

/// Who wrote a message, as widgets in a row. A person is their address. A service account (task T620g) is its name
/// and the word Service, in words so that it does not depend on colour, and as text so that a screen reader says it.
/// Only an address that is exactly a service's counts (`service::name_of`): text that merely starts like one, which
/// an imported message may carry, is shown as it is.
fn author_name_ui(ui: &mut Ui, author: &str) {
    match crewcraft_proto::service::name_of(author) {
        Some(name) => {
            ui.strong(name);
            ui.weak("Service");
        }
        None => {
            ui.strong(author);
        }
    }
}

/// Who wrote or did something, inside a line of text: a service account's name says what it is (task T620g), under
/// the same rule as `author_name_ui`.
fn author_text(author: &str) -> Cow<'_, str> {
    match crewcraft_proto::service::name_of(author) {
        Some(name) => Cow::Owned(format!("{name} (service)")),
        None => Cow::Borrowed(author),
    }
}

/// One feed row as a bubble (T315): the person's own on the right, everyone else's on the left. Selected messages
/// offer personal bookmarks, room pins and the message's allowed editing/reply actions. The control `focus_to` names takes
/// keyboard focus when it is drawn (T407).
fn bubble_ui(ui: &mut Ui, row: &FeedRow, look: &Bubbles<'_>, focus_to: &mut Option<Return>) -> Option<MessageAction> {
    let FeedRow::Message { cursor, .. } = row else { return own_bubble_ui(ui, row, look, focus_to) };
    // Ids of its own, so that focus stays on a message when others above it come or go. It can be drawn in the conversation
    // and in its thread at once.
    let own = egui::Id::unique(("crewcraft-message", look.window, *cursor, look.thread));
    let action = ui.scope_builder(egui::UiBuilder::new().scope_id(own), |ui| own_bubble_ui(ui, row, look, focus_to)).inner;
    // The space under a message is in it already.
    ui.add_space(-ui.spacing().item_spacing.y);
    action
}

/// `bubble_ui` in a scope of the message's own.
fn own_bubble_ui(ui: &mut Ui, row: &FeedRow, look: &Bubbles<'_>, focus_to: &mut Option<Return>) -> Option<MessageAction> {
    let (me, colors, selected, confirming, files) = (look.me, look.colors, look.selected, look.confirming, look.files);
    let mine = side(row, me) == Side::Mine;
    // A channel has nobody's messages on the right.
    let right = mine && !look.posts;
    // Any message can be selected to reply to it; one's own also to edit or delete it (T340b).
    let message_cursor = match row {
        FeedRow::Message { cursor, .. } => Some(*cursor),
        _ => None,
    };
    // Personal bookmarks work in an archive too; room-changing actions remain read-only (T343).
    let selectable = message_cursor;
    let chips = match row {
        FeedRow::Message { cursor, .. } => files.get(cursor).cloned().unwrap_or_default(),
        FeedRow::Pending { .. } => Vec::new(),
    };
    let own_message = match row {
        FeedRow::Message { cursor, html, .. } if mine => Some((*cursor, text::source(html))),
        _ => None,
    };
    let mut action = None;
    let fill = match colors {
        Some(colors) => colors.pick(right, ui.visuals().dark_mode),
        None if right => ui.visuals().selection.bg_fill,
        None => ui.visuals().faint_bg_color,
    };
    let poll = message_cursor.and_then(|cursor| look.polls.at(cursor));
    let (words, pending, failed) = match row {
        FeedRow::Message { .. } if poll.is_some() => {
            (text::Formatted::plain(poll.map(|poll| poll.question.clone()).unwrap_or_default()), false, false)
        }
        FeedRow::Message { html, edited, .. } => {
            let mut words = std::sync::Arc::unwrap_or_clone(rich_text::words_of(ui, html));
            if words.text.is_empty() {
                words = text::Formatted::plain(message_text(html));
            }
            if *edited {
                words.remark("(edited)");
            }
            (words, false, false)
        }
        FeedRow::Pending { body, failed, .. } => {
            let text = format!("{body}  ({})", if *failed { "Not sent" } else { "Sending" });
            (text::Formatted::plain(text), true, *failed)
        }
    };
    let layout = if right { Layout::right_to_left(Align::Min) } else { Layout::left_to_right(Align::Min) };
    ui.with_layout(layout, |ui| {
        let margin = egui::Margin::symmetric(10, 6);
        // A post takes the whole width, less what is around its words.
        let max = if look.posts { ui.available_width() - margin.sum().x } else { ui.available_width() * 0.72 }.max(120.0);
        let radius = ui.visuals().window_corner_radius;
        let focused = matches!(row, FeedRow::Message { cursor, .. } if Some(*cursor) == look.focus);
        let stroke = if focused { egui::Stroke::new(2.0, ui.visuals().selection.stroke.color) } else { egui::Stroke::NONE };
        // The bubble around the words selects the message too: one that is only a link has no other words to click.
        let sense = if selectable.is_some() { egui::Sense::CLICK } else { egui::Sense::empty() };
        let bubble = ui.scope_builder(egui::UiBuilder::new().sense(sense), |ui| {
            let around = ui.response();
            let shown = egui::Frame::new().fill(fill).stroke(stroke).corner_radius(radius).inner_margin(margin).show(ui, |ui| {
                ui.set_max_width(max);
                // One above the other, from the side the bubble is on.
                ui.with_layout(Layout::top_down(if right { Align::Max } else { Align::Min }), |ui| {
                    // That it is important or urgent, above everything else (T441).
                    if let Some(importance) = message_cursor.and_then(|cursor| look.marks.get(&cursor)) {
                        importance::mark_ui(ui, *importance);
                    }
                    // The question of a poll is under the word for it (T488).
                    if poll.is_some() {
                        ui.label(RichText::new("Poll").small());
                    }
                    // What the message quotes, above its own words (T342b).
                    if let Some(block) = message_cursor.and_then(|cursor| look.quotes.get(&cursor)) {
                        action = quote::block_ui(ui, block);
                    }
                    // Who wrote a forwarded message, and when (T440).
                    if let Some(origin) = message_cursor.and_then(|cursor| look.origins.get(&cursor)) {
                        ui.label(RichText::new(forward::origin_line(look.clock, origin)).small().italics());
                    }
                    let named = if pending { Vec::new() } else { mentions::named(&words, me, look.groups) };
                    let (response, did) = if rich_text::is_plain(&words, &named) {
                        let rich = RichText::new(words.text);
                        let rich = if failed {
                            rich.color(ui.visuals().error_fg_color)
                        } else if pending {
                            rich.color(ui.visuals().weak_text_color())
                        } else {
                            rich
                        };
                        let label = egui::Label::new(rich).wrap();
                        let label = if selectable.is_some() { label.sense(egui::Sense::click()) } else { label };
                        let response = ui.add(label);
                        let did = (response.clicked() || response.secondary_clicked()).then_some(rich_text::Did::Clicked);
                        (response, did)
                    } else {
                        rich_text::words_ui(ui, &words, &named, fill)
                    };
                    if let Some(cursor) = selectable {
                        focus_if(focus_to, Return::Message(cursor), &response);
                        // A message focus moves to comes into view.
                        if response.gained_focus() {
                            response.scroll_to_me(None);
                        }
                    }
                    match (did, selectable) {
                        (Some(rich_text::Did::Opened(address)), _) => action = Some(MessageAction::OpenLink(address)),
                        (Some(rich_text::Did::Clicked), Some(cursor)) => action = Some(MessageAction::Select(cursor)),
                        _ => {}
                    }
                    if let Some(poll) = poll {
                        action = look.polls.ui(ui, poll.cursor, !look.read_only, focus_to).or(action.take());
                    } else if let Some(card) = message_cursor.and_then(|cursor| look.cards.get(&cursor))
                        && link_cards::card_ui(ui, card)
                    {
                        action = Some(MessageAction::OpenLink(card.address.clone()));
                    }
                });
            });
            (around, shown)
        });
        let (around, shown) = bubble.inner;
        if action.is_none()
            && let Some(cursor) = selectable
            && (around.clicked() || around.secondary_clicked())
        {
            action = Some(MessageAction::Select(cursor));
        }
        // A search result's message comes into view once (T321).
        if focused && look.scroll {
            shown.response.scroll_to_me(Some(Align::Center));
        }
    });
    // What stands under the bubble is on its side too. Buttons that do not fit go on in the next line: a row wider than
    // the pane would push all that follows out of view.
    // When the message was sent (T439); an imported one, first sent (T350d2).
    // Beside it, who has read up to there (T485).
    if let FeedRow::Message { cursor, .. } = row {
        let sent = look.times.get(cursor).filter(|_| !look.posts).map(|&sent_ms| shown_time(look.clock, sent_ms));
        let below: Vec<String> = sent.into_iter().chain(look.seen.get(cursor).cloned()).collect();
        if !below.is_empty() {
            let lines = Layout::top_down(if right { Align::Max } else { Align::Min });
            ui.with_layout(lines, |ui| ui.weak(below.join("  ")));
        }
    }
    // The message's files, each with Save (T330e); an image above its chip (T333), named by its file name so a screen
    // reader meets "photo.png, image" rather than an unnamed image.
    for chip in &chips {
        if let Some(texture) = look.previews.get(&chip.file) {
            let size = texture.resolution_vec2();
            let scale = (PREVIEW_WIDTH.min(ui.available_width()) / size.x).min(1.0);
            let image = ui.with_layout(layout, |ui| {
                let image = egui::Image::new((texture.id(), size * scale)).alt_text(chip.name.clone());
                // The View button below is for the keyboard.
                ui.add(if viewer::viewable(chip) { image.sense(Sense::CLICK) } else { image })
            });
            if image.inner.clicked() {
                action = Some(MessageAction::View(chip.file));
            }
            if look.moving.contains_key(&chip.file) && ui.is_rect_visible(image.inner.rect) {
                moving::drawn(ui, chip.file);
            }
        }
        // A long name stands under its button. What Play and the time take is counted before it plays, so nothing jumps then.
        let side_by_side = text_width(ui, &format!("Save {} {}", chip.name, chip.label()))
            + 40.0
            + look.voice.width(ui, chip)
            + moving::width(ui, look.moving, chip)
            + viewer::width(ui, chip)
            < ui.available_width();
        let file_row = |ui: &mut Ui| {
            // A file an import could not capture has no bytes to save (T350e).
            if chip.file == [0; 16] {
                ui.weak(format!("{} (not archived)", chip.name));
                return;
            }
            if look.voice.play_button(ui, chip) {
                action = Some(MessageAction::Play(chip.clone()));
            }
            if moving::button(ui, look.moving, chip) {
                action = Some(MessageAction::Move(chip.file));
            }
            if viewer::button(ui, focus_to, chip) {
                action = Some(MessageAction::View(chip.file));
            }
            if ui.add(small(ui, format!("Save {}", chip.name))).clicked() {
                action = Some(MessageAction::Save(chip.clone()));
            }
            ui.label(chip.label());
            if let Some(at) = look.voice.at(chip) {
                ui.label(at);
            }
        };
        if side_by_side {
            under(ui, layout, file_row);
        } else {
            ui.with_layout(Layout::top_down(if right { Align::Max } else { Align::Min }), file_row);
        }
    }
    // Who reacted with what, under the message (T341b): one chip per reaction, highlighted when it includes you; a
    // click adds yours or takes it back.
    if let FeedRow::Message { cursor, .. } = row
        && let Some(kinds) = look.reactions.get(cursor)
    {
        under(ui, layout, |ui| {
            for (reaction, people) in kinds {
                let yours = people.iter().any(|person| person == me);
                let chip = emoji::reaction_ui(ui, *reaction, Some(people.len()), yours);
                if chip.on_hover_text(format!("{}: {}", emoji::name_of(reaction), people.join(", "))).clicked() && !look.read_only {
                    action = Some(MessageAction::React(*cursor, *reaction, !yours));
                    // Without anybody's it goes away.
                    if yours && people.len() == 1 {
                        *focus_to = Some(Return::Message(*cursor));
                    }
                }
            }
        });
    }
    // The reactions to choose from, for a selected message (T341b).
    if let Some(cursor) = selectable.filter(|cursor| Some(*cursor) == selected && !look.read_only) {
        let yours = |reaction| emoji::reacts(look.reactions.get(&cursor), reaction, me);
        under(ui, layout, |ui| {
            for reaction in (1..=crewcraft_proto::push::REACTIONS.len() as u8).map(Reaction::Named) {
                if emoji::reaction_ui(ui, reaction, None, false).clicked() {
                    action = Some(MessageAction::React(cursor, reaction, !yours(reaction)));
                }
            }
            if look.any_reaction {
                let more = ui.add(small(ui, "More reactions"));
                focus_if(focus_to, Return::MoreReactions(cursor), &more);
                if more.clicked() {
                    action = Some(MessageAction::MoreReactions(cursor));
                }
            }
        });
    }
    if let Some(cursor) = selectable.filter(|cursor| Some(*cursor) == selected) {
        let saved = look.saved.contains(&cursor);
        under(ui, layout, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.add(small(ui, if saved { "Remove from saved" } else { "Save message" })).clicked() {
                    action = Some(MessageAction::SaveMessage(cursor, !saved));
                }
                if ui.button("Mark unread from here").clicked() {
                    action = Some(MessageAction::MarkUnread(cursor));
                }
                // From an archive too: it is the room it goes to that must take messages (T440).
                if look.can_forward && ui.button("Forward").clicked() {
                    action = Some(MessageAction::Forward(cursor));
                }
                for chip in chips.iter().filter(|chip| look.can_keep && chip.file != [0; 16]) {
                    if ui.add(small(ui, format!("Keep {} in a library", chip.name)).wrap()).clicked() {
                        action = Some(MessageAction::KeepFile(chip.clone(), cursor));
                    }
                }
                for chip in chips.iter().filter(|chip| look.can_stick && stickers::can_be(chip)) {
                    if ui.add(small(ui, format!("Make a sticker of {}", chip.name)).wrap()).clicked() {
                        action = Some(MessageAction::MakeSticker(chip.clone(), cursor));
                    }
                }
                // Its author may read what it said before, and whoever may delete it (T479).
                let edited = matches!(row, FeedRow::Message { edited: true, .. });
                if look.can_link && ui.button("Copy link").clicked() {
                    action = Some(MessageAction::CopyLink(ui.ctx().clone(), cursor));
                }
                if look.versions && edited && (mine || look.moderates) {
                    let button = ui.add(small(ui, "Earlier versions"));
                    if button.clicked() {
                        action = Some(MessageAction::Versions(cursor, button.id));
                    }
                }
                if look.starts {
                    let pinned = look.pinned == Some(cursor);
                    if ui.add(small(ui, if pinned { "Unpin message" } else { "Pin message" })).clicked() {
                        action = Some(MessageAction::Pin(cursor, !pinned));
                    }
                }
            });
        });
    }
    // The thread under a message that has replies (T340b).
    if let Some(cursor) = message_cursor
        && !look.posts
        && let Some(&count) = look.replies.get(&cursor)
    {
        under(ui, layout, |ui| {
            let text = if count == 1 { "1 reply".to_owned() } else { format!("{count} replies") };
            let replies = ui.add(small(ui, text));
            focus_if(focus_to, Return::Replies(cursor), &replies);
            if replies.clicked() {
                action = Some(MessageAction::OpenThread(cursor, Return::Replies(cursor)));
            }
        });
    }
    // Reply, for any selected message (T340b).
    if let Some(cursor) = selectable.filter(|cursor| Some(*cursor) == selected)
        && own_message.is_none()
        && !look.read_only
        && (look.can_answer() || look.can_report || look.moderates)
    {
        // Reply goes away with the selection, so focus comes back to the message itself when the thread closes.
        under(ui, layout, |ui| {
            if confirming && look.moderates {
                confirm_delete_ui(ui, cursor, "Delete this message for everyone?", focus_to, &mut action);
                return;
            }
            answer_ui(ui, cursor, look, &mut action);
            if look.can_report {
                let report = ui.button("Report");
                if report.clicked() {
                    action = Some(MessageAction::Report(cursor, report.id));
                }
            }
            // An admin or an owner may delete what others wrote (T477); only its author changes it.
            if look.moderates {
                let delete = ui.button("Delete");
                focus_if(focus_to, Return::Delete(cursor), &delete);
                if delete.clicked() {
                    action = Some(MessageAction::AskDelete);
                }
            }
        });
    }
    if let Some((cursor, text)) = own_message.filter(|(cursor, _)| Some(*cursor) == selected && !look.read_only) {
        under(ui, layout, |ui| {
            if confirming {
                confirm_delete_ui(ui, cursor, "Delete this message?", focus_to, &mut action);
            } else {
                if !look.barred.has(Doing::DeleteMessages) {
                    let delete = ui.button("Delete");
                    focus_if(focus_to, Return::Delete(cursor), &delete);
                    if delete.clicked() {
                        action = Some(MessageAction::AskDelete);
                    }
                }
                // A forwarded message says what someone else wrote (T440), and a poll what people chose from (T488).
                let changes = !look.barred.has(Doing::EditMessages) && !look.origins.contains_key(&cursor) && look.polls.at(cursor).is_none();
                if changes && ui.button("Edit").clicked() {
                    action = Some(MessageAction::Edit(cursor, text));
                }
                answer_ui(ui, cursor, look, &mut action);
            }
        });
    }
    ui.add_space(2.0);
    action
}

/// The buttons that answer the message at `cursor`: in its thread, or with a quote of it.
fn answer_ui(ui: &mut Ui, cursor: u64, look: &Bubbles<'_>, action: &mut Option<MessageAction>) {
    if look.can_reply() && ui.button("Reply").clicked() {
        *action = Some(MessageAction::OpenThread(cursor, Return::Message(cursor)));
    }
    if look.quotable() && ui.button("Quote").clicked() {
        *action = Some(MessageAction::Quote(cursor));
    }
}

/// A row of buttons under a message, on the side of `layout`: side by side in line, whatever their heights are.
fn under<R>(ui: &mut Ui, layout: Layout, add: impl FnOnce(&mut Ui) -> R) -> R {
    // As high as one button to begin with, or the row would be centered in all the room there is below.
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, layout.with_cross_align(Align::Center).with_main_wrap(true), add).inner
}

/// A box for one line. On a phone it is higher than its text, which stands in the middle.
fn one_line(text: &mut dyn egui::TextBuffer) -> TextEdit<'_> {
    TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER)
}

/// A button under a message: a small one, and on a phone one that a finger can hit.
fn small<'a>(ui: &Ui, text: impl Into<egui::WidgetText>) -> egui::Button<'a> {
    let button = egui::Button::new(text.into());
    if ui.spacing().interact_size.y < TOUCH_TARGET { button.small() } else { button }
}

/// The question before the message at `cursor` is deleted (T316), with focus on its safe answer (T407).
fn confirm_delete_ui(ui: &mut Ui, cursor: u64, question: &str, focus_to: &mut Option<Return>, action: &mut Option<MessageAction>) {
    let keep = ui.button("Keep");
    focus_if(focus_to, Return::KeepMessage(cursor), &keep);
    if keep.clicked() {
        *action = Some(MessageAction::Keep);
    }
    if ui.button("Delete").clicked() {
        *action = Some(MessageAction::Delete(cursor));
    }
    ui.label(question);
}

/// How many messages are unread, for the title bar; empty without any.
fn unread_words(total: u32) -> String {
    if total > 0 { format!("{total} unread") } else { String::new() }
}

/// How wide `text` is in one line, in the font of labels.
fn text_width(ui: &Ui, text: &str) -> f32 {
    egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x
}

/// What `add` draws, which is `text` in all: in one row where that fits, else one under the other.
fn row_or_lines(ui: &mut Ui, text: &str, add: impl FnOnce(&mut Ui)) {
    if text_width(ui, text) + 60.0 < ui.available_width() {
        ui.horizontal(add);
    } else {
        ui.vertical(add);
        ui.add_space(4.0);
    }
}

/// Draw the call history lines with cursors from `from` up to (not including) `upto`, centred and quiet, and return
/// `upto` (T360a2).
fn call_lines_ui(ui: &mut Ui, lines: &std::collections::BTreeMap<u64, String>, from: u64, upto: u64) -> u64 {
    for text in lines.range(from..upto).map(|(_, text)| text) {
        ui.vertical_centered(|ui| ui.weak(text));
    }
    upto
}

/// The widest a preview is drawn, in points (T333).
const PREVIEW_WIDTH: f32 = 320.0;

/// An image preview's state (T333).
enum Preview {
    Requested,
    Decoded(egui::ColorImage),
    Shown(egui::TextureHandle),
    Failed,
}

/// Whether a file is an image worth a preview (T333): a PNG, JPEG, GIF or WebP name, not over `MAX_PREVIEW_BYTES`, and
/// not a file an import could not capture.
pub fn previewable(chip: &FileChip) -> bool {
    is_picture(&chip.name) && chip.size > 0 && chip.size <= crewcraft_ui_model::MAX_PREVIEW_BYTES && chip.file != [0; 16]
}

/// Whether a file of this name is an image that can be shown.
fn is_picture(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|ext| name.ends_with(ext))
}

/// Decode an image for a preview (T333), within limits (8192 pixels a side, 256 MiB while decoding), scaled down to
/// `PREVIEW_WIDTH` pixels wide, and turned the way the camera noted (T430). `None` for anything that is not such an image.
pub fn decode_preview(bytes: &[u8]) -> Option<egui::ColorImage> {
    use image::metadata::Orientation;
    let (decoded, turn) = decode_image(bytes)?;
    // Scaled down first, so only the small picture is turned. A quarter turn makes its height the width.
    let on_its_side = matches!(turn, Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH);
    let (across, most) =
        if on_its_side { (decoded.height(), (u32::MAX, PREVIEW_WIDTH as u32)) } else { (decoded.width(), (PREVIEW_WIDTH as u32, u32::MAX)) };
    let mut small = if across > PREVIEW_WIDTH as u32 { decoded.thumbnail(most.0, most.1) } else { decoded };
    small.apply_orientation(turn);
    Some(drawable(small))
}

/// A frame of a moving picture, at the size of its preview (T640).
fn scaled_down(frame: image::DynamicImage) -> egui::ColorImage {
    let wide = frame.width() > PREVIEW_WIDTH as u32;
    drawable(if wide { frame.thumbnail(PREVIEW_WIDTH as u32, u32::MAX) } else { frame })
}

fn drawable(image: image::DynamicImage) -> egui::ColorImage {
    let rgba = image.into_rgba8();
    egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
}

/// An image within the limits of `decode_preview`, as it is stored, and how it is to be turned: a phone stores a photo as its
/// sensor saw it and writes down which way is up.
fn decode_image(bytes: &[u8]) -> Option<(image::DynamicImage, image::metadata::Orientation)> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    let turn = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    Some((image::DynamicImage::from_decoder(decoder).ok()?, turn))
}

/// A time as `2024-03-05 14:07 UTC` (T350d2), for a window without a clock.
pub fn utc_time(ms: u64) -> String {
    /// Days in 400 Gregorian years, after which the calendar repeats.
    const CYCLE_DAYS: u64 = 146_097;
    let seconds = ms / 1000;
    let (days, of_day) = (seconds / 86_400, seconds % 86_400);
    // chrono gives the date (Craft standard time.md). A time past chrono's range is first moved back by whole 400-year
    // cycles, which keeps the month and day, and the cycles go back on the year.
    let (cycles, rest) = (days / CYCLE_DAYS, days % CYCLE_DAYS);
    let Some(date) = i64::try_from(rest * 86_400).ok().and_then(|at| DateTime::from_timestamp(at, 0)) else { return String::new() };
    let year = u64::from(date.year().unsigned_abs()) + 400 * cycles;
    format!("{year:04}-{:02}-{:02} {:02}:{:02} UTC", date.month(), date.day(), of_day / 3600, of_day % 3600 / 60)
}

/// A label that is a polite live region: screen readers speak it when it appears and whenever its text changes, without
/// moving focus. `id` keeps it the same node from frame to frame.
fn live_label(ui: &mut Ui, id: &str, text: RichText) {
    ui.push_id(id, |ui| {
        let response = ui.label(text);
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_live(egui::accesskit::Live::Polite));
    });
}

/// Whether the chat screen is too small for the wide layout. The height is the screen's without what covers it: a keyboard that
/// comes up must not change the layout.
pub(crate) fn phone_layout(ui: &Ui) -> bool {
    ui.available_width() < PHONE_MAX_WIDTH || ui.ctx().viewport_rect().height() < WIDE_MIN_HEIGHT
}

/// Whether the screen has the phone layout, asked from within a form or a dialog, which is narrow on every screen.
fn phone_screen(ui: &Ui) -> bool {
    ui.ctx().content_rect().width() < PHONE_MAX_WIDTH || ui.ctx().viewport_rect().height() < WIDE_MIN_HEIGHT
}

/// In a dialog over a screen that has the phone layout: make what is tapped large enough (T591).
pub(crate) fn touch_sized(ui: &mut Ui) {
    if phone_screen(ui) {
        ui.spacing_mut().interact_size.y = TOUCH_TARGET;
    }
}

/// What is in a dialog, scrolling where the window is too low for it, to whatever gets the focus.
pub(crate) fn scrolled<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let most = (ui.ctx().content_rect().height() - DIALOG_MARGINS).max(TOUCH_TARGET);
    let area = ScrollArea::vertical().max_height(most).min_scrolled_height(most).auto_shrink([false, true]).animated(false);
    area.show(ui, |ui| {
        let shown = add_contents(ui);
        show_new_focus(ui);
        shown
    })
    .inner
}

/// Scroll the control that just got the focus into view. Only then: whoever scrolls on by hand is left alone. And not in the
/// frame of a click, in which egui takes the focus from a control it is asked about when the click was elsewhere, such as on
/// the button that opened a dialog.
fn show_new_focus(ui: &Ui) {
    let focused = ui.memory(|memory| memory.focused()).filter(|_| !ui.input(|input| input.pointer.any_click()));
    let focused = focused.and_then(|id| ui.ctx().read_response(id));
    if let Some(focused) = focused.filter(|focused| focused.gained_focus() && !ui.clip_rect().contains_rect(focused.rect)) {
        ui.scroll_to_rect(focused.rect, None);
    }
}

/// How high the list in a dialog may be whose other rows take `others`, with its buttons in one row. Where that leaves too
/// little, or the buttons need more rows, the list is as high as what is in it, and the dialog scrolls as a whole (`scrolled`).
pub(crate) fn list_height(ui: &Ui, others: f32) -> f32 {
    let window = ui.ctx().content_rect();
    let left = window.height() - others;
    if left < LIST_MIN_HEIGHT || window.width() < TABS_WIDTH && window.height() < WIDE_MIN_HEIGHT { f32::INFINITY } else { left }
}

/// Scroll what has the focus into view, before this frame is shown. egui asks for a phone's on-screen keyboard only
/// while the focused field is visible, so a field that the rising keyboard pushed out of view for one frame would send
/// the keyboard away, come back into view, and call it up again, for ever.
fn keep_focus_in_view(ui: &Ui) {
    let focused = ui.memory(|memory| memory.focused()).and_then(|id| ui.ctx().read_response(id));
    if let Some(focused) = focused.filter(|focused| !ui.clip_rect().contains_rect(focused.rect)) {
        ui.scroll_to_rect(focused.rect, None);
        ui.ctx().request_discard("the focused field moved out of view");
    }
}

/// A button of the app bar, as wide as the bar. In a short window the bar scrolls to the one that gets the focus.
pub(crate) fn app_bar_button(ui: &mut Ui, height: f32, selected: bool, text: &str) -> egui::Response {
    let button = ui.add_sized([ui.available_width(), height], egui::Button::selectable(selected, text));
    if button.gained_focus() {
        button.scroll_to_me(None);
    }
    button
}

/// Whether the back button was pressed. Holding it down counts once.
fn back_pressed(ui: &Ui) -> bool {
    ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::Key { key: Key::BrowserBack, pressed: true, repeat: false, .. })))
}

/// The heading of the joining, authenticator and sign-in screens: one polite live region they share, so moving to the
/// next screen changes its text and a screen reader says the new screen. Focus is not moved into a field to say it: on
/// a phone that would raise the on-screen keyboard unasked (T407).
fn screen_heading(ui: &mut Ui, text: &str) {
    live_label(ui, "crewcraft-screen-heading", RichText::new(text).heading());
}

/// A box of a form: as wide as the form, with its text in the middle where a phone makes it higher.
fn form_field(ui: &mut Ui, field: TextEdit<'_>) -> egui::Response {
    ui.add(field.desired_width(f32::INFINITY).align(egui::Align2::LEFT_CENTER))
}

/// A labelled one-line field whose text is zeroed when dropped. `hidden` draws it as a password field.
fn secret_field(ui: &mut Ui, label: &str, value: &mut Zeroizing<String>, hidden: bool) -> egui::Response {
    let label = ui.label(label);
    form_field(ui, one_line(&mut **value).password(hidden)).labelled_by(label.id)
}

/// Enter in one of a form's one-line fields submits the form when it is ready, as its button does. When it is not
/// ready, focus stays in that field to finish it: egui ends one-line input on Enter, which would leave focus nowhere.
fn entered(ui: &Ui, fields: &[egui::Response], ready: bool) -> bool {
    let Some(field) = fields.iter().find(|field| field.lost_focus()) else { return false };
    if !ui.input(|input| input.key_pressed(Key::Enter)) {
        return false;
    }
    if !ready {
        field.request_focus();
    }
    ready
}

/// Six to eight digits, the shape of an authenticator code.
fn is_code(code: &str) -> bool {
    let code = code.trim();
    (6..=8).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::utc_time;

    #[test]
    fn utc_times_past_one_400_year_cycle_keep_the_calendar() {
        // 2400-02-29 12:34 UTC: past 2370, so the date comes back from one 400-year cycle, on a century leap day.
        assert_eq!(utc_time(13_574_608_440_000), "2400-02-29 12:34 UTC");
        // Far past chrono's range: a date, not a panic.
        assert!(utc_time(u64::MAX).ends_with(" UTC"));
    }
}
