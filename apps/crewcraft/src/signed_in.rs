//! A signed-in chat connection, and the credentials that open one.
//!
//! Owns: `Credentials` (email, password and a current TOTP code, checked for shape and never printed),
//! `SignedInSession` (post, edit, delete, sync and the room list over one connection) and the sign-in step itself. Called by the lab
//! endpoint (`lab_client`), the server endpoint (`server_endpoint`) and the connection worker (`worker`). Calls
//! `chat_session` for the protocol.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use crewcraft_client_core::invitation::link::JoinLink;
use crewcraft_client_core::notify::Settings;
use crewcraft_client_core::room_view::{GuestLobbyState, Importance, Shown, Unloaded};
use crewcraft_client_core::sections::{self, Edit, Section};
use crewcraft_proto::administration::AdminAct;
use crewcraft_proto::answers::{AnswerAct, Answered};
use crewcraft_proto::call_acts::{CallAct, CallNow};
use crewcraft_proto::call_history::PastCall;
use crewcraft_proto::call_report::CallReport;
use crewcraft_proto::call_roles::MeetingRoles;
use crewcraft_proto::devices::{EndDevice, OwnDevice};
use crewcraft_proto::directory::{DirectoryAnswer, DirectoryAsk};
use crewcraft_proto::feedback::{self, Feedback};
use crewcraft_proto::find::{Ask, Found};
use crewcraft_proto::free_times::{Everybody, TimesAsk};
use crewcraft_proto::guest::{GuestCode, GuestDecision, GuestLobby, GuestMeetingChange, GuestReply};
use crewcraft_proto::handshake::Hello;
use crewcraft_proto::later::{Act, Draft, Repeat, Waiting};
use crewcraft_proto::library::{Change, Find, FoundDocument, Page, Place, Version, Where};
use crewcraft_proto::library_shares::{Link, MAX_DAYS, Shared};
use crewcraft_proto::link_previews::Looked;
use crewcraft_proto::meeting_notes::Notes;
use crewcraft_proto::members::{MemberChange, MemberRole, Members};
use crewcraft_proto::message::MAX_NAME;
use crewcraft_proto::new_room::{FoundPeople, MAX_ROOM_NAME, MAX_ROOM_PEOPLE};
use crewcraft_proto::people_groups::Group;
use crewcraft_proto::pictures::{PictureAnswer, PictureAsk};
use crewcraft_proto::polls::{Answer, NewPoll};
use crewcraft_proto::presence::{Absence, Choice, Presence};
use crewcraft_proto::push::AttachedFile;
use crewcraft_proto::reaction::Reaction;
use crewcraft_proto::receipts::Receipts;
use crewcraft_proto::reports::{Handle, MAX_REASON, Reports};
use crewcraft_proto::request::{
    FEATURE_ACTIVITY, FEATURE_ARCHIVE, FEATURE_CALLS, FEATURE_CONTINUE, FEATURE_FILE_LIST, FEATURE_FILES, FEATURE_GAP_REPLAY, FEATURE_LIST_ROOMS,
    FEATURE_PINS_SAVED, FEATURE_REACTIONS, FEATURE_READ_STATE, FEATURE_SEARCH, FEATURE_THREADS, MAX_CHUNK, Request, SavedMessage, SearchHit,
    WindowFrom,
};
use crewcraft_proto::rules::Barred;
use crewcraft_proto::series::{Occurrence, SeriesAct};
use crewcraft_proto::server_look::{LookHash, ServerLook};
use crewcraft_proto::signin::{CODE_LEN, MAX_EMAIL_BYTES, MAX_PASSWORD_BYTES, SignIn, TOKEN_LEN};
use crewcraft_proto::stickers::Sticker;
use crewcraft_proto::tabs::{TabAsk, Tabs};
use crewcraft_proto::venues::{VenueAnswer, VenueAsk};
use crewcraft_proto::versions::EarlierVersion;
use crewcraft_proto::work_hours::{AllHours, Hours};
use crewcraft_ui_model::administration::Administered;
use zeroize::Zeroizing;

use crate::chat_session::{ChatError, ChatSession, Negotiation};
use crate::connect::Transport;
use crate::lab_client::LabError;
use crate::server_endpoint::ServerEndpoint;
use crate::transfers::{Download, Save, Upload};

const OPERATION_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the app waits for one frame, unless an operation needs longer: then the connection counts as lost.
const FRAME_TIMEOUT: Duration = OPERATION_TIMEOUT;
/// The server checks a password slowly on purpose, and asks the organization's sign-in service, which may be slow too.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(30);
/// A part of a file is one frame of up to `MAX_CHUNK` bytes. This lets it through a connection of 70 kbit/s.
const FILE_PART_TIMEOUT: Duration = Duration::from_secs(30);
/// A room that has been busy comes in many frames. As long as they keep coming, the app goes on.
const SYNC_TIMEOUT: Duration = Duration::from_secs(120);
/// Feedback is answered once another service has taken it, for which the server waits longer.
const FEEDBACK_TIMEOUT: Duration = Duration::from_secs(40);
/// The server does not take a text or a time (`crewcraft_server_core::dispatch::E_BAD_TEXT`).
pub(crate) const E_BAD_TEXT: u16 = 4;
/// The server has a newer version of what was to be changed (`crewcraft_server_core::dispatch::E_CONFLICT`).
pub(crate) const E_CONFLICT: u16 = 13;
/// The person has no such device, or may not end this one (`crewcraft_server_core::dispatch`, task T469).
pub(crate) const E_NO_SUCH_DEVICE: u16 = 28;
pub(crate) const E_NOT_ALLOWED: u16 = 3;
/// What stands in the way of an invitation for another device (`crewcraft_server_core::dispatch`, task T630).
pub(crate) const E_RATE_LIMITED: u16 = 2;
pub(crate) const E_OVER_QUOTA: u16 = 12;
pub(crate) const E_CODE_NEEDED: u16 = 35;
pub(crate) const E_CODE_WRONG: u16 = 36;

type SetDeadline = fn(&mut Transport, Instant);

/// A file just uploaded (task T330e).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uploaded {
    pub file: [u8; 16],
    pub name: String,
    pub size: u64,
}

/// Why a file could not be uploaded or downloaded (task T330e): this computer's file, or the server.
#[derive(Debug)]
pub enum FileOpError {
    Local(io::ErrorKind),
    Lab(LabError),
}

fn refused(error: ChatError) -> FileOpError {
    FileOpError::Lab(LabError::Chat(error))
}

/// The person's email, password and a current authenticator code, for exactly one sign-in. The password and code are
/// wiped from memory when this is dropped, and `Debug` prints none of the fields.
pub struct Credentials {
    email: String,
    password: Zeroizing<String>,
    code: Zeroizing<String>,
}

impl Credentials {
    /// `None` unless the email is 1 to 320 bytes, the password 1 to 1024 bytes, neither holds a control character,
    /// and the code is exactly six ASCII digits.
    pub fn new(email: &str, password: &str, code: &str) -> Option<Self> {
        let text_ok = |text: &str, max: usize| !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control);
        let code_ok = code.len() == CODE_LEN && code.bytes().all(|byte| byte.is_ascii_digit());
        (text_ok(email, MAX_EMAIL_BYTES) && text_ok(password, MAX_PASSWORD_BYTES) && code_ok).then(|| Self {
            email: email.to_owned(),
            password: Zeroizing::new(password.to_owned()),
            code: Zeroizing::new(code.to_owned()),
        })
    }

    pub fn email(&self) -> &str {
        &self.email
    }

    pub(crate) fn sign_in(&self) -> SignIn<'_> {
        SignIn { email: &self.email, password: &self.password, code: &self.code }
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("Credentials { .. }")
    }
}

/// Whether `email` can name the person in a sign-in: 1 to 320 bytes with no control character, the rule
/// `Credentials::new` applies (used for the external sign-in, task T611h).
pub fn valid_email(email: &str) -> bool {
    !email.is_empty() && email.len() <= MAX_EMAIL_BYTES && !email.chars().any(char::is_control)
}

/// What reopens a signed-in session without a password or code (task T240): the person's email and the session token
/// the server returned. The server accepts it only from the same device, within 12 hours of the sign-in. Wiped from
/// memory when dropped; `Debug` shows neither field.
#[derive(Clone, PartialEq, Eq)]
pub struct ResumeTicket {
    email: String,
    token: Zeroizing<String>,
}

impl ResumeTicket {
    /// `None` unless the email is valid for a sign-in and the token has the form the server issues.
    pub fn new(email: &str, token: &str) -> Option<Self> {
        let email_ok = !email.is_empty() && email.len() <= MAX_EMAIL_BYTES && !email.chars().any(char::is_control);
        let token_ok = token.len() == TOKEN_LEN && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        (email_ok && token_ok).then(|| Self { email: email.to_owned(), token: Zeroizing::new(token.to_owned()) })
    }

    pub fn email(&self) -> &str {
        &self.email
    }

    /// The session token: a secret, to be stored only where the device record is.
    pub fn token(&self) -> &str {
        &self.token
    }
}

impl fmt::Debug for ResumeTicket {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("ResumeTicket { .. }")
    }
}

pub(crate) fn valid_room(room: &str) -> bool {
    !room.is_empty() && room.len() <= MAX_NAME && room.chars().all(|ch| !ch.is_control() && !ch.is_whitespace())
}

/// A meeting to schedule (`meeting` and `version` 0) or edit (task T370b). `start_ms` is UTC; `duration` is in minutes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingSave {
    pub room: String,
    pub meeting: u64,
    pub version: u64,
    pub start_ms: u64,
    pub duration: u16,
    pub title: String,
    pub agenda: String,
}

/// What this app asks for in every handshake.
const FEATURES: u32 = FEATURE_LIST_ROOMS
    | FEATURE_SEARCH
    | FEATURE_FILES
    | FEATURE_THREADS
    | FEATURE_REACTIONS
    | FEATURE_ARCHIVE
    | FEATURE_CALLS
    | crewcraft_proto::request::FEATURE_MEDIA
    | FEATURE_FILE_LIST
    | FEATURE_PINS_SAVED
    | FEATURE_READ_STATE
    | FEATURE_GAP_REPLAY
    | FEATURE_CONTINUE
    | crewcraft_proto::request::FEATURE_ROOM_SETTINGS
    | FEATURE_ACTIVITY
    | crewcraft_proto::request::FEATURE_MEETINGS
    | crewcraft_proto::request::FEATURE_GUEST_MEETINGS
    | crewcraft_proto::request::FEATURE_OLDER_MESSAGES
    | crewcraft_proto::request::FEATURE_CREATE_ROOMS
    | crewcraft_proto::request::FEATURE_DIRECT
    | crewcraft_proto::request::FEATURE_MEMBERS
    | crewcraft_proto::request::FEATURE_ROOM_DETAILS
    | crewcraft_proto::request::FEATURE_ROOM_STAMPS
    | crewcraft_proto::request::FEATURE_RENEWAL
    | crewcraft_proto::request::FEATURE_LONG_ADDRESSES
    | crewcraft_proto::request::FEATURE_QUOTES
    | crewcraft_proto::request::FEATURE_APP_UPDATE
    | crewcraft_proto::request::FEATURE_MESSAGE_TIMES
    | crewcraft_proto::request::FEATURE_FORWARD
    | crewcraft_proto::request::FEATURE_IMPORTANCE
    | crewcraft_proto::request::FEATURE_MENTIONS
    | crewcraft_proto::request::FEATURE_MORE;

/// Sign in over a verified device connection and negotiate the chat protocol, all within one operation deadline. The
/// client offers `FEATURE_LIST_ROOMS`; a server that does not agree to it is still used, without the room list.
pub(crate) fn sign_in(stream: Transport, credentials: &SignIn<'_>, client: &str) -> Result<SignedInSession, LabError> {
    let hello = Hello { min_version: 1, max_version: 1, features: FEATURES, client: client.into() };
    let settings = Settings::new(credentials.email);
    let set_deadline: SetDeadline = |stream, deadline| stream.get_mut().set_deadline(deadline);
    let deadline = Instant::now() + SIGN_IN_TIMEOUT;
    let mut chat = ChatSession::connect(stream, set_deadline, credentials, hello, settings, SIGN_IN_TIMEOUT, deadline).map_err(LabError::Chat)?;
    chat.set_frame_timeout(FRAME_TIMEOUT);
    Ok(SignedInSession { chat, email: credentials.email.to_owned() })
}

/// As `sign_in`, reopening the session `ticket` names instead (task T240). A ticket the server no longer accepts is
/// `LabError::Chat(ChatError::SignInRefused)`. It waits no longer than for any other answer: this is how the app comes back
/// after a network change, when a connection may already be dead again.
pub(crate) fn resume(stream: Transport, ticket: &ResumeTicket, client: &str) -> Result<SignedInSession, LabError> {
    let hello = Hello { min_version: 1, max_version: 1, features: FEATURES, client: client.into() };
    let settings = Settings::new(ticket.email());
    let set_deadline: SetDeadline = |stream, deadline| stream.get_mut().set_deadline(deadline);
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    let negotiation = Negotiation { hello, settings, frame_timeout: FRAME_TIMEOUT, deadline };
    let chat = ChatSession::resume(stream, set_deadline, ticket.email(), ticket.token(), negotiation).map_err(LabError::Chat)?;
    Ok(SignedInSession { chat, email: ticket.email().to_owned() })
}

/// Begin an external sign-in over a fresh device connection (task T611g). `None` when the server offers none.
pub(crate) fn begin_external(mut stream: Transport) -> Result<Option<crate::chat_session::ExternalStart>, LabError> {
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    crate::chat_session::begin_external(&mut stream, |stream: &mut Transport, deadline| stream.get_mut().set_deadline(deadline), deadline)
        .map_err(LabError::Chat)
}

/// Finish an external sign-in over a fresh device connection and negotiate the chat protocol (task T611g). `email` is
/// the person this device is enrolled for.
pub(crate) fn finish_external(
    stream: Transport,
    email: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    client: &str,
) -> Result<SignedInSession, LabError> {
    let hello = Hello { min_version: 1, max_version: 1, features: FEATURES, client: client.into() };
    let settings = Settings::new(email);
    let set_deadline: SetDeadline = |stream, deadline| stream.get_mut().set_deadline(deadline);
    let deadline = Instant::now() + SIGN_IN_TIMEOUT;
    let negotiation = Negotiation { hello, settings, frame_timeout: SIGN_IN_TIMEOUT, deadline };
    let mut chat = ChatSession::finish_external(stream, set_deadline, email, code, verifier, redirect_uri, negotiation).map_err(LabError::Chat)?;
    chat.set_frame_timeout(FRAME_TIMEOUT);
    Ok(SignedInSession { chat, email: email.to_owned() })
}

/// Ask the server to end the session `ticket` names (task T240), over a fresh device connection.
pub(crate) fn end(mut stream: Transport, ticket: &ResumeTicket) -> Result<(), LabError> {
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    crate::chat_session::end_session(
        &mut stream,
        |stream: &mut Transport, deadline| stream.get_mut().set_deadline(deadline),
        ticket.token(),
        deadline,
    )
    .map_err(LabError::Chat)
}

/// Every participant's call key in one call, by person (task T360d3).
pub type CallKeys = BTreeMap<String, [u8; 32]>;
/// The sender keys sealed to this person in one call, by (sender, key id) (task T360d3).
pub type SealedSenderKeys = BTreeMap<(String, u64), Vec<u8>>;

/// An authenticated connection. Dropping it ends the local session. Commands use the same connection and the same
/// room views until the connection closes.
pub struct SignedInSession {
    chat: ChatSession<Transport, SetDeadline>,
    email: String,
}

impl SignedInSession {
    /// The ticket that reopens this session later from this device without a new code (task T240).
    pub fn resume_ticket(&self) -> Option<ResumeTicket> {
        ResumeTicket::new(&self.email, self.chat.token())
    }

    /// `text` comes from the caller's protected input and is sent only on this connection.
    pub fn post(&mut self, room: &str, text: &str) -> Result<u64, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.post(room, text, 0, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Upload the file at `path` to `room` under its own name (task T330e): hash it, then send it in `MAX_CHUNK`
    /// chunks, calling `progress(sent, size)` after each. A photo or video goes without what the camera wrote about it
    /// (task T432). Returns the uploaded file.
    pub fn upload(&mut self, room: &str, path: &Path, progress: &mut dyn FnMut(u64, u64)) -> Result<Uploaded, FileOpError> {
        if !valid_room(room) {
            return Err(FileOpError::Lab(LabError::Usage));
        }
        let mut upload = Upload::begin_at(self, room, path)?;
        self.upload_whole(&mut upload, progress)
    }

    /// Upload `file`, held in memory only, to `room` as `name` (task T472).
    pub fn upload_bytes(&mut self, room: &str, name: &str, file: &[u8]) -> Result<Uploaded, FileOpError> {
        if !valid_room(room) {
            return Err(FileOpError::Lab(LabError::Usage));
        }
        let mut upload = Upload::begin(self, room, name.to_owned(), Box::new(io::Cursor::new(file.to_vec())))?;
        self.upload_whole(&mut upload, &mut |_, _| {})
    }

    fn upload_whole(&mut self, upload: &mut Upload, progress: &mut dyn FnMut(u64, u64)) -> Result<Uploaded, FileOpError> {
        loop {
            if let Some(uploaded) = upload.part(self, MAX_CHUNK)? {
                return Ok(uploaded);
            }
            let (sent, size) = upload.progress();
            progress(sent, size);
        }
    }

    pub(crate) fn upload_begin(&mut self, room: &str, name: &str, size: u64, sha256: [u8; 32]) -> Result<[u8; 16], FileOpError> {
        self.chat.upload_begin(room, name, size, sha256, 0, Instant::now() + OPERATION_TIMEOUT).map_err(refused)
    }

    pub(crate) fn upload_part(&mut self, upload: [u8; 16], offset: u64, part: &[u8]) -> Result<(), FileOpError> {
        self.patiently(FILE_PART_TIMEOUT, |chat, deadline| chat.upload_chunk(upload, offset, part.to_vec(), 0, deadline)).map_err(refused)?;
        Ok(())
    }

    pub(crate) fn upload_finish(&mut self, upload: [u8; 16]) -> Result<[u8; 16], FileOpError> {
        self.chat.upload_finish(upload, 0, Instant::now() + OPERATION_TIMEOUT).map_err(refused)
    }

    pub(crate) fn download_part(&mut self, file: [u8; 16], offset: u64, length: u32) -> Result<Vec<u8>, FileOpError> {
        self.patiently(FILE_PART_TIMEOUT, |chat, deadline| chat.download(file, offset, length, 0, deadline)).map_err(refused)
    }

    /// Do `act`, whose answer may take as long as `limit` (task T525).
    fn patiently<T>(&mut self, limit: Duration, act: impl FnOnce(&mut ChatSession<Transport, SetDeadline>, Instant) -> T) -> T {
        self.chat.set_frame_timeout(limit);
        let result = act(&mut self.chat, Instant::now() + limit);
        self.chat.set_frame_timeout(FRAME_TIMEOUT);
        result
    }

    /// Post `text` with `files` to `room` (task T330e). `text` may be empty.
    pub fn post_files(&mut self, room: &str, text: &str, files: Vec<[u8; 16]>) -> Result<u64, LabError> {
        if !valid_room(room) || files.is_empty() {
            return Err(LabError::Usage);
        }
        self.chat.post_files(room, text, files, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Download file `file` (`size` bytes) to a new file at `to` (task T330e). `to` must not exist; a failed download
    /// removes what it wrote.
    pub fn download_to(&mut self, file: [u8; 16], size: u64, to: &Path) -> Result<(), FileOpError> {
        let mut save = Save::begin(file, size, to)?;
        while save.part(self, MAX_CHUNK)?.is_none() {}
        Ok(())
    }

    /// The bytes of `file` (`size` bytes, at most `cap`), in memory, for a preview (task T333).
    pub fn download_bytes(&mut self, file: [u8; 16], size: u64, cap: u64) -> Result<Vec<u8>, FileOpError> {
        if size == 0 || size > cap {
            return Err(FileOpError::Lab(LabError::Usage));
        }
        let mut download = Download::new(file, size, Vec::new());
        while !download.part(self, MAX_CHUNK)? {}
        Ok(download.out)
    }

    /// Reply to the message at `parent` in `room`, in its thread (task T340b).
    pub fn reply(&mut self, room: &str, parent: u64, text: &str) -> Result<u64, LabError> {
        if !valid_room(room) || parent == 0 {
            return Err(LabError::Usage);
        }
        self.chat.reply(room, parent, text, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server takes quote replies (task T342b).
    pub fn quotes_offered(&self) -> bool {
        self.chat.quotes()
    }

    /// Post `text` with `files` in `room`, quoting the message at `quoted` there (task T342b).
    pub fn quote(&mut self, room: &str, quoted: u64, text: &str, files: Vec<[u8; 16]>) -> Result<u64, LabError> {
        if !valid_room(room) || quoted == 0 {
            return Err(LabError::Usage);
        }
        self.chat.quote(room, quoted, text, files, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server forwards messages (task T440).
    pub fn forwards_offered(&self) -> bool {
        self.chat.forwards()
    }

    /// Forward the message at `cursor` in `from`, with its files, to `to` (task T440).
    pub fn forward(&mut self, from: &str, cursor: u64, to: &str) -> Result<u64, LabError> {
        if !valid_room(from) || !valid_room(to) || cursor == 0 {
            return Err(LabError::Usage);
        }
        self.chat.forward(from, cursor, to, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the app can offer people to mention (task T442).
    pub fn mentions_offered(&self) -> bool {
        self.chat.offers_mentions()
    }

    /// Whether messages can mention named groups of people (task T520).
    pub fn groups_offered(&self) -> bool {
        self.chat.groups_offered()
    }

    /// The groups that have people in `room`, all those of the person among them (task T520).
    pub fn list_groups(&mut self, room: &str) -> Result<Vec<Group>, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.list_groups(room, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether a room can notify only of what mentions the person (task T443).
    pub fn mentions_only_offered(&self) -> bool {
        self.chat.mentions_only()
    }

    /// Whether the server tells what a message said before it was edited (task T479).
    pub fn versions_offered(&self) -> bool {
        self.chat.versions_offered()
    }

    /// What the message at `target` said before each edit, newest first, and whether there are older ones that were not read
    /// (task T479). Its author may ask, and an admin or an owner of the room.
    pub fn earlier_versions(&mut self, room: &str, target: u64) -> Result<(Vec<EarlierVersion>, bool), LabError> {
        if !valid_room(room) || target == 0 {
            return Err(LabError::Usage);
        }
        self.chat.earlier_versions(room, target, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The address the person signed in with.
    pub fn email(&self) -> &str {
        &self.email
    }

    /// Whether the server says who is there (task T481).
    pub fn presence_offered(&self) -> bool {
        self.chat.presence()
    }

    /// Say that the person last used this device `idle_s` seconds ago (`presence::NOT_HERE`: only ask). Returns who is there
    /// with the cursor to ask with next, or `None` when `known` is still that (task T481).
    pub fn here(&mut self, idle_s: u32, known: u64) -> Result<Option<(u64, Presence)>, LabError> {
        self.chat.here(idle_s, known, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server says who writes a message (task T483).
    pub fn writing_offered(&self) -> bool {
        self.chat.writing_offered()
    }

    /// Who else writes a message in `room` now; with `writing`, the person does (task T483).
    pub fn writing(&mut self, room: &str, writing: bool) -> Result<Vec<String>, LabError> {
        self.chat.writing(room, writing, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Choose what others see of the person, for `minutes` or, with 0, until they change it (task T481).
    pub fn set_status(&mut self, choice: Choice, text: &str, minutes: u32) -> Result<(), LabError> {
        self.chat.set_status(choice, text, minutes, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server says who is out of office (task T513).
    pub fn absences_offered(&self) -> bool {
        self.chat.absences()
    }

    /// Say when the person is out of office, or that they are not (task T513).
    pub fn set_absence(&mut self, absence: Option<Absence>) -> Result<(), LabError> {
        self.chat.set_absence(absence, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server keeps when people work (task T559).
    pub fn work_hours_offered(&self) -> bool {
        self.chat.work_hours_offered()
    }

    /// When the person and those around them work, with the cursor to ask with next; `None` when `known` is still that (task
    /// T559).
    pub fn work_hours(&mut self, known: u64) -> Result<Option<(u64, AllHours)>, LabError> {
        self.chat.work_hours(known, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Say when the person works, or that they do not say (task T559).
    pub fn give_work_hours(&mut self, hours: Option<Hours>) -> Result<(), LabError> {
        self.chat.give_work_hours(hours, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server has profile pictures (task T561).
    pub fn pictures_offered(&self) -> bool {
        self.chat.pictures_offered()
    }

    /// List who has a profile picture, read one, or give the person's own (task T561). See `ChatSession::picture`.
    pub fn picture(&mut self, ask: PictureAsk) -> Result<(u64, Option<PictureAnswer>), LabError> {
        self.chat.picture(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server has a directory of its people (task T560).
    pub fn directory_offered(&self) -> bool {
        self.chat.directory_offered()
    }

    /// Find people, read a card, or give the person's own details, which is answered `None` (task T560).
    pub fn directory(&mut self, ask: DirectoryAsk) -> Result<Option<DirectoryAnswer>, LabError> {
        self.chat.directory(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether this person was an administrator of the server when they signed in (task T572).
    pub fn administers(&self) -> bool {
        self.chat.administers()
    }

    /// Look after the people of the server, as an administrator (task T572). `endpoint` is this server.
    pub fn administer(&mut self, endpoint: &ServerEndpoint, act: AdminAct) -> Result<Administered, LabError> {
        self.chat.administer(endpoint, act, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server lets moderators look into rooms they are not in (task T495).
    pub fn looks_into(&self) -> bool {
        self.chat.looks_into()
    }

    /// Whether a service may read rooms it is not in (task T554).
    pub fn a_service_looks(&self) -> bool {
        self.chat.a_service_looks()
    }

    /// One page of the server's rooms, or of what is written in one, and whether there are more (task T495). For a moderator.
    pub fn look_into(&mut self, ask: crewcraft_proto::look_into::Ask) -> Result<(crewcraft_proto::look_into::Page, bool), LabError> {
        use crewcraft_proto::look_into::Ask;
        let fits = match &ask {
            Ask::Rooms { words, .. } => words.len() <= crewcraft_proto::request::MAX_QUERY,
            Ask::Messages { room, .. } => valid_room(room),
        };
        if !fits {
            return Err(LabError::Usage);
        }
        self.chat.look_into(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server lists files page after page (task T493).
    pub fn pages_files(&self) -> bool {
        self.chat.pages_files()
    }

    /// One page of the files `ask` is about, those of the newest message first, and whether there are more (task T493).
    pub fn find_files(&mut self, ask: crewcraft_proto::file_pages::Ask) -> Result<(Vec<crewcraft_proto::file_pages::PagedFile>, bool), LabError> {
        if ask.text.len() > crewcraft_proto::request::MAX_QUERY || ask.room.as_deref().is_some_and(|room| !valid_room(room)) {
            return Err(LabError::Usage);
        }
        self.chat.find_files(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether rooms have tabs (task T645).
    pub fn tabs_offered(&self) -> bool {
        self.chat.tabs_offered()
    }

    /// The tabs of `room`, in their order.
    pub fn tabs(&mut self, room: &str) -> Result<Tabs, LabError> {
        self.chat.tabs(room, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Change the tabs of `room`, or save the notes of one: the number of a new tab, or the version the notes have then.
    pub fn change_tabs(&mut self, room: &str, change: TabAsk) -> Result<u64, LabError> {
        self.chat.change_tabs(room, change, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The notes of a tab of `room`; `None` when they are still at version `known`.
    pub fn tab_notes(&mut self, room: &str, tab: u32, known: u64) -> Result<Option<Notes>, LabError> {
        self.chat.tab_notes(room, tab, known, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server has stickers (task T641).
    pub fn stickers_offered(&self) -> bool {
        self.chat.stickers_offered()
    }

    /// The server's stickers, by name.
    pub fn stickers(&mut self) -> Result<Vec<Sticker>, LabError> {
        self.chat.stickers(Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Make a sticker called `name` of a picture the person can read in a message or library.
    pub fn add_sticker(&mut self, file: [u8; 16], name: &str) -> Result<(), LabError> {
        self.chat.add_sticker(file, name, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    pub fn remove_sticker(&mut self, file: [u8; 16]) -> Result<(), LabError> {
        self.chat.remove_sticker(file, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether each room has a library (task T541).
    pub fn libraries_offered(&self) -> bool {
        self.chat.libraries()
    }

    /// One page of what is in a folder of the library of `room`, or in its bin (task T541).
    pub fn library_page(&mut self, room: &str, at: Where, after: Option<Place>) -> Result<Page, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.library_page(room, at, after, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The versions of a document in the library of `room`, the newest first (task T541).
    pub fn document_versions(&mut self, room: &str, entry: u32) -> Result<Vec<Version>, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.document_versions(room, entry, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Change the library of `room`: the number of the entry it is about (task T541).
    pub fn change_library(&mut self, room: &str, change: Change) -> Result<u32, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.change_library(room, change, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// One page of the documents `ask` is about, the one changed last first, and whether there are more (task T546).
    pub fn find_documents(&mut self, ask: Find) -> Result<(Vec<FoundDocument>, bool), LabError> {
        if ask.room.as_deref().is_some_and(|room| !valid_room(room)) || ask.text.len() > crewcraft_proto::request::MAX_QUERY {
            return Err(LabError::Usage);
        }
        self.chat.find_documents(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Make a link to a document of the library of `room` that works for `days` (task T544): what names it.
    pub fn share_document(&mut self, room: &str, entry: u32, may_save: bool, days: u8) -> Result<[u8; 16], LabError> {
        if !valid_room(room) || !(1..=MAX_DAYS).contains(&days) {
            return Err(LabError::Usage);
        }
        self.chat.share_document(room, entry, may_save, days, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The links to a document, the newest first (task T544).
    pub fn document_links(&mut self, room: &str, entry: u32) -> Result<Vec<Link>, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.document_links(room, entry, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// End a link to a document of `room` (task T544).
    pub fn end_share(&mut self, room: &str, share: [u8; 16]) -> Result<(), LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.end_share(room, share, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The document a link leads to, whose file can then be downloaded (task T544).
    pub fn open_share(&mut self, share: [u8; 16]) -> Result<Shared, LabError> {
        self.chat.open_share(share, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Save an upload of the person's as the next version of the document a link leads to (task T544): its number.
    pub fn save_share(&mut self, share: [u8; 16], seen: u16, file: [u8; 16]) -> Result<u16, LabError> {
        self.chat.save_share(share, seen, file, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// A copy of a file the person can read, called `name`, for a message of theirs in `room` (task T543).
    pub fn take_file(&mut self, room: &str, file: [u8; 16], name: &str) -> Result<[u8; 16], LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.take_file(room, file, name, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server searches page after page (task T492).
    pub fn finds(&self) -> bool {
        self.chat.finds()
    }

    /// One page of the messages `ask` is about, newest first, and whether there are more (task T492).
    pub fn find(&mut self, ask: Ask) -> Result<(Vec<Found>, bool), LabError> {
        if ask.query.len() > crewcraft_proto::request::MAX_QUERY || ask.room.as_deref().is_some_and(|room| !valid_room(room)) {
            return Err(LabError::Usage);
        }
        self.chat.find(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server looks behind links (task T579).
    pub fn link_previews_offered(&self) -> bool {
        self.chat.link_previews_offered()
    }

    /// What the server knows now of what is behind `addresses`, one row for each (task T579).
    pub fn link_previews(&mut self, addresses: &[String]) -> Result<Vec<Looked>, LabError> {
        self.chat.link_previews(addresses, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether rooms can have polls (task T488).
    pub fn polls_offered(&self) -> bool {
        self.chat.polls_offered()
    }

    /// Ask `poll` in `room` (task T488); the cursor of its message.
    pub fn post_poll(&mut self, room: &str, poll: NewPoll) -> Result<u64, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.post_poll(room, poll, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Choose `choices` in the poll at `cursor`, and none of the others; none at all takes a choice back (task T488).
    pub fn vote(&mut self, room: &str, cursor: u64, choices: u16) -> Result<(), LabError> {
        self.chat.vote(room, cursor, choices, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// End the poll at `cursor` (task T488).
    pub fn close_poll(&mut self, room: &str, cursor: u64) -> Result<(), LabError> {
        self.chat.close_poll(room, cursor, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The polls of `room`, unless nothing changed since `version` (0: whatever they are), and who chose what in the one at
    /// `names` (0: in none) (task T488).
    pub fn polls(&mut self, room: &str, version: u64, names: u64) -> Result<Answer, LabError> {
        self.chat.polls(room, version, names, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server sends messages later (task T487).
    pub fn later_offered(&self) -> bool {
        self.chat.later_offered()
    }

    /// Hand `draft` to the server, which sends it at its time, whether or not the app runs then (task T487); the number it
    /// waits under.
    pub fn send_later(&mut self, draft: Draft) -> Result<u64, LabError> {
        if !valid_room(&draft.room) {
            return Err(LabError::Usage);
        }
        self.chat.send_later(draft, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server sends a message again and again (task T563).
    pub fn repeats_offered(&self) -> bool {
        self.chat.repeats_offered()
    }

    /// `send_later`, and again at each time of `repeat` (task T563).
    pub fn send_repeatedly(&mut self, draft: Draft, repeat: Repeat) -> Result<u64, LabError> {
        if !valid_room(&draft.room) {
            return Err(LabError::Usage);
        }
        self.chat.send_repeatedly(draft, repeat, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The messages that services suggest to the person (task T553): `waiting` does something with one. None from a server
    /// without them.
    pub fn suggestions(&mut self) -> Result<Vec<crewcraft_proto::suggestions::Suggested>, LabError> {
        if !self.chat.suggestions_offered() {
            return Ok(Vec::new());
        }
        self.chat.suggestions(Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The person's messages that wait to be sent, after doing `act` with one of them (task T487).
    pub fn waiting(&mut self, act: Option<Act>) -> Result<Vec<Waiting>, LabError> {
        self.chat.waiting(act, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether messages can be reported to the server's moderators (task T486).
    pub fn reports_offered(&self) -> bool {
        self.chat.reports_offered()
    }

    /// Report the message at `target`, which somebody else wrote, to the moderators (task T486).
    pub fn report(&mut self, room: &str, target: u64, reason: &str) -> Result<(), LabError> {
        if !valid_room(room) || target == 0 || reason.len() > MAX_REASON {
            return Err(LabError::Usage);
        }
        self.chat.report(room, target, reason, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The open reports, for a moderator, after doing `handle` with the one of that number (task T486).
    pub fn reports(&mut self, handle: Option<(Handle, u64)>) -> Result<Reports, LabError> {
        self.chat.reports(handle, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server passes on what people say about the app (task T506).
    pub fn feedback_offered(&self) -> bool {
        self.chat.feedback_offered()
    }

    /// Send what the person says about the app, and hear what became of it (task T506).
    pub fn send_feedback(&mut self, feedback: &Feedback) -> Result<feedback::Answer, LabError> {
        self.patiently(FEEDBACK_TIMEOUT, |chat, deadline| chat.send_feedback(feedback, deadline)).map_err(LabError::Chat)
    }

    /// Whether the server says who has read how far (task T485).
    pub fn receipts_offered(&self) -> bool {
        self.chat.receipts_offered()
    }

    /// How far the others in `room` have read, or, with an empty one, only the person's own choice, which `set` changes first
    /// (task T485).
    pub fn receipts(&mut self, room: &str, set: Option<bool>) -> Result<Receipts, LabError> {
        self.chat.receipts(room, set, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server lists the calls the person had or missed (task T480).
    pub fn call_history_offered(&self) -> bool {
        self.chat.call_history()
    }

    /// Whether the server knows who may speak, show a camera and share a screen in a call (task T565).
    pub fn call_roles_offered(&self) -> bool {
        self.chat.call_roles_offered()
    }

    /// Who rang this person last into the open call of `room`: `(call, number, by)` (task T650).
    pub fn rung(&mut self, room: &str) -> Option<(u64, u64, String)> {
        self.chat.view(room).and_then(|view| view.rung())
    }

    /// Whether a call can be put on hold (task T649), and somebody be rung into one (task T650).
    pub fn call_hold_offered(&self) -> bool {
        self.chat.call_hold_offered()
    }

    /// Whether a call can be split into small groups (task T652).
    pub fn call_groups_offered(&self) -> bool {
        self.chat.call_groups_offered()
    }

    /// Whether the server knows raised hands and reactions in a call (task T510).
    pub fn call_acts_offered(&self) -> bool {
        self.chat.call_acts()
    }

    /// Do `act` in call `call` of `room`; returns how the call is then (task T510).
    pub fn call_act(&mut self, room: &str, call: u64, act: CallAct) -> Result<CallNow, LabError> {
        self.chat.call_act(room, call, act, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server counts how the sound of calls was (task T580).
    pub fn call_reports_offered(&self) -> bool {
        self.chat.call_reports_offered()
    }

    /// Say how the sound of a call was for this person (task T580).
    pub fn call_report(&mut self, call: u64, report: CallReport) -> Result<(), LabError> {
        self.chat.call_report(call, report, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The calls the person had or missed, or only the missed ones, that started before call `before` (0: the newest), newest
    /// first, and whether there are older ones (task T480).
    pub fn past_calls(&mut self, missed: bool, before: u64) -> Result<(Vec<PastCall>, bool), LabError> {
        self.chat.past_calls(missed, before, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server lists the person's own devices and ends them (task T469).
    pub fn own_devices_offered(&self) -> bool {
        self.chat.own_devices()
    }

    /// The person's devices that can still connect (task T469).
    pub fn list_devices(&mut self) -> Result<Vec<OwnDevice>, LabError> {
        self.chat.list_devices(0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Sign out or remove devices of the person; returns how many that changed (task T469).
    pub fn end_device(&mut self, end: EndDevice) -> Result<u64, LabError> {
        self.chat.end_device(end, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server gives the person an invitation for another device of theirs (task T630).
    pub fn device_codes(&self) -> bool {
        self.chat.device_codes()
    }

    /// An invitation for another device of the person (task T630). `endpoint` is this server.
    pub fn invite_device(
        &mut self,
        endpoint: &ServerEndpoint,
        code: Option<crewcraft_proto::devices::AuthenticatorCode>,
    ) -> Result<crewcraft_ui_model::administration::Invited, LabError> {
        self.chat.invite_device(endpoint, code, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server keeps the person's own sections of their room list (task T447).
    pub fn sections_offered(&self) -> bool {
        self.chat.sections()
    }

    /// The person's own sections with their revision; `None` when `known` is still that (task T447).
    pub fn list_sections(&mut self, known: u64) -> Result<Option<(u64, Vec<Section>)>, LabError> {
        self.chat.list_sections(known, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Make one change to the person's sections, which `now` holds as last read, with their revision. If they changed
    /// meanwhile on another device, the change is made to what they are by then. `now` holds what the server has
    /// afterwards, also when the change could not be made: the inner error says why (task T447).
    pub fn edit_sections(&mut self, now: &mut (u64, Vec<Section>), edit: &Edit) -> Result<Result<(), sections::Refused>, LabError> {
        let mut again = true;
        loop {
            let wanted = match sections::edited(&now.1, edit) {
                Ok(wanted) => wanted,
                Err(refused) => return Ok(Err(refused)),
            };
            if wanted == now.1 {
                return Ok(Ok(()));
            }
            let set = self.chat.set_sections(now.0, wanted, 0, Instant::now() + OPERATION_TIMEOUT);
            let changed = matches!(set, Err(ChatError::Rejected(E_CONFLICT)));
            if set.is_ok() || changed {
                // Read back: a room the person is not in any more was left out.
                if let Some(read) = self.list_sections(now.0)? {
                    *now = read;
                }
            }
            if !(changed && std::mem::take(&mut again)) {
                return set.map(|_| Ok(())).map_err(LabError::Chat);
            }
        }
    }

    /// The newest message of a followed room that the server said mentions the person (task T443).
    pub fn last_mention(&mut self, room: &str) -> Option<u64> {
        self.chat.view(room)?.last_mention()
    }

    /// Whether a message can be marked important or urgent (task T441).
    pub fn marks_offered(&self) -> bool {
        self.chat.marks()
    }

    /// Mark what `post` sends (task T441).
    pub fn marked<T>(&mut self, importance: Importance, post: impl FnOnce(&mut Self) -> T) -> T {
        self.chat.mark_next(Some(importance));
        let sent = post(self);
        self.chat.mark_next(None);
        sent
    }

    /// The important and urgent messages in `room`, by cursor (task T441).
    pub fn marks_in(&mut self, room: &str) -> Vec<(u64, Importance)> {
        self.chat.view(room).map(|view| view.marks().iter().map(|(cursor, importance)| (*cursor, *importance)).collect()).unwrap_or_default()
    }

    /// Where each forwarded message in `room` comes from, by its cursor (task T440).
    pub fn origins(&mut self, room: &str) -> Vec<(u64, crewcraft_client_core::room_view::Origin)> {
        self.chat.view(room).map(|view| view.origins().iter().map(|(cursor, origin)| (*cursor, origin.clone())).collect()).unwrap_or_default()
    }

    /// Whether the server takes any emoji as a reaction (task T643).
    pub fn any_reaction(&self) -> bool {
        self.chat.any_reaction()
    }

    /// Add (`on`) or take back `reaction` on the message at `target` in `room` (task T341b).
    pub fn react(&mut self, room: &str, target: u64, reaction: impl Into<Reaction>, on: bool) -> Result<u64, LabError> {
        let reaction = reaction.into();
        if !valid_room(room) || target == 0 || !reaction.is_valid() {
            return Err(LabError::Usage);
        }
        self.chat.react(room, target, reaction, on, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Who reacted to each message in `room` with what, as the server pushed it (task T341b): by cursor, the reaction
    /// codes in order, each with the people, sorted.
    pub fn reactions(&mut self, room: &str) -> crewcraft_ui_model::RoomReactions {
        let Some(view) = self.chat.view(room) else { return Vec::new() };
        view.reactions()
            .iter()
            .map(|(cursor, by_code)| (*cursor, by_code.iter().map(|(code, who)| (*code, who.iter().cloned().collect())).collect()))
            .collect()
    }

    /// Whether room pins and personal saved messages were negotiated (T343).
    pub fn pins_saved(&self) -> bool {
        self.chat.pins_saved()
    }

    pub fn read_states(&self) -> bool {
        self.chat.read_states()
    }

    pub fn activities(&self) -> bool {
        self.chat.activities()
    }

    pub fn activity(&mut self, filter: crewcraft_proto::activity::ActivityFilter) -> Result<crewcraft_proto::activity::ActivitySnapshot, LabError> {
        self.chat.activity(filter, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    pub fn mark_activity_seen(&mut self, through: u64) -> Result<u64, LabError> {
        self.chat.mark_activity_seen(through, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Mark a chosen message unread; zero asks the server for the newest live message written by somebody else.
    pub fn mark_unread(&mut self, room: &str, target: u64) -> Result<u64, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.mark_unread(room, target, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Record an explicit read through `cursor`, using the existing monotonic marker.
    pub fn mark_read(&mut self, room: &str, cursor: u64) -> Result<u64, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.mark_read(room, cursor, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    pub fn read_state(&mut self, room: &str) -> Option<crewcraft_client_core::room_view::ReadState> {
        let view = self.chat.view(room)?;
        if view.awaiting_read_state() { None } else { view.read_state().cloned() }
    }

    /// Whether a room needs to be read again only when the server says it changed (T354): the server can say which
    /// rooms changed, and a read of a room is whole when it returns. Without the second, the next read of the same
    /// room is what picks up the end of the last one, so every room is read in every poll.
    pub fn room_stamps_offered(&self) -> bool {
        self.chat.room_stamps() && self.chat.syncs_whole()
    }

    /// Whether the server renews device certificates (T242).
    pub fn renewal_offered(&self) -> bool {
        self.chat.renewal()
    }

    /// A new certificate for this device's key from the request `csr`, and its end in Unix seconds (T242); `None`
    /// when the server renews none.
    pub fn renew_certificate(&mut self, csr: &[u8]) -> Result<Option<(crewcraft_proto::renewal::Renewed, u64)>, LabError> {
        if !self.chat.renewal() {
            return Ok(None);
        }
        self.chat.renew_certificate(csr, 0, Instant::now() + OPERATION_TIMEOUT).map(Some).map_err(LabError::Chat)
    }

    /// Whether the server can say which version of the app people should have (T413a).
    pub fn app_update_offered(&self) -> bool {
        self.chat.app_updates()
    }

    /// The newer version of the app the server has for one of `version` on `platform` (T413a); `None` when there is none
    /// or the server does not know.
    pub fn app_update(&mut self, platform: &str, version: &str) -> Result<Option<crewcraft_proto::app_update::Offer>, LabError> {
        match self.chat.app_update(platform, version, 0, Instant::now() + OPERATION_TIMEOUT) {
            Err(ChatError::Unsupported) => Ok(None),
            answer => answer.map_err(LabError::Chat),
        }
    }

    /// Whether the server says how the organization wants the app to look (T653).
    pub fn server_look_offered(&self) -> bool {
        self.chat.server_look_offered()
    }

    pub fn group_changes_offered(&self) -> bool {
        self.chat.group_changes_offered()
    }

    pub fn rules_offered(&self) -> bool {
        self.chat.rules_offered()
    }

    /// What the organization does not let this person do (T656).
    pub fn may_do(&mut self) -> Result<Barred, LabError> {
        self.chat.may_do(Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// That look with its hash; `None` when it is the one with the hash `have` (T653).
    pub fn server_look(&mut self, have: LookHash) -> Result<Option<(LookHash, ServerLook)>, LabError> {
        self.patiently(FILE_PART_TIMEOUT, |chat, deadline| chat.server_look(have, deadline)).map_err(LabError::Chat)
    }

    /// Whether the server may have newer versions of the app to hand out itself (T598).
    pub fn app_packages_offered(&self) -> bool {
        self.chat.app_packages()
    }

    /// Some bytes of a newer version of the app, none from its end on (T598).
    pub fn app_part(&mut self, part: crewcraft_proto::app_update::PackagePart) -> Result<Vec<u8>, LabError> {
        self.patiently(FILE_PART_TIMEOUT, |chat, deadline| chat.app_part(part, deadline)).map_err(LabError::Chat)
    }

    /// Whether the server keeps personal room settings (T346).
    pub fn room_settings_offered(&self) -> bool {
        self.chat.room_settings()
    }

    /// Turn one of the person's own settings for `room` on or off; returns their settings revision for it (T346).
    pub fn set_room_setting(&mut self, room: &str, setting: crewcraft_proto::room_settings::RoomSetting, on: bool) -> Result<u64, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.set_room_setting(room, setting, on, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The person's own settings for every room they are in (T346); `None` when the server does not keep them.
    /// Every room the person is in, with its head and their change stamp for it (T354): which rooms a sync would
    /// bring something new for. `None` when the stamps cannot be relied on (`room_stamps_offered`).
    pub fn room_stamps(&mut self) -> Result<Option<Vec<crewcraft_proto::room_stamps::RoomStamp>>, LabError> {
        if !self.room_stamps_offered() {
            return Ok(None);
        }
        self.chat.list_room_stamps(0, Instant::now() + OPERATION_TIMEOUT).map(Some).map_err(LabError::Chat)
    }

    pub fn list_room_settings(&mut self) -> Result<Option<Vec<crewcraft_proto::room_settings::ListedRoomSettings>>, LabError> {
        if !self.chat.room_settings() {
            return Ok(None);
        }
        self.chat.list_room_settings(0, Instant::now() + OPERATION_TIMEOUT).map(Some).map_err(LabError::Chat)
    }

    /// The person's own settings for a followed room, as the last completed Sync delivered them (T346).
    pub fn room_settings(&mut self, room: &str) -> Option<crewcraft_client_core::room_view::RoomSettingsState> {
        let view = self.chat.view(room)?;
        if view.awaiting_room_settings() { None } else { view.room_settings().copied() }
    }

    pub fn gap_notice(&mut self, room: &str) -> Option<crewcraft_client_core::room_view::GapNotice> {
        self.chat.view(room)?.gap_notice().cloned()
    }

    /// The ranges of `room` whose messages can be loaded on request, oldest first (task T353). None from a server that
    /// does not offer older messages; `gap_notice` still says that there are some.
    pub fn unloaded(&mut self, room: &str) -> Vec<Unloaded> {
        if !self.chat.older_messages() {
            return Vec::new();
        }
        self.chat.view(room).map(|view| view.unloaded().to_vec()).unwrap_or_default()
    }

    /// Whether `room`'s message at `cursor` is loaded.
    pub fn holds(&mut self, room: &str, cursor: u64) -> bool {
        self.chat.view(room).is_some_and(|view| view.holds(cursor))
    }

    /// Load the next messages of `range`: its newest, or its oldest (task T353). Returns how many were added. When only
    /// part of `range` is still unloaded, that part's messages at the same end; none when that end is loaded.
    pub fn load_older(&mut self, room: &str, range: Unloaded, oldest: bool) -> Result<usize, LabError> {
        let same_end = |now: &Unloaded| if oldest { now.after == range.after } else { now.before == range.before };
        let Some(range) = self.unloaded(room).into_iter().find(same_end) else { return Ok(0) };
        let from = if oldest { WindowFrom::Oldest } else { WindowFrom::Newest };
        self.chat.load_window(room, range, from, 0, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Load the message at `target` with those around it, and the message it replies to, so its thread can be read
    /// (task T353). Returns whether `target` is loaded now.
    pub fn load_around(&mut self, room: &str, target: u64) -> Result<bool, LabError> {
        self.load_at(room, target)?;
        if let Some(parent) = self.chat.view(room).and_then(|view| view.parents().get(&target).copied()) {
            self.load_at(room, parent)?;
        }
        Ok(self.holds(room, target))
    }

    fn load_at(&mut self, room: &str, target: u64) -> Result<(), LabError> {
        let Some(range) = self.unloaded(room).into_iter().find(|range| range.contains(target)) else { return Ok(()) };
        let deadline = Instant::now() + OPERATION_TIMEOUT;
        self.chat.load_window(room, range, WindowFrom::Around(target), 0, 0, deadline).map(|_| ()).map_err(LabError::Chat)
    }

    pub fn recovery_epoch(&mut self, room: &str) -> u64 {
        self.chat.view(room).map_or(0, |view| view.recovery_epoch())
    }

    /// The last completely installed room view, including after a follow-up Sync failed (T345).
    pub fn room_shown(&mut self, room: &str) -> Option<Vec<Shown>> {
        Some(self.chat.view(room)?.shown())
    }

    /// Pin or conditionally unpin the message at `target` (T343).
    pub fn pin(&mut self, room: &str, target: u64, on: bool) -> Result<u64, LabError> {
        if !valid_room(room) || target == 0 {
            return Err(LabError::Usage);
        }
        self.chat.pin(room, target, on, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Add or remove the person's bookmark (T343).
    pub fn save_message(&mut self, room: &str, target: u64, on: bool) -> Result<u64, LabError> {
        if !valid_room(room) || target == 0 {
            return Err(LabError::Usage);
        }
        self.chat.save_message(room, target, on, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Every readable saved message in its current state, walking all server pages (T343).
    pub fn saved_messages(&mut self) -> Result<Vec<SavedMessage>, LabError> {
        self.chat.saved_messages(0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The room's current pin, including its body when it is outside the current history page (T343).
    pub fn pinned(&mut self, room: &str) -> Option<crewcraft_client_core::room_view::PinnedMessage> {
        self.chat.view(room).and_then(|view| view.pinned_message().cloned())
    }

    /// Start a call in `room`, or join its open one (task T360a2); returns the call id.
    pub fn call_start(&mut self, room: &str, video: bool) -> Result<u64, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.call_request(Request::CallStart { room: room.to_owned(), video }, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Join, heartbeat or leave call `call` of `room` (task T360a2): `request` builds the request.
    pub fn call(&mut self, room: &str, call: u64, request: fn(String, u64) -> Request) -> Result<u64, LabError> {
        if !valid_room(room) || call == 0 {
            return Err(LabError::Usage);
        }
        self.chat.call_request(request(room.to_owned(), call), Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Send a call request as it is (task T360d3: `CallKey`, `CallSeal`).
    pub fn call_send(&mut self, request: Request) -> Result<u64, LabError> {
        self.chat.call_request(request, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server's calls have sound (task T451).
    pub fn call_media_offered(&self) -> bool {
        self.chat.call_media_offered()
    }

    /// Where the media server of `call` is, and this device's credential for it (task T451); `None` when the server has
    /// none to give now.
    pub fn call_media(&mut self, room: &str, call: u64) -> Result<Option<(String, Vec<u8>)>, LabError> {
        self.chat.call_media(room, call, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The media server's answer to this device's `offer` (task T451).
    pub fn call_offer(&mut self, room: &str, call: u64, credential: Vec<u8>, offer: String) -> Result<Option<String>, LabError> {
        self.chat.call_offer(room, call, credential, offer, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// What the server last said about `call`'s keys (task T360d3): every participant's call key, and the sender keys
    /// sealed to this person by (sender, kid).
    pub fn call_inputs(&mut self, room: &str, call: u64) -> (CallKeys, SealedSenderKeys) {
        let Some(view) = self.chat.view(room) else { return (BTreeMap::new(), BTreeMap::new()) };
        (view.call_keys(call).cloned().unwrap_or_default(), view.sealed(call).cloned().unwrap_or_default())
    }

    /// What the guests in the room's open call are called, by who they are in it (task T370k2).
    pub fn call_guests(&mut self, room: &str) -> BTreeMap<String, String> {
        self.chat.view(room).map(|view| view.call_guests()).unwrap_or_default()
    }

    /// The room's open call and its call history lines by cursor, as the server pushed them (task T360a2).
    /// Meeting lines (task T370b2), the lines for changes to who is in the room (task T319a) and one in the place of each
    /// deleted message (task T478) are among the history lines, in cursor order.
    pub fn calls(&mut self, room: &str) -> (Option<crewcraft_client_core::room_view::OpenCall>, Vec<(u64, String)>) {
        let meetings = self.chat.meeting_lines(room);
        let Some(view) = self.chat.view(room) else { return (None, Vec::new()) };
        // The words of a call's start do not say whose it is; those of its end name who was in it.
        let said = |line: &crewcraft_client_core::room_view::CallLineRow| {
            if line.ended { line.text.clone() } else { format!("{} {}", line.author, line.text) }
        };
        let mut lines: Vec<(u64, String)> = view.call_lines().iter().map(|(cursor, line)| (*cursor, said(line))).collect();
        lines.extend(meetings);
        lines.extend(view.room_lines().iter().map(|(cursor, text)| (*cursor, text.clone())));
        lines.extend(view.deleted().map(|cursor| (cursor, "This message has been deleted.".to_owned())));
        lines.sort_by_key(|(cursor, _)| *cursor);
        (view.call().cloned(), lines)
    }

    /// How many meeting lines this session has seen: when it changes, a meeting changed (task T370b2).
    pub fn meeting_changes(&self) -> u64 {
        self.chat.meeting_changes()
    }

    /// Whether the server agreed to meetings and the calendar (task T370b).
    pub fn meetings(&self) -> bool {
        self.chat.meetings()
    }

    pub fn guest_meetings_offered(&self) -> bool {
        self.chat.guest_meetings_offered()
    }

    pub fn guest_lobby_state(&mut self, room: &str) -> Option<GuestLobbyState> {
        self.chat.guest_lobby_state(room)
    }

    pub(crate) fn forget_guest_lobby_room(&mut self, room: &str) {
        self.chat.forget_guest_lobby_room(room);
    }

    pub fn guest_save(&mut self, change: GuestMeetingChange) -> Result<GuestReply, LabError> {
        if matches!(&change, GuestMeetingChange::Create(draft) if !valid_room(&draft.room)) {
            return Err(LabError::Usage);
        }
        self.chat.guest_save(change, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The link to the guest meeting `meeting`, whose code was just told (task T370r). `None` when the server has no entrance
    /// for guests.
    pub fn guest_link(&mut self, meeting: u64, code: &GuestCode) -> Option<Result<JoinLink, LabError>> {
        if !self.chat.guest_links() {
            return None;
        }
        let place = self.chat.guest_place(meeting, Instant::now() + OPERATION_TIMEOUT);
        Some(
            place.map_err(LabError::Chat).and_then(|place| {
                JoinLink::new(&place.host, place.port, &place.gate, code).map_err(|_| LabError::Chat(ChatError::UnexpectedResponse))
            }),
        )
    }

    pub fn guest_list(&mut self, meeting: u64) -> Result<GuestLobby, LabError> {
        self.chat.guest_list(meeting, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    pub fn guest_close(&mut self, meeting: u64, revision: u64) -> Result<GuestLobby, LabError> {
        self.chat.guest_close(meeting, revision, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    pub fn guest_decide(&mut self, meeting: u64, guest: u64, revision: u64, decision: GuestDecision) -> Result<GuestLobby, LabError> {
        self.chat.guest_decide(meeting, guest, revision, decision, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The meetings in my rooms that overlap the UTC window `from_ms` to `to_ms` (task T370b).
    pub fn meeting_list(&mut self, from_ms: u64, to_ms: u64) -> Result<crewcraft_proto::meeting::MeetingPage, LabError> {
        self.chat.meeting_list(from_ms, to_ms, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Schedule (`meeting` 0) or edit a meeting last seen at `version` (task T370b), returning it as saved.
    pub fn meeting_save(&mut self, save: MeetingSave) -> Result<crewcraft_proto::meeting::Meeting, LabError> {
        if !valid_room(&save.room) {
            return Err(LabError::Usage);
        }
        let MeetingSave { room, meeting, version, start_ms, duration, title, agenda } = save;
        let request = Request::MeetingSave { room, meeting, version, start_ms, duration, title, agenda };
        self.chat.meeting_save(request, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Cancel meeting `meeting` of `room`, last seen at `version` (task T370b); returns the new version.
    pub fn meeting_cancel(&mut self, room: &str, meeting: u64, version: u64) -> Result<u64, LabError> {
        if !valid_room(room) || meeting == 0 {
            return Err(LabError::Usage);
        }
        let request = Request::MeetingCancel { room: room.to_owned(), meeting, version };
        self.chat.meeting_request(request, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether meetings can repeat (task T569).
    pub fn series_offered(&self) -> bool {
        self.chat.series_offered()
    }

    /// Whether a series can go on differently from one of its meetings on (task T646).
    pub fn series_plans_offered(&self) -> bool {
        self.chat.series_plans_offered()
    }

    /// Do `act`: the meetings it made, changed or asked for; none after a cancel (task T569).
    pub fn meeting_series(&mut self, act: SeriesAct) -> Result<Vec<Occurrence>, LabError> {
        self.chat.meeting_series(act, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server tells when the people of a room are taken (task T571).
    pub fn free_times_offered(&self) -> bool {
        self.chat.free_times_offered()
    }

    /// When the people of a room are taken, to find a time for a meeting (task T571).
    pub fn free_times(&mut self, ask: TimesAsk) -> Result<Everybody, LabError> {
        self.chat.free_times(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether people are asked whether they come to a meeting (task T570).
    pub fn answers_offered(&self) -> bool {
        self.chat.answers_offered()
    }

    /// Whether another time can be proposed for a meeting (task T647).
    pub fn proposed_times_offered(&self) -> bool {
        self.chat.proposed_times_offered()
    }

    /// Whether the server has places to meet (task T648).
    pub fn venues_offered(&self) -> bool {
        self.chat.venues_offered()
    }

    /// Do `ask`: list or change the places to meet, or book one.
    pub fn venues(&mut self, ask: VenueAsk) -> Result<VenueAnswer, LabError> {
        self.chat.venues(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Do `act`: say whether the person comes to meetings, or ask who does (task T570).
    pub fn meeting_answers(&mut self, act: AnswerAct) -> Result<Answered, LabError> {
        self.chat.meeting_answers(act, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether who will do what in a meeting can be chosen beforehand (task T566).
    pub fn meeting_roles_offered(&self) -> bool {
        self.chat.meeting_roles_offered()
    }

    /// The roles of meeting `meeting`, after `act`, one about roles, or `Look` (task T566).
    pub fn meeting_roles(&mut self, meeting: u64, act: CallAct) -> Result<MeetingRoles, LabError> {
        self.chat.meeting_roles(meeting, act, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server keeps notes for meetings (task T558).
    pub fn notes_offered(&self) -> bool {
        self.chat.notes_offered()
    }

    /// The notes of meeting `meeting` (task T558); `None` when they are still at version `known`.
    pub fn notes(&mut self, meeting: u64, known: u64) -> Result<Option<Notes>, LabError> {
        self.chat.notes(meeting, known, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Save `text` as the notes of meeting `meeting`, in the place of version `version` (task T558).
    pub fn save_notes(&mut self, meeting: u64, version: u64, text: &str) -> Result<u64, LabError> {
        self.chat.save_notes(meeting, version, text, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server tells who came to a meeting (task T557).
    pub fn attendance_offered(&self) -> bool {
        self.chat.attendance_offered()
    }

    /// Who came to meeting `meeting`, and when (task T557).
    pub fn attendance(&mut self, meeting: u64) -> Result<crewcraft_proto::attendance::Attendance, LabError> {
        self.chat.attendance(meeting, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Join meeting `meeting`'s call (task T370b); returns the call's id.
    pub fn meeting_join(&mut self, meeting: u64) -> Result<u64, LabError> {
        if meeting == 0 {
            return Err(LabError::Usage);
        }
        self.chat.meeting_request(Request::MeetingJoin { meeting }, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server agreed to continuing archived conversations (task T352).
    pub fn continues(&self) -> bool {
        self.chat.continues()
    }

    /// Continue the archive room `archive` as an active conversation (task T352): the room it continues in, the same
    /// room every time.
    pub fn continue_archive(&mut self, archive: &str) -> Result<String, LabError> {
        if !valid_room(archive) {
            return Err(LabError::Usage);
        }
        self.chat.continue_archive(archive, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server agreed to making rooms (task T317).
    pub fn creates_rooms(&self) -> bool {
        self.chat.creates_rooms()
    }

    /// The people with an account whose address contains `query`, 0 to `request::MAX_QUERY` bytes (task T317).
    pub fn find_people(&mut self, query: &str) -> Result<FoundPeople, LabError> {
        if query.len() > crewcraft_proto::request::MAX_QUERY {
            return Err(LabError::Usage);
        }
        self.chat.find_people(query, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Make a group room named `name` with `people`, and return it (task T317). The server cleans and checks the name.
    pub fn create_room(&mut self, name: &str, people: &[String]) -> Result<String, LabError> {
        if name.is_empty() || name.len() > MAX_ROOM_NAME || people.len() > MAX_ROOM_PEOPLE {
            return Err(LabError::Usage);
        }
        self.chat.create_room(name, people, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server opens direct messages (task T318), and finds the people to open one with.
    pub fn opens_directs(&self) -> bool {
        self.chat.directs() && self.chat.creates_rooms()
    }

    /// The rooms of the last room list, and those opened since, that are direct messages, and with whom: an empty person is the reader's own
    /// notes (task T318).
    pub fn direct_people(&self) -> &std::collections::BTreeMap<String, String> {
        self.chat.direct_people()
    }

    /// Find or make the direct message with `person`, or, for an empty `person`, one's own notes (task T318).
    pub fn open_direct(&mut self, person: &str) -> Result<String, LabError> {
        if person.len() > crewcraft_proto::request::MAX_AUTHOR {
            return Err(LabError::Usage);
        }
        self.chat.open_direct(person, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether the server lists and changes who is in a room (task T319a).
    pub fn manages_members(&self) -> bool {
        self.chat.manages_members()
    }

    /// The people in `room` and their roles (task T319a).
    pub fn list_members(&mut self, room: &str) -> Result<Members, LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        self.chat.list_members(room, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Whether single members can be let post where only admins may (task T540).
    pub fn allows_posters(&self) -> bool {
        self.chat.allows_posters()
    }

    /// Those of the room whose members were listed last.
    pub fn posters(&self) -> &[String] {
        self.chat.posters()
    }

    /// Make one `change` to `person` in `room`, who had the role `seen` when last listed (task T319a): add them, remove
    /// them (one's own address: leave), give them another role, or say whether they are let post (task T540). Returns the cursor of the line the change wrote.
    pub fn change_member(&mut self, room: &str, person: &str, change: MemberChange, seen: MemberRole) -> Result<u64, LabError> {
        if !valid_room(room) || person.is_empty() || person.len() > crewcraft_proto::request::MAX_AUTHOR {
            return Err(LabError::Usage);
        }
        self.chat.change_member(room, person, change, seen, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Stop following `room`, which the person is no longer in, and drop what was kept of it (task T319a).
    pub fn forget_room(&mut self, room: &str) {
        self.chat.forget_room(room);
    }

    /// Whether the server names rooms and takes a new name or topic for one (task T319c).
    pub fn describes_rooms(&self) -> bool {
        self.chat.describes_rooms()
    }

    /// The name and the topic (empty: none) of each room of the last room list (task T319c).
    pub fn room_details(&self) -> &std::collections::BTreeMap<String, (String, String)> {
        self.chat.room_details()
    }

    /// Whether a room can be archived and restored (task T509).
    pub fn archives_rooms(&self) -> bool {
        self.chat.archives_rooms()
    }

    /// The rooms of the last room list that somebody archived (task T509).
    pub fn archived_rooms(&self) -> &std::collections::BTreeSet<String> {
        self.chat.archived_rooms()
    }

    /// Whether a room can say who writes in it (task T521).
    pub fn sets_posting(&self) -> bool {
        self.chat.sets_posting()
    }

    /// The rooms of the last room list where not everyone can write (task T521).
    pub fn posting(&self) -> &std::collections::BTreeMap<String, crewcraft_proto::posting::Rule> {
        self.chat.posting()
    }

    /// Whether the server says how long rooms keep their messages (task T639).
    pub fn says_how_long(&self) -> bool {
        self.chat.says_how_long()
    }

    /// The rooms of the last room list that keep their messages for some days only, and for how many (task T639).
    pub fn kept_rooms(&self) -> &std::collections::BTreeMap<String, u32> {
        self.chat.kept_rooms()
    }

    /// Whether the server has teams (task T533).
    pub fn teams_offered(&self) -> bool {
        self.chat.has_teams()
    }

    /// The teams the person is in, with their channels, as the last room list had them (task T533).
    pub fn teams(&self) -> &[crewcraft_proto::teams::Team] {
        self.chat.teams()
    }

    /// How `room` stands in a team, as the last room list had it: `None` for a room of no team (task T533).
    pub fn channel_kind(&self, room: &str) -> Option<crewcraft_proto::teams::ChannelKind> {
        self.team_of(room)?.channels.iter().find(|(channel, _)| channel == room).map(|(_, kind)| *kind)
    }

    /// The team that `room` is a channel of, as the last room list had it (task T533).
    pub fn team_of(&self, room: &str) -> Option<&crewcraft_proto::teams::Team> {
        self.teams().iter().find(|team| team.channels.iter().any(|(channel, _)| channel == room))
    }

    /// Whether a channel can be shared by several teams (task T539).
    pub fn shares_channels(&self) -> bool {
        self.chat.shares_channels()
    }

    /// Whether a new team can start with the channels of another (task T556).
    pub fn makes_teams_like(&self) -> bool {
        self.chat.makes_teams_like()
    }

    /// The person's channels that are, as the last room list had them (task T539).
    pub fn shared_channels(&self) -> &[crewcraft_proto::teams::SharedChannel] {
        self.chat.shared_channels()
    }

    /// Make a team or a channel, rename a team, or share a channel (task T539): the room that was made, if one was (task
    /// T533).
    pub fn team(&mut self, ask: &crewcraft_proto::teams::TeamAsk) -> Result<Option<String>, LabError> {
        use crewcraft_proto::teams::TeamAsk;
        let name = match ask {
            TeamAsk::Create { name, .. } | TeamAsk::CreateLike { name, .. } | TeamAsk::AddChannel { name, .. } | TeamAsk::Rename { name, .. } => name,
            TeamAsk::Share { room, team, .. } if valid_room(room) => team,
            TeamAsk::Share { .. } => return Err(LabError::Usage),
        };
        let people = if let TeamAsk::Create { people, .. } | TeamAsk::CreateLike { people, .. } = ask { people.len() } else { 0 };
        if name.is_empty() || name.len() > MAX_ROOM_NAME || people > MAX_ROOM_PEOPLE {
            return Err(LabError::Usage);
        }
        self.chat.team(ask, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Give `room` the name or the topic `text`; an empty topic removes it (task T319c). Returns the cursor of the line
    /// the change wrote.
    pub fn describe_room(&mut self, room: &str, what: crewcraft_proto::room_details::Detail, text: &str) -> Result<u64, LabError> {
        let (least, most) = what.bounds();
        if !valid_room(room) || !(least..=most).contains(&text.len()) {
            return Err(LabError::Usage);
        }
        self.chat.describe_room(room, what, text, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The lines in `room` that link back to the archives it continues, by cursor: `(cursor, archive, text)`, as the
    /// server pushed them (task T352).
    pub fn continued_lines(&mut self, room: &str) -> Vec<(u64, String, String)> {
        let Some(view) = self.chat.view(room) else { return Vec::new() };
        view.continued_lines().iter().map(|(cursor, line)| (*cursor, line.archive.clone(), line.text.clone())).collect()
    }

    /// For an archive room, its imported messages' original times by cursor (task T350d2); `None` for any other room.
    pub fn archive(&mut self, room: &str) -> Option<Vec<(u64, u64)>> {
        let view = self.chat.view(room)?;
        view.archived().then(|| view.sent_times().iter().map(|(cursor, ms)| (*cursor, *ms)).collect())
    }

    /// When each loaded message of `room` was sent, by cursor (Unix milliseconds, task T439). Empty from a server that
    /// does not say.
    pub fn sent_times(&mut self, room: &str) -> Vec<(u64, u64)> {
        self.chat.view(room).map(|view| view.sent_times().iter().map(|(cursor, ms)| (*cursor, *ms)).collect()).unwrap_or_default()
    }

    /// Each reply's parent in `room`, by the reply's cursor, as the server pushed them (task T340b).
    pub fn parents(&mut self, room: &str) -> BTreeMap<u64, u64> {
        self.chat.view(room).map(|view| view.parents().clone()).unwrap_or_default()
    }

    /// What each quote reply in `room` quotes, by the reply's cursor (task T342b).
    pub fn quotes(&mut self, room: &str) -> Vec<(u64, crewcraft_client_core::room_view::QuoteLine)> {
        self.chat.view(room).map(|view| view.quotes().iter().map(|(cursor, quote)| (*cursor, quote.clone())).collect()).unwrap_or_default()
    }

    /// The files each message in `room` carries, as the server pushed them (task T330e).
    pub fn attachments(&mut self, room: &str) -> BTreeMap<u64, Vec<AttachedFile>> {
        self.chat.view(room).map(|view| view.attachments().clone()).unwrap_or_default()
    }

    pub fn edit(&mut self, room: &str, target: u64, text: &str) -> Result<u64, LabError> {
        if !valid_room(room) || target == 0 {
            return Err(LabError::Usage);
        }
        self.chat.edit(room, target, text, 0, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    pub fn delete(&mut self, room: &str, target: u64) -> Result<u64, LabError> {
        if !valid_room(room) || target == 0 {
            return Err(LabError::Usage);
        }
        self.chat.delete(room, target, 0, 0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// Ask the server to answer, which keeps an idle connection open.
    pub fn ping(&mut self) -> Result<(), LabError> {
        self.chat.ping(0, Instant::now() + OPERATION_TIMEOUT).map_err(LabError::Chat)
    }

    /// The rooms the signed-in person is a member of, sorted, or `None` when the server is too old to list them (it did
    /// not agree to `FEATURE_LIST_ROOMS` in the handshake; nothing is sent then).
    pub fn list_rooms(&mut self) -> Result<Option<Vec<String>>, LabError> {
        if !self.chat.lists_rooms() {
            return Ok(None);
        }
        self.chat.list_rooms(0, Instant::now() + OPERATION_TIMEOUT).map(Some).map_err(LabError::Chat)
    }

    /// The bytes the person's files take and their quota (task T332b); `None` when the server keeps no files.
    pub fn storage_use(&mut self) -> Result<Option<(u64, u64)>, LabError> {
        if !self.chat.files() {
            return Ok(None);
        }
        self.chat.storage_use(0, Instant::now() + OPERATION_TIMEOUT).map(Some).map_err(LabError::Chat)
    }

    /// The files in the person's rooms (task T331b); `None` when the server does not list files.
    pub fn list_files(&mut self) -> Result<Option<Vec<crewcraft_proto::request::ListedFile>>, LabError> {
        if !self.chat.lists_files() {
            return Ok(None);
        }
        self.chat.list_files(0, Instant::now() + OPERATION_TIMEOUT).map(Some).map_err(LabError::Chat)
    }

    /// The messages the person can read that match `query`, newest first (task T320c). `None` when the server did not
    /// agree to `FEATURE_SEARCH` (nothing is sent then). `query` must be 1 to `request::MAX_QUERY` bytes.
    pub fn search(&mut self, query: &str) -> Result<Option<Vec<SearchHit>>, LabError> {
        if query.is_empty() || query.len() > crewcraft_proto::request::MAX_QUERY {
            return Err(LabError::Usage);
        }
        if !self.chat.searches() {
            return Ok(None);
        }
        self.chat.search(query, 0, Instant::now() + OPERATION_TIMEOUT).map(Some).map_err(LabError::Chat)
    }

    /// Fetch the room's events after the cursor already held and return the acknowledged head and the whole room as
    /// it is drawn.
    pub fn sync(&mut self, room: &str) -> Result<(u64, Vec<Shown>), LabError> {
        if !valid_room(room) {
            return Err(LabError::Usage);
        }
        let direct = self.chat.direct_people().contains_key(room);
        let head = self.chat.sync(room, direct, 0, 0, Instant::now() + SYNC_TIMEOUT).map_err(LabError::Chat)?;
        let lines = self.chat.view(room).ok_or(LabError::MissingTimeline)?.shown();
        Ok((head, lines))
    }
}
