//! Synchronous chat over an already verified, enrolled device connection. Task T215.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use crewcraft_client_core::client::{Client, ClientEvent};
use crewcraft_client_core::guest::{GuestRequest, GuestRequestError};
use crewcraft_client_core::notify::Settings;
use crewcraft_client_core::requests::Reply as RequestReply;
use crewcraft_client_core::room_view::{CurrentWindow, GuestLobbyState, Importance, RoomView, Unloaded};
use crewcraft_client_core::session::{ClientSession, Phase, SessionError};
use crewcraft_proto::activity::{ActivityFilter, ActivityKind, ActivitySnapshot};
use crewcraft_proto::administration::{AdminAct, AdminAnswer};
use crewcraft_proto::answers::{AnswerAct, Answered};
use crewcraft_proto::attendance::Attendance;
use crewcraft_proto::call_acts::{CallAct, CallNow};
use crewcraft_proto::call_history::PastCall;
use crewcraft_proto::call_report::CallReport;
use crewcraft_proto::call_roles::MeetingRoles;
use crewcraft_proto::devices::{EndDevice, OwnDevice};
use crewcraft_proto::directory::{DirectoryAnswer, DirectoryAsk};
use crewcraft_proto::find::{Ask, Found};
use crewcraft_proto::frame::{self, ReceivedFrame};
use crewcraft_proto::free_times::{Everybody, TimesAsk};
use crewcraft_proto::guest::{GuestDecision, GuestLobby, GuestMeetingChange, GuestPlace, GuestReply};
use crewcraft_proto::handshake::Hello;
use crewcraft_proto::later::{Act, Draft, Repeat, Waiting};
use crewcraft_proto::library_shares;
use crewcraft_proto::link_previews::Looked;
use crewcraft_proto::meeting::{Meeting, MeetingPage};
use crewcraft_proto::meeting_notes::{Notes, NotesAsk};
use crewcraft_proto::members::{MemberChange, MemberRole, Members};
use crewcraft_proto::message::{CodecError, MAX_NAME};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::people_groups::Group;
use crewcraft_proto::pictures::{PictureAnswer, PictureAsk};
use crewcraft_proto::polls::{Answer, NewPoll};
use crewcraft_proto::presence::{Absence, Choice, MAX_STATUS_MINUTES, Presence, valid_text};
use crewcraft_proto::reaction::Reaction;
use crewcraft_proto::receipts::Receipts;
use crewcraft_proto::reports::{Handle, Reports};
use crewcraft_proto::request::{
    FEATURE_ACTIVITY, FEATURE_CALLS, FEATURE_CONTINUE, FEATURE_FILE_LIST, FEATURE_FILES, FEATURE_GAP_REPLAY, FEATURE_LIST_ROOMS,
    FEATURE_OLDER_MESSAGES, FEATURE_PINS_SAVED, FEATURE_REACTIONS, FEATURE_READ_STATE, FEATURE_SEARCH, FEATURE_THREADS, MAX_SAVED_PAGE, Request,
    Response, SavedMessage, SavedPage, SearchHit, WindowFrom,
};
use crewcraft_proto::rules::Barred;
use crewcraft_proto::sections::Section;
use crewcraft_proto::series::{Occurrence, SeriesAct};
use crewcraft_proto::server_look::{LookHash, ServerLook};
use crewcraft_proto::signin::{self, Opening, SignIn};
use crewcraft_proto::stickers::{Sticker, StickerAsk};
use crewcraft_proto::tabs::{TabAsk, Tabs};
use crewcraft_proto::venues::{VenueAnswer, VenueAsk};
use crewcraft_proto::versions::EarlierVersion;
use crewcraft_proto::work_hours::{AllHours, Hours, HoursAsk};
use crewcraft_ui_model::administration::{Administered, Invited};
use zeroize::Zeroizing;

use crate::server_endpoint::ServerEndpoint;
use crate::service_cli::E_BAD_FILE;

/// The most earlier versions of one message the app reads (task T479).
const MAX_VERSIONS: usize = 96;
const SIGN_IN_REPLY_LIMIT: usize = 1 + signin::TOKEN_LEN;
/// The largest `ExternalStart` reply (task T611g): issuer, client id, authorization endpoint and nonce, each with a
/// `u16` length.
const EXTERNAL_START_LIMIT: usize =
    1 + 2 + signin::MAX_URL_BYTES + 2 + signin::MAX_CLIENT_ID_BYTES + 2 + signin::MAX_URL_BYTES + 2 + signin::TOKEN_LEN;
const WELCOME_LIMIT: usize = 9 + MAX_NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatError {
    Io(io::ErrorKind),
    SignInProtocol,
    SignInRefused,
    HandshakeRefused,
    Session(SessionError),
    Request(CodecError),
    Rejected(u16),
    Closed,
    /// An out-of-order event or a head behind the local cursor requires resync.
    HistoryGap {
        reached: u64,
        head: u64,
    },
    /// The stream stopped or the deadline expired before the advertised head arrived.
    SyncIncomplete {
        reached: u64,
        head: u64,
        reason: io::ErrorKind,
    },
    /// The server did not agree to the feature this request needs (an older server); nothing was sent.
    Unsupported,
    /// The server's room list did not match the count its answer announced; the connection is closed.
    UnexpectedResponse,
}

/// What the client offers once it is signed in (its hello and notification settings), and the time allowed: each frame,
/// and the whole opening.
pub struct Negotiation {
    pub hello: Hello,
    pub settings: Settings,
    pub frame_timeout: Duration,
    pub deadline: Instant,
}

pub struct ChatSession<S, D> {
    stream: S,
    set_deadline: D,
    frame_timeout: Duration,
    session: ClientSession,
    closed: bool,
    /// The session token the server returned; it resumes this session later (task T240). Wiped on drop.
    token: Zeroizing<String>,
    activity_position: (u64, u64),
    /// Each room's meeting lines, by cursor, as `author text` (task T370b2).
    meeting_lines: std::collections::BTreeMap<String, std::collections::BTreeMap<u64, String>>,
    /// How many meeting lines this session has seen, so a calendar knows when to ask again (task T370b2).
    meeting_changes: u64,
    /// The direct messages among the rooms last listed: by room, the other person, or nobody (task T318).
    direct_people: std::collections::BTreeMap<String, String>,
    /// The mark on what is posted next (task T441).
    marking: Option<Importance>,
    /// The last media server address with this device's credential, and the last answer to an offer, each with the
    /// request it belongs to (task T451). They come after the reply, so the request that follows brings them.
    media: Option<(u32, String, Vec<u8>)>,
    answer: Option<(u32, String)>,
    /// The name and the topic of each room last listed (task T319c).
    room_details: std::collections::BTreeMap<String, (String, String)>,
    archived_rooms: std::collections::BTreeSet<String>,
    /// The rooms last listed where not everyone can write (task T521).
    posting: std::collections::BTreeMap<String, crewcraft_proto::posting::Rule>,
    /// The rooms of the last room list that keep their messages for some days only (task T639).
    kept_rooms: std::collections::BTreeMap<String, u32>,
    /// `posters` of the room whose members were listed last (task T540).
    posters: Vec<String>,
    /// The person's teams (task T533).
    teams: Vec<crewcraft_proto::teams::Team>,
    /// Which of their channels are shared by several teams (task T539).
    shared: Vec<crewcraft_proto::teams::SharedChannel>,
    /// The second set of features both sides know (task T443; `crewcraft_proto::more`).
    more: u64,
}

impl<S: Read + Write, D: FnMut(&mut S, Instant)> ChatSession<S, D> {
    /// The stream has already authenticated both peers. `set_deadline` must enforce one absolute
    /// cutoff across all I/O for a frame. The same operation deadline covers sign-in and negotiation.
    pub fn connect(
        stream: S,
        set_deadline: D,
        credentials: &SignIn<'_>,
        hello: Hello,
        settings: Settings,
        frame_timeout: Duration,
        deadline: Instant,
    ) -> Result<Self, ChatError> {
        let opening = Opening::SignIn(SignIn { email: credentials.email, password: credentials.password, code: credentials.code });
        Self::open(stream, set_deadline, &opening, credentials.email, Negotiation { hello, settings, frame_timeout, deadline })
    }

    /// As `connect`, but reopening the session `token` belongs to instead of signing in (task T240). A token the server
    /// no longer accepts is `SignInRefused`.
    pub fn resume(stream: S, set_deadline: D, email: &str, token: &str, negotiation: Negotiation) -> Result<Self, ChatError> {
        Self::open(stream, set_deadline, &Opening::Resume { token }, email, negotiation)
    }

    /// As `connect`, but finishing a sign-in through the server's external identity provider (task T611g): the code
    /// from the loopback redirect, the PKCE verifier and that redirect URI. A refusal is `SignInRefused`.
    pub fn finish_external(
        stream: S,
        set_deadline: D,
        email: &str,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
        negotiation: Negotiation,
    ) -> Result<Self, ChatError> {
        let opening = Opening::FinishExternal { code, verifier, redirect_uri };
        Self::open(stream, set_deadline, &opening, email, negotiation)
    }

    /// The session token, for a later `resume`. A secret: keep it as the device record is kept, never in a log.
    pub fn token(&self) -> &str {
        &self.token
    }

    fn open(stream: S, set_deadline: D, opening: &Opening<'_>, email: &str, negotiation: Negotiation) -> Result<Self, ChatError> {
        let Negotiation { hello, settings, frame_timeout, deadline } = negotiation;
        let versions = hello.min_version..=hello.max_version;
        let supported_features = hello.features;
        let client = Client::new(email, settings);
        let mut chat = Self {
            stream,
            set_deadline,
            frame_timeout,
            session: ClientSession::new(hello, client),
            closed: false,
            token: Zeroizing::default(),
            activity_position: (0, 0),
            meeting_lines: std::collections::BTreeMap::new(),
            meeting_changes: 0,
            direct_people: std::collections::BTreeMap::new(),
            marking: None,
            media: None,
            answer: None,
            room_details: std::collections::BTreeMap::new(),
            archived_rooms: std::collections::BTreeSet::new(),
            posting: std::collections::BTreeMap::new(),
            kept_rooms: std::collections::BTreeMap::new(),
            posters: Vec::new(),
            teams: Vec::new(),
            shared: Vec::new(),
            more: 0,
        };
        chat.token = chat.authenticate(opening, deadline)?;

        let hello = chat.session.start().map_err(ChatError::Session)?;
        chat.write_frame(&hello, deadline)?;
        let reply = chat.read_frame(WELCOME_LIMIT, deadline)?;
        chat.session.receive(reply.as_bytes(), 0, 0).map_err(ChatError::Session)?;
        match chat.session.phase() {
            Phase::Open { version, features } if versions.contains(&version) && features & !supported_features == 0 => {}
            _ => return Err(ChatError::HandshakeRefused),
        }
        // The second set of features, before anything else is asked (task T443).
        if chat.features() & crewcraft_proto::request::FEATURE_MORE != 0 {
            let known = crewcraft_proto::more::ALL;
            chat.more = chat.request(Request::MoreFeatures { features: known }, 0, 0, deadline)? & known;
        }
        Ok(chat)
    }

    /// Send one post and return only its matched server acknowledgement. A transport failure
    /// after dispatch leaves the result unknown. The runtime does not retry a write.
    pub fn post(&mut self, room: &str, text: &str, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<u64, ChatError> {
        self.request(Request::Post { room: room.to_owned(), text: text.to_owned() }, now_ms, local_minute, deadline)
    }

    pub fn edit(&mut self, room: &str, target: u64, text: &str, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<u64, ChatError> {
        self.request(Request::Edit { room: room.to_owned(), target, text: text.to_owned() }, now_ms, local_minute, deadline)
    }

    pub fn delete(&mut self, room: &str, target: u64, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<u64, ChatError> {
        self.request(Request::Delete { room: room.to_owned(), target }, now_ms, local_minute, deadline)
    }

    /// The features both sides agreed on in the handshake (`handshake::Hello::features`).
    pub fn features(&self) -> u32 {
        match self.session.phase() {
            Phase::Open { features, .. } => features,
            _ => 0,
        }
    }

    /// Whether the server agreed to `ListRooms` (`request::FEATURE_LIST_ROOMS`).
    pub fn lists_rooms(&self) -> bool {
        self.features() & FEATURE_LIST_ROOMS != 0
    }

    /// The rooms the signed-in person is a member of, as the server lists them. `Unsupported`, with nothing sent, when
    /// the server did not agree to `FEATURE_LIST_ROOMS`. The answer announces how many rooms follow; a room list of
    /// another length is `UnexpectedResponse` and closes the session. Where direct messages were agreed on, which of them
    /// are such rooms follows, and `direct_people` has it (task T318). Where room details were agreed on, each room's
    /// name and topic follow, and `room_details` has them (task T319c); `archived_rooms` (task T509) and
    /// `posting` (task T521), `kept_rooms` (task T639) and `teams` (task T533), with `shared_channels` (task T539), likewise.
    pub fn list_rooms(&mut self, now_ms: u64, deadline: Instant) -> Result<Vec<String>, ChatError> {
        if !self.lists_rooms() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::ListRooms, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        let mut listed = None;
        let mut among = (!self.directs()).then(Vec::new);
        let mut details = (!self.describes_rooms()).then(Vec::new);
        let mut archived = (!self.archives_rooms()).then(Vec::new);
        let mut posting = (!self.sets_posting()).then(Vec::new);
        let mut kept = (!self.says_how_long()).then(Vec::new);
        let mut teams = (!self.has_teams()).then(Vec::new);
        let mut shared = (!self.shares_channels()).then(Vec::new);
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                match event {
                    ClientEvent::Rooms { id: answered, rooms } if answered == id => {
                        if u64::try_from(rooms.len()).ok() != Some(count) {
                            self.closed = true;
                            return Err(ChatError::UnexpectedResponse);
                        }
                        listed = Some(rooms);
                    }
                    ClientEvent::Directs { id: answered, directs } if answered == id => among = Some(directs),
                    ClientEvent::RoomDetails { id: answered, rooms } if answered == id => details = Some(rooms),
                    ClientEvent::ArchivedRooms { id: answered, rooms } if answered == id => archived = Some(rooms),
                    ClientEvent::Posting { id: answered, rooms } if answered == id => posting = Some(rooms),
                    ClientEvent::KeptRooms { id: answered, rooms } if answered == id => kept = Some(rooms),
                    ClientEvent::Teams { id: answered, teams: listed } if answered == id => teams = Some(listed),
                    ClientEvent::SharedChannels { id: answered, channels } if answered == id => shared = Some(channels),
                    _ => {}
                }
            }
            let teams_known = teams.is_some() && shared.is_some();
            let rules_known = archived.is_some() && posting.is_some() && kept.is_some();
            if listed.is_some() && among.is_some() && details.is_some() && rules_known && teams_known {
                self.teams = teams.unwrap_or_default();
                self.shared = shared.unwrap_or_default();
                self.posting = posting.unwrap_or_default().into_iter().collect();
                self.kept_rooms = kept.unwrap_or_default().into_iter().collect();
                self.archived_rooms = archived.unwrap_or_default().into_iter().collect();
                self.direct_people = among.unwrap_or_default().into_iter().map(|direct| (direct.room, direct.person)).collect();
                self.room_details = details.unwrap_or_default().into_iter().map(|detail| (detail.room, (detail.name, detail.topic))).collect();
                return Ok(listed.unwrap_or_default());
            }
        }
    }

    /// Whether the server agreed to direct messages (`request::FEATURE_DIRECT`, task T318).
    pub fn directs(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_DIRECT != 0
    }

    /// The direct messages among the rooms last listed and those opened since, and with whom; an empty person is the
    /// reader's own notes.
    pub fn direct_people(&self) -> &std::collections::BTreeMap<String, String> {
        &self.direct_people
    }

    /// Whether the server agreed to `Search` (`request::FEATURE_SEARCH`, task T320c).
    pub fn searches(&self) -> bool {
        self.features() & FEATURE_SEARCH != 0
    }

    /// Whether the server agreed to the file list (`request::FEATURE_FILE_LIST`, task T331b).
    pub fn lists_files(&self) -> bool {
        self.features() & FEATURE_FILE_LIST != 0
    }

    /// The files on messages in the signed-in person's rooms, as the server lists them (task T331b). `Unsupported`,
    /// with nothing sent, without the feature; a files frame of another length than the answer said closes the session.
    pub fn list_files(&mut self, now_ms: u64, deadline: Instant) -> Result<Vec<crewcraft_proto::request::ListedFile>, ChatError> {
        if !self.lists_files() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::ListFiles, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Files { id: answered, files } = event
                    && answered == id
                {
                    if u64::try_from(files.len()).ok() != Some(count) {
                        self.closed = true;
                        return Err(ChatError::UnexpectedResponse);
                    }
                    return Ok(files);
                }
            }
        }
    }

    /// The messages the signed-in person can read that match `query`, newest first, as the server finds them (task
    /// T320c). `Unsupported`, with nothing sent, when the server did not agree to `FEATURE_SEARCH`. The answer counts
    /// the hits that follow; a hits frame of another length is `UnexpectedResponse` and closes the session.
    pub fn search(&mut self, query: &str, now_ms: u64, deadline: Instant) -> Result<Vec<SearchHit>, ChatError> {
        if !self.searches() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::Search { query: query.to_owned() }, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Hits { id: answered, hits } = event
                    && answered == id
                {
                    if u64::try_from(hits.len()).ok() != Some(count) {
                        self.closed = true;
                        return Err(ChatError::UnexpectedResponse);
                    }
                    return Ok(hits);
                }
            }
        }
    }

    /// Whether the server agreed to files (`request::FEATURE_FILES`, task T330e).
    pub fn files(&self) -> bool {
        self.features() & FEATURE_FILES != 0
    }

    /// Start an upload (task T330e) and return its id: `UploadBegin`, then the id frame.
    pub fn upload_begin(
        &mut self,
        room: &str,
        name: &str,
        size: u64,
        sha256: [u8; 32],
        now_ms: u64,
        deadline: Instant,
    ) -> Result<[u8; 16], ChatError> {
        self.files_only()?;
        let request = Request::UploadBegin { room: room.to_owned(), name: name.to_owned(), size, sha256 };
        self.exchange_with_id(request, now_ms, deadline)
    }

    /// Send one chunk of an upload; returns how many bytes the server has received so far.
    pub fn upload_chunk(&mut self, upload: [u8; 16], offset: u64, bytes: Vec<u8>, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        self.files_only()?;
        self.request(Request::UploadChunk { upload, offset, bytes }, now_ms, 0, deadline)
    }

    /// Finish an upload and return the new file's id: `UploadFinish`, then the id frame.
    pub fn upload_finish(&mut self, upload: [u8; 16], now_ms: u64, deadline: Instant) -> Result<[u8; 16], ChatError> {
        self.files_only()?;
        self.exchange_with_id(Request::UploadFinish { upload }, now_ms, deadline)
    }

    /// Post `text` with `files` (task T330e); returns the message's cursor.
    pub fn post_files(&mut self, room: &str, text: &str, files: Vec<[u8; 16]>, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        self.files_only()?;
        self.request(Request::PostFiles { room: room.to_owned(), text: text.to_owned(), files }, now_ms, 0, deadline)
    }

    /// Up to `length` bytes of file `file` from `offset` (task T330e): `Download`, then the bytes frame, whose length
    /// must be the one the answer announced.
    pub fn download(&mut self, file: [u8; 16], offset: u64, length: u32, now_ms: u64, deadline: Instant) -> Result<Vec<u8>, ChatError> {
        self.files_only()?;
        self.bytes_of(Request::Download { file, offset, length }, now_ms, deadline)
    }

    /// Ask `request`, which is answered as a download is.
    fn bytes_of(&mut self, request: Request, now_ms: u64, deadline: Instant) -> Result<Vec<u8>, ChatError> {
        let (id, count) = match self.exchange(request, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Bytes { id: answered, data } = event
                    && answered == id
                {
                    if u64::try_from(data.len()).ok() != Some(count) {
                        self.closed = true;
                        return Err(ChatError::UnexpectedResponse);
                    }
                    return Ok(data);
                }
            }
        }
    }

    /// Whether the server agreed to threads (`request::FEATURE_THREADS`, task T340b).
    pub fn threads(&self) -> bool {
        self.features() & FEATURE_THREADS != 0
    }

    /// Whether the server agreed to quote replies (`request::FEATURE_QUOTES`, task T342b).
    pub fn quotes(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_QUOTES != 0
    }

    /// Whether the server says who is in a room and knows every mention the app can write: of everyone, and of a whole
    /// address (`request::FEATURE_MENTIONS`, task T442).
    pub fn offers_mentions(&self) -> bool {
        self.manages_members() && self.features() & crewcraft_proto::request::FEATURE_MENTIONS != 0
    }

    /// Whether the server agreed to important and urgent messages (`request::FEATURE_IMPORTANCE`, task T441).
    pub fn marks(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_IMPORTANCE != 0
    }

    /// The mark every message gets that is posted from here on, until this is called again (task T441). Without the feature
    /// such a post is `Unsupported`.
    pub fn mark_next(&mut self, importance: Option<Importance>) {
        self.marking = importance;
    }

    /// Whether the server agreed to forwarding (`request::FEATURE_FORWARD`, task T440).
    pub fn forwards(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_FORWARD != 0
    }

    /// Whether the server agreed to calls (`request::FEATURE_CALLS`, task T360a2).
    pub fn calls(&self) -> bool {
        self.features() & FEATURE_CALLS != 0
    }

    /// A call request (`CallStart`, `CallJoin`, `CallHeartbeat`, `CallLeave`; task T360a2); returns the call id.
    /// `Unsupported` without the feature.
    pub fn call_request(&mut self, request: Request, deadline: Instant) -> Result<u64, ChatError> {
        if !self.calls() {
            return Err(ChatError::Unsupported);
        }
        self.request(request, 0, 0, deadline)
    }

    /// Whether the server agreed to give this device a place on its media server (`request::FEATURE_MEDIA`, task T451).
    pub fn call_media_offered(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_MEDIA != 0
    }

    /// The media server's address and a fresh credential for `call` of `room`, which this person is in (task T451):
    /// joining it again brings them. `None` when the server could not issue one now, `Unsupported` without the feature.
    pub fn call_media(&mut self, room: &str, call: u64, deadline: Instant) -> Result<Option<(String, Vec<u8>)>, ChatError> {
        if !self.call_media_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::CallJoin { room: room.to_owned(), call }, deadline)?;
        self.ping(0, deadline)?;
        Ok(self.media.take().filter(|(of, ..)| *of == id).map(|(_, address, credential)| (address, credential)))
    }

    /// The media server's answer to `offer`, sent with `credential` (task T451).
    pub fn call_offer(&mut self, room: &str, call: u64, credential: Vec<u8>, offer: String, deadline: Instant) -> Result<Option<String>, ChatError> {
        if !self.call_media_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::CallOffer { room: room.to_owned(), call, credential, offer }, deadline)?;
        self.ping(0, deadline)?;
        Ok(self.answer.take().filter(|(of, _)| *of == id).map(|(_, answer)| answer))
    }

    /// Send `request` and return its id once the server said yes.
    fn accepted(&mut self, request: Request, deadline: Instant) -> Result<u32, ChatError> {
        match self.exchange(request, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => Ok(id),
            (_, Response::Error { code, .. }) => Err(ChatError::Rejected(code)),
        }
    }

    /// Whether the server agreed to reactions (`request::FEATURE_REACTIONS`, task T341b).
    pub fn reactions(&self) -> bool {
        self.features() & FEATURE_REACTIONS != 0
    }

    /// Whether the server takes any emoji as a reaction, not only the six with a name (`more::ANY_REACTION`, task T643).
    pub fn any_reaction(&self) -> bool {
        self.reactions() && self.more & crewcraft_proto::more::ANY_REACTION != 0
    }

    /// Add (`on`) or take back a reaction on the message at `target` (task T341b); returns the reaction's cursor.
    /// `Unsupported` without the feature.
    pub fn react(&mut self, room: &str, target: u64, reaction: Reaction, on: bool, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.reactions() || (matches!(reaction, Reaction::Emoji(_)) && !self.any_reaction()) {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::React { room: room.to_owned(), target, reaction, on }, now_ms, 0, deadline)
    }

    /// Whether the server agreed to room pins and personal saved messages (T343).
    pub fn pins_saved(&self) -> bool {
        self.features() & FEATURE_PINS_SAVED != 0
    }

    /// Whether authoritative personal read state was negotiated (T344).
    pub fn read_states(&self) -> bool {
        self.features() & FEATURE_READ_STATE != 0
    }

    pub fn activities(&self) -> bool {
        self.features() & FEATURE_ACTIVITY != 0
    }

    /// One current-membership Activity result, correlated to its exact request and selected filter (T347).
    pub fn activity(&mut self, filter: ActivityFilter, now_ms: u64, deadline: Instant) -> Result<ActivitySnapshot, ChatError> {
        if !self.activities() {
            return Err(ChatError::Unsupported);
        }
        let (id, head) = match self.exchange(Request::ListActivity { filter }, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        let frame = self.read_frame(frame::MAX_FRAME, deadline)?;
        let (answered, snapshot) = crewcraft_proto::activity::decode_snapshot(frame.payload()).map_err(|_| {
            self.closed = true;
            ChatError::UnexpectedResponse
        })?;
        let wrong_filter = match filter {
            ActivityFilter::Badge => !snapshot.items.is_empty() || snapshot.more,
            ActivityFilter::Unread => snapshot.items.iter().any(|item| item.id <= snapshot.seen),
            ActivityFilter::Mentions => {
                let mentions = |kind| matches!(kind, ActivityKind::Message { mentioned: true, .. } | ActivityKind::Quote { mentioned: true });
                snapshot.items.iter().any(|item| !mentions(item.kind))
            }
            ActivityFilter::Saved => snapshot.items.iter().any(|item| matches!(item.kind, ActivityKind::MissedCall)),
            ActivityFilter::All => false,
        };
        if answered != id
            || snapshot.head != head
            || snapshot.head < self.activity_position.0
            || snapshot.seen < self.activity_position.1
            || wrong_filter
        {
            self.closed = true;
            return Err(ChatError::UnexpectedResponse);
        }
        self.activity_position = (snapshot.head, snapshot.seen);
        Ok(snapshot)
    }

    /// Acknowledge the displayed watermark only; the next list supplies confirmed counters and current rows.
    pub fn mark_activity_seen(&mut self, through: u64, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.activities() {
            return Err(ChatError::Unsupported);
        }
        let seen = self.request(Request::MarkActivitySeen { through }, now_ms, 0, deadline)?;
        if seen < through || seen < self.activity_position.1 {
            self.closed = true;
            return Err(ChatError::UnexpectedResponse);
        }
        self.activity_position = (self.activity_position.0.max(seen), seen);
        Ok(seen)
    }

    /// Rewind the read position to before `target`, or before the newest other person's message for zero (T344).
    pub fn mark_unread(&mut self, room: &str, target: u64, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.read_states() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::MarkUnread { room: room.to_owned(), target }, now_ms, 0, deadline)
    }

    /// Whether the server agreed to continuing archived conversations (`request::FEATURE_CONTINUE`, task T352).
    pub fn continues(&self) -> bool {
        self.features() & FEATURE_CONTINUE != 0
    }

    /// Whether the server agreed to meetings and the calendar (`request::FEATURE_MEETINGS`, task T370b).
    pub fn meetings(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_MEETINGS != 0
    }

    /// Both sides agreed to staff guest-lobby management (T370d).
    pub fn guest_meetings_offered(&self) -> bool {
        self.meetings() && self.features() & crewcraft_proto::request::FEATURE_GUEST_MEETINGS != 0
    }

    /// The lobby count received during the last room sync, including zero when access is lost.
    pub fn guest_lobby_state(&mut self, room: &str) -> Option<GuestLobbyState> {
        if self.closed || !self.guest_meetings_offered() {
            return None;
        }
        let view = self.view(room)?;
        if view.awaiting_guest_lobby_state() { None } else { view.guest_lobby_state().copied() }
    }

    /// Drop a room the worker only followed temporarily to observe its lobby.
    pub(crate) fn forget_guest_lobby_room(&mut self, room: &str) {
        self.session.client_mut().inbox_mut().unfollow(room);
    }

    /// Create a guest meeting or change a lobby setting. Only creation returns the private invite code.
    pub fn guest_save(&mut self, change: GuestMeetingChange, deadline: Instant) -> Result<GuestReply, ChatError> {
        self.guest_exchange(deadline, |session| GuestRequest::save(session, change, 0))
    }

    pub fn guest_list(&mut self, meeting: u64, deadline: Instant) -> Result<GuestLobby, ChatError> {
        self.guest_lobby_exchange(deadline, |session| GuestRequest::list(session, meeting, 0))
    }

    pub fn guest_close(&mut self, meeting: u64, revision: u64, deadline: Instant) -> Result<GuestLobby, ChatError> {
        self.guest_lobby_exchange(deadline, |session| GuestRequest::close(session, meeting, revision, 0))
    }

    /// Whether the server says where a guest link leads (`more::GUEST_LINKS`, task T370r).
    pub fn guest_links(&self) -> bool {
        self.guest_meetings_offered() && self.more & crewcraft_proto::more::GUEST_LINKS != 0
    }

    /// Where the open guest link of `meeting` leads.
    pub fn guest_place(&mut self, meeting: u64, deadline: Instant) -> Result<GuestPlace, ChatError> {
        if !self.guest_links() {
            return Err(ChatError::Unsupported);
        }
        match self.guest_exchange(deadline, |session| GuestRequest::place(session, meeting, 0))? {
            GuestReply::Place(place) => Ok(place),
            GuestReply::Created { .. } | GuestReply::Lobby(_) => Err(self.guest_error(GuestRequestError::Malformed)),
        }
    }

    pub fn guest_decide(
        &mut self,
        meeting: u64,
        guest: u64,
        revision: u64,
        decision: GuestDecision,
        deadline: Instant,
    ) -> Result<GuestLobby, ChatError> {
        self.guest_lobby_exchange(deadline, |session| GuestRequest::decide(session, meeting, guest, revision, decision, 0))
    }

    fn guest_lobby_exchange(
        &mut self,
        deadline: Instant,
        prepare: impl FnOnce(&mut ClientSession) -> Result<(GuestRequest, Vec<u8>), GuestRequestError>,
    ) -> Result<GuestLobby, ChatError> {
        match self.guest_exchange(deadline, prepare)? {
            GuestReply::Lobby(lobby) => Ok(lobby),
            GuestReply::Created { .. } | GuestReply::Place(_) => Err(self.guest_error(GuestRequestError::Malformed)),
        }
    }

    fn guest_exchange(
        &mut self,
        deadline: Instant,
        prepare: impl FnOnce(&mut ClientSession) -> Result<(GuestRequest, Vec<u8>), GuestRequestError>,
    ) -> Result<GuestReply, ChatError> {
        if self.closed {
            return Err(ChatError::Closed);
        }
        let (mut pending, bytes) = prepare(&mut self.session).map_err(|error| self.guest_error(error))?;
        self.write_frame(&bytes, deadline)?;
        loop {
            for event in self.receive_for(0, 0, deadline, Some(pending.id()))? {
                if let Some(reply) = pending.on_event(&event).map_err(|error| self.guest_error(error))? {
                    return Ok(reply);
                }
            }
        }
    }

    fn guest_error(&mut self, error: GuestRequestError) -> ChatError {
        match error {
            GuestRequestError::WrongPhase => {
                self.closed = true;
                ChatError::Closed
            }
            GuestRequestError::Unsupported => ChatError::Unsupported,
            GuestRequestError::Codec(error) => ChatError::Request(error),
            GuestRequestError::Refused { code, .. } => ChatError::Rejected(code),
            GuestRequestError::Malformed => {
                self.closed = true;
                ChatError::UnexpectedResponse
            }
        }
    }

    /// The meetings in the signed-in person's rooms that overlap `from_ms` to `to_ms`, UTC (task T370b): `MeetingList`,
    /// then the meetings frame, whose length must be the one the answer announced. `Unsupported` without the feature.
    pub fn meeting_list(&mut self, from_ms: u64, to_ms: u64, deadline: Instant) -> Result<MeetingPage, ChatError> {
        if !self.meetings() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::MeetingList { from_ms, to_ms }, 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        let page = self.meetings_frame(id, deadline)?;
        if u64::try_from(page.meetings.len()).ok() != Some(count) {
            self.closed = true;
            return Err(ChatError::UnexpectedResponse);
        }
        Ok(page)
    }

    /// Schedule (`save.meeting` 0) or edit a meeting (task T370b) and return it as the server saved it: `MeetingSave`,
    /// then the meetings frame holding that one meeting. A stale version is `Rejected(13)`, a conflict; nothing is
    /// resent. `Unsupported` without the feature.
    pub fn meeting_save(&mut self, save: Request, deadline: Instant) -> Result<Meeting, ChatError> {
        if !self.meetings() || !matches!(save, Request::MeetingSave { .. }) {
            return Err(ChatError::Unsupported);
        }
        let (id, saved) = match self.exchange(save, 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        let page = self.meetings_frame(id, deadline)?;
        match <[Meeting; 1]>::try_from(page.meetings) {
            Ok([meeting]) if meeting.id == saved => Ok(meeting),
            _ => {
                self.closed = true;
                Err(ChatError::UnexpectedResponse)
            }
        }
    }

    /// Cancel or join a meeting (`MeetingCancel`, `MeetingJoin`; task T370b): the new version, or the call's id.
    /// `Unsupported` without the feature.
    pub fn meeting_request(&mut self, request: Request, deadline: Instant) -> Result<u64, ChatError> {
        if !self.meetings() || !matches!(request, Request::MeetingCancel { .. } | Request::MeetingJoin { .. }) {
            return Err(ChatError::Unsupported);
        }
        self.request(request, 0, 0, deadline)
    }

    fn meetings_frame(&mut self, id: u32, deadline: Instant) -> Result<MeetingPage, ChatError> {
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Meetings { id: answered, page } = event
                    && answered == id
                {
                    return Ok(page);
                }
            }
        }
    }

    /// Continue the archive room `archive` (task T352) and return the room the conversation continues in: `Continue`,
    /// then the continued frame. `Unsupported`, with nothing sent, without the feature.
    pub fn continue_archive(&mut self, archive: &str, now_ms: u64, deadline: Instant) -> Result<String, ChatError> {
        if !self.continues() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Continue { archive: archive.to_owned() }, now_ms, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Continued { id: answered, room } = event
                    && answered == id
                {
                    return Ok(room);
                }
            }
        }
    }

    /// Whether the server agreed to making rooms (`request::FEATURE_CREATE_ROOMS`, task T317).
    pub fn creates_rooms(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_CREATE_ROOMS != 0
    }

    /// The people with an account whose address contains `query` (task T317): `FindPeople`, then the people frame.
    /// `Unsupported`, with nothing sent, without the feature. An answer that counts other people than it lists is
    /// `UnexpectedResponse` and closes the session.
    pub fn find_people(&mut self, query: &str, deadline: Instant) -> Result<FoundPeople, ChatError> {
        if !self.creates_rooms() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::FindPeople { query: query.to_owned() }, 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::People { id: answered, found } = event
                    && answered == id
                {
                    if u64::try_from(found.people.len()).ok() != Some(count) {
                        self.closed = true;
                        return Err(ChatError::UnexpectedResponse);
                    }
                    return Ok(found);
                }
            }
        }
    }

    /// Make a group room with `people` (task T317) and return it: `CreateRoom`, then the room frame. `Unsupported`, with
    /// nothing sent, without the feature.
    pub fn create_room(&mut self, name: &str, people: &[String], deadline: Instant) -> Result<String, ChatError> {
        if !self.creates_rooms() {
            return Err(ChatError::Unsupported);
        }
        self.room_made(Request::CreateRoom { name: name.to_owned(), people: people.to_vec() }, deadline)
    }

    /// Find or make the direct message with `person`, empty for one's own notes (task T318). `Unsupported`, with nothing
    /// sent, without the feature.
    pub fn open_direct(&mut self, person: &str, deadline: Instant) -> Result<String, ChatError> {
        if !self.directs() {
            return Err(ChatError::Unsupported);
        }
        let room = self.room_made(Request::OpenDirect { person: person.to_owned() }, deadline)?;
        self.direct_people.insert(room.clone(), person.to_owned());
        Ok(room)
    }

    /// Whether the server agreed to listing and changing who is in a room (`request::FEATURE_MEMBERS`, task T319a).
    pub fn manages_members(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_MEMBERS != 0
    }

    /// The people in `room` and their roles (task T319a): `ListMembers`, then the members frame. `Unsupported`, with
    /// nothing sent, without the feature. An answer that counts other people than it lists, or without the posters frame
    /// that comes first where the server has it, is `UnexpectedResponse` and closes the session.
    pub fn list_members(&mut self, room: &str, deadline: Instant) -> Result<Members, ChatError> {
        if !self.manages_members() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::ListMembers { room: room.to_owned() }, 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        let mut posters = (!self.allows_posters()).then(Vec::new);
        loop {
            for event in self.receive(0, 0, deadline)? {
                match event {
                    ClientEvent::Posters { id: answered, people } if answered == id => posters = Some(people),
                    ClientEvent::Members { id: answered, members } if answered == id => {
                        let whole = u64::try_from(members.people.len()).ok() == Some(count);
                        let Some(posters) = posters.filter(|_| whole) else {
                            self.closed = true;
                            return Err(ChatError::UnexpectedResponse);
                        };
                        self.posters = posters;
                        return Ok(members);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Whether single members can be let post where only admins may (`more::POSTERS`, task T540).
    pub fn allows_posters(&self) -> bool {
        self.manages_members() && self.more & crewcraft_proto::more::POSTERS != 0
    }

    /// Those of the room whose members were listed last.
    pub fn posters(&self) -> &[String] {
        &self.posters
    }

    /// Make one `change` to `person` in `room`, who had the role `seen` when the asker last looked (task T319a), and
    /// return the cursor of the line it wrote there, or the room's head when there was nothing to change. `Unsupported`,
    /// with nothing sent, without the feature.
    pub fn change_member(&mut self, room: &str, person: &str, change: MemberChange, seen: MemberRole, deadline: Instant) -> Result<u64, ChatError> {
        let offered = match change {
            MemberChange::AllowPosts | MemberChange::StopPosts => self.allows_posters(),
            _ => self.manages_members(),
        };
        if !offered {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::ChangeMember { room: room.to_owned(), person: person.to_owned(), change, seen }, 0, 0, deadline)
    }

    /// Stop following `room` and drop what this session keeps of it: the person is no longer in it (task T319a).
    pub fn forget_room(&mut self, room: &str) {
        self.session.client_mut().inbox_mut().unfollow(room);
        self.meeting_lines.remove(room);
        self.direct_people.remove(room);
        self.room_details.remove(room);
        self.archived_rooms.remove(room);
        self.posting.remove(room);
        self.teams.iter_mut().for_each(|team| team.channels.retain(|(channel, _)| channel != room));
        self.teams.retain(|team| !team.channels.is_empty());
        self.shared.retain(|channel| channel.room != room);
    }

    /// Whether a room can be archived and restored (`more::ARCHIVING`, task T509).
    pub fn archives_rooms(&self) -> bool {
        self.describes_rooms() && self.more & crewcraft_proto::more::ARCHIVING != 0
    }

    /// The rooms of the last room list that somebody archived; imported archives are not among them.
    pub fn archived_rooms(&self) -> &std::collections::BTreeSet<String> {
        &self.archived_rooms
    }

    /// Whether a room can say who writes in it (`more::POSTING`, task T521).
    pub fn sets_posting(&self) -> bool {
        self.describes_rooms() && self.more & crewcraft_proto::more::POSTING != 0
    }

    /// The rooms of the last room list where not everyone can write, with their rules.
    pub fn posting(&self) -> &std::collections::BTreeMap<String, crewcraft_proto::posting::Rule> {
        &self.posting
    }

    /// Whether the server says how long rooms keep their messages, and lets an administrator set it (`more::KEEPING`, task T639).
    pub fn says_how_long(&self) -> bool {
        self.describes_rooms() && self.more & crewcraft_proto::more::KEEPING != 0
    }

    /// The rooms of the last room list that keep their messages for some days only, and for how many.
    pub fn kept_rooms(&self) -> &std::collections::BTreeMap<String, u32> {
        &self.kept_rooms
    }

    /// Whether the server has teams (`more::TEAMS`, task T533). Making one is answered like making a room.
    pub fn has_teams(&self) -> bool {
        self.more & crewcraft_proto::more::TEAMS != 0
    }

    /// The teams the person is in, with their channels, as the last room list had them.
    pub fn teams(&self) -> &[crewcraft_proto::teams::Team] {
        &self.teams
    }

    /// Whether a channel can be shared by several teams (`more::SHARED`, task T539).
    pub fn shares_channels(&self) -> bool {
        self.has_teams() && self.more & crewcraft_proto::more::SHARED != 0
    }

    /// Whether a new team can start with the channels of another (`more::LIKE_TEAMS`, task T556).
    pub fn makes_teams_like(&self) -> bool {
        self.has_teams() && self.more & crewcraft_proto::more::LIKE_TEAMS != 0
    }

    /// The person's channels that are, as the last room list had them.
    pub fn shared_channels(&self) -> &[crewcraft_proto::teams::SharedChannel] {
        &self.shared
    }

    /// Make a team or a channel, rename a team, or share a channel (task T533): the room that was made, if one was. `Unsupported`, with
    /// nothing sent, without the feature.
    pub fn team(&mut self, ask: &crewcraft_proto::teams::TeamAsk, deadline: Instant) -> Result<Option<String>, ChatError> {
        use crewcraft_proto::teams::TeamAsk;
        let known = match ask {
            TeamAsk::Share { .. } => self.shares_channels(),
            TeamAsk::CreateLike { .. } => self.makes_teams_like(),
            _ => self.has_teams(),
        };
        if !known {
            return Err(ChatError::Unsupported);
        }
        let request = Request::Team(ask.clone());
        if matches!(ask, TeamAsk::Rename { .. } | TeamAsk::Share { .. }) {
            return self.request(request, 0, 0, deadline).map(|_| None);
        }
        self.room_made(request, deadline).map(Some)
    }

    /// Whether the server agreed to room names and topics (`request::FEATURE_ROOM_DETAILS`, task T319c).
    pub fn describes_rooms(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_ROOM_DETAILS != 0
    }

    /// The name and the topic (empty: none) of each room of the last room list; nothing without the feature.
    pub fn room_details(&self) -> &std::collections::BTreeMap<String, (String, String)> {
        &self.room_details
    }

    /// Give `room` the name or the topic `text` (task T319c), and return the cursor of the line that wrote in the
    /// room, or the room's head when the room already had it. `Unsupported`, with nothing sent, without the feature.
    pub fn describe_room(
        &mut self,
        room: &str,
        what: crewcraft_proto::room_details::Detail,
        text: &str,
        deadline: Instant,
    ) -> Result<u64, ChatError> {
        let known = match what {
            crewcraft_proto::room_details::Detail::Archived => self.archives_rooms(),
            crewcraft_proto::room_details::Detail::Posting => self.sets_posting(),
            _ => self.describes_rooms(),
        };
        if !known {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::DescribeRoom { room: room.to_owned(), what, text: text.to_owned() }, 0, 0, deadline)
    }

    /// Send `request` and return the room of the room frame that answers it.
    fn room_made(&mut self, request: Request, deadline: Instant) -> Result<String, ChatError> {
        let id = match self.exchange(request, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::RoomMade { id: answered, room } = event
                    && answered == id
                {
                    return Ok(room);
                }
            }
        }
    }

    /// A deliberate read advances the existing monotonic server marker (T344).
    pub fn mark_read(&mut self, room: &str, cursor: u64, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        self.request(Request::MarkRead { room: room.to_owned(), cursor }, now_ms, 0, deadline)
    }

    /// Whether the server renews device certificates (`request::FEATURE_RENEWAL`, T242).
    pub fn renewal(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_RENEWAL != 0
    }

    /// Ask for a new certificate for this device's key with the request `csr`; returns it and its end in Unix seconds
    /// (T242). The certificate this session connected with stays good until it runs out.
    pub fn renew_certificate(&mut self, csr: &[u8], now_ms: u64, deadline: Instant) -> Result<(crewcraft_proto::renewal::Renewed, u64), ChatError> {
        if !self.renewal() {
            return Err(ChatError::Unsupported);
        }
        let (id, not_after) = match self.exchange(Request::RenewCertificate { csr: csr.to_vec() }, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Renewed { id: answered, renewed } = event
                    && answered == id
                {
                    return Ok((renewed, not_after));
                }
            }
        }
    }

    /// Whether the server can say which version of the app people should have (T413a).
    pub fn app_updates(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_APP_UPDATE != 0
    }

    /// Whether the server may have newer versions of the app to hand out itself (`more::APP_PACKAGES`, T598).
    pub fn app_packages(&self) -> bool {
        self.more & crewcraft_proto::more::APP_PACKAGES != 0
    }

    /// Some bytes of a newer version of the app, none from its end on (T598). `Unsupported` on a server that hands out none.
    pub fn app_part(&mut self, part: crewcraft_proto::app_update::PackagePart, deadline: Instant) -> Result<Vec<u8>, ChatError> {
        if !self.app_packages() {
            return Err(ChatError::Unsupported);
        }
        self.bytes_of(Request::AppPackage(part), 0, deadline)
    }

    /// The newer version of the app the server has for one of `version` on `platform`, if any (T413a).
    /// `Unsupported` on a server that does not know.
    pub fn app_update(
        &mut self,
        platform: &str,
        version: &str,
        now_ms: u64,
        deadline: Instant,
    ) -> Result<Option<crewcraft_proto::app_update::Offer>, ChatError> {
        if !self.app_updates() {
            return Err(ChatError::Unsupported);
        }
        let ask = Request::AppUpdate { platform: platform.to_owned(), version: version.to_owned() };
        let id = match self.exchange(ask, now_ms, 0, deadline)? {
            (_, Response::Ok { cursor: 0 }) => return Ok(None),
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::AppOffer { id: answered, offer } = event
                    && answered == id
                {
                    return Ok(Some(offer));
                }
            }
        }
    }

    /// Whether personal room settings were negotiated (T346).
    pub fn room_settings(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_ROOM_SETTINGS != 0
    }

    /// Whether a room can notify only of what mentions the person (`more::MENTIONS_ONLY`, task T443).
    pub fn mentions_only(&self) -> bool {
        self.room_settings() && self.more & crewcraft_proto::more::MENTIONS_ONLY != 0
    }

    /// Whether the server keeps the person's own sections of their room list (`more::SECTIONS`, task T447).
    pub fn sections(&self) -> bool {
        self.more & crewcraft_proto::more::SECTIONS != 0
    }

    /// Make `sections` all of the person's own if `base` is still the revision of what the server has; returns the
    /// revision afterwards (task T447).
    pub fn set_sections(&mut self, base: u64, sections: Vec<Section>, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.sections() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::SetSections { base, sections }, now_ms, 0, deadline)
    }

    /// The person's own sections with their revision; `None` when `known` is still that (task T447).
    pub fn list_sections(&mut self, known: u64, now_ms: u64, deadline: Instant) -> Result<Option<(u64, Vec<Section>)>, ChatError> {
        if !self.sections() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::ListSections { known }, now_ms, 0, deadline)? {
            (_, Response::Ok { cursor }) if cursor == known => return Ok(None),
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Sections { id: answered, revision, sections } = event
                    && answered == id
                {
                    return Ok(Some((revision, sections)));
                }
            }
        }
    }

    /// Whether the server lists the person's own devices and ends them (`more::DEVICES`, task T469).
    pub fn own_devices(&self) -> bool {
        self.more & crewcraft_proto::more::DEVICES != 0
    }

    /// The person's devices that can still connect (task T469).
    pub fn list_devices(&mut self, now_ms: u64, deadline: Instant) -> Result<Vec<OwnDevice>, ChatError> {
        if !self.own_devices() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::ListDevices, now_ms, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Devices { id: answered, devices } = event
                    && answered == id
                {
                    return Ok(devices);
                }
            }
        }
    }

    /// Whether the server gives the person an invitation for another device of theirs (`more::DEVICE_CODES`, task T630).
    pub fn device_codes(&self) -> bool {
        self.more & crewcraft_proto::more::DEVICE_CODES != 0
    }

    /// An invitation for another device of the person, for `endpoint` (task T630). `code` is what their authenticator shows;
    /// `Rejected(E_CODE_NEEDED)` says that the server wants one.
    pub fn invite_device(
        &mut self,
        endpoint: &ServerEndpoint,
        code: Option<crewcraft_proto::devices::AuthenticatorCode>,
        deadline: Instant,
    ) -> Result<Invited, ChatError> {
        if !self.device_codes() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::DeviceCode(code), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Administration { id: answered, answer: AdminAnswer::Invitation(invitation) } = event
                    && answered == id
                {
                    return invited(endpoint, &invitation);
                }
            }
        }
    }

    /// Whether the server tells what a message said before it was edited (`more::VERSIONS`, task T479).
    pub fn versions_offered(&self) -> bool {
        self.more & crewcraft_proto::more::VERSIONS != 0
    }

    /// What the message at `target` said before each edit, newest first, and whether there are older ones than these: at
    /// most `MAX_VERSIONS` are read (task T479).
    pub fn earlier_versions(&mut self, room: &str, target: u64, deadline: Instant) -> Result<(Vec<EarlierVersion>, bool), ChatError> {
        if !self.versions_offered() {
            return Err(ChatError::Unsupported);
        }
        let (mut read, mut before) = (Vec::new(), 0);
        loop {
            let id = match self.exchange(Request::ListVersions { room: room.to_owned(), target, before }, 0, 0, deadline)? {
                (id, Response::Ok { .. }) => id,
                (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
            };
            let (first, page) = self.versions_page(id, deadline)?;
            // The frame's own check: there are never more in it than `first`.
            let older = first.saturating_sub(u32::try_from(page.len()).unwrap_or(u32::MAX));
            read.extend(page);
            if older == 0 || read.len() >= MAX_VERSIONS {
                return Ok((read, older != 0));
            }
            before = older + 1;
        }
    }

    fn versions_page(&mut self, id: u32, deadline: Instant) -> Result<(u32, Vec<EarlierVersion>), ChatError> {
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Versions { id: answered, first, versions } = event
                    && answered == id
                {
                    return Ok((first, versions));
                }
            }
        }
    }

    /// Whether messages can mention named groups of people (`more::GROUPS`, task T520).
    pub fn groups_offered(&self) -> bool {
        self.more & crewcraft_proto::more::GROUPS != 0
    }

    /// The groups that have people in `room`, all those of the person among them (task T520).
    pub fn list_groups(&mut self, room: &str, deadline: Instant) -> Result<Vec<Group>, ChatError> {
        if !self.groups_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::ListGroups { room: room.to_owned() }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Groups { id: answered, groups } = event
                    && answered == id
                {
                    return Ok(groups);
                }
            }
        }
    }

    /// Whether the server says who is there (`more::PRESENCE`, task T481).
    pub fn presence(&self) -> bool {
        self.more & crewcraft_proto::more::PRESENCE != 0
    }

    /// Say that the person last used this device `idle_s` seconds ago (`presence::NOT_HERE`: only ask). Returns who is there
    /// with the cursor to ask with next, or `None` when `known` is still that (task T481).
    pub fn here(&mut self, idle_s: u32, known: u64, deadline: Instant) -> Result<Option<(u64, Presence)>, ChatError> {
        if !self.presence() {
            return Err(ChatError::Unsupported);
        }
        let (id, cursor) = match self.exchange(Request::Here { idle_s, known }, 0, 0, deadline)? {
            (_, Response::Ok { cursor }) if cursor == known => return Ok(None),
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Presence { id: answered, presence } = event
                    && answered == id
                {
                    return Ok(Some((cursor, presence)));
                }
            }
        }
    }

    /// Whether the server says who writes a message (`more::WRITING`, task T483).
    pub fn writing_offered(&self) -> bool {
        self.more & crewcraft_proto::more::WRITING != 0
    }

    /// Who else writes a message in `room` now; with `writing`, the person does (task T483).
    pub fn writing(&mut self, room: &str, writing: bool, deadline: Instant) -> Result<Vec<String>, ChatError> {
        if !self.writing_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Writing { room: room.to_owned(), writing }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Writing { id: answered, people } = event
                    && answered == id
                {
                    return Ok(people);
                }
            }
        }
    }

    /// Choose what others see of the person, for `minutes` or, with 0, until they change it (task T481).
    pub fn set_status(&mut self, choice: Choice, text: &str, minutes: u32, deadline: Instant) -> Result<(), ChatError> {
        if !self.presence() || !valid_text(text) || minutes > MAX_STATUS_MINUTES {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::SetStatus { choice, text: text.to_owned(), minutes }, 0, 0, deadline).map(|_| ())
    }

    /// Whether the server says who is out of office (`more::ABSENCE`, task T513).
    pub fn absences(&self) -> bool {
        self.presence() && self.more & crewcraft_proto::more::ABSENCE != 0
    }

    /// Say when the person is out of office, or that they are not (task T513).
    pub fn set_absence(&mut self, absence: Option<Absence>, deadline: Instant) -> Result<(), ChatError> {
        if !self.absences() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::SetAbsence { absence }, 0, 0, deadline).map(|_| ())
    }

    /// Whether the server keeps when people work (`more::WORK_HOURS`, task T559).
    pub fn work_hours_offered(&self) -> bool {
        self.more & crewcraft_proto::more::WORK_HOURS != 0
    }

    /// When the person and those around them work, with the cursor to ask with next (task T559); `None` when `known` is still
    /// that.
    pub fn work_hours(&mut self, known: u64, deadline: Instant) -> Result<Option<(u64, AllHours)>, ChatError> {
        let (id, cursor) = self.ask_work_hours(HoursAsk::Read { known }, deadline)?;
        if cursor == known {
            return Ok(None);
        }
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::WorkHours { id: answered, all } = event
                    && answered == id
                {
                    return Ok(Some((cursor, all)));
                }
            }
        }
    }

    /// Say when the person works, or that they do not say (task T559).
    pub fn give_work_hours(&mut self, hours: Option<Hours>, deadline: Instant) -> Result<(), ChatError> {
        self.ask_work_hours(HoursAsk::Give { hours }, deadline).map(|_| ())
    }

    fn ask_work_hours(&mut self, ask: HoursAsk, deadline: Instant) -> Result<(u32, u64), ChatError> {
        if !self.work_hours_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::WorkHours(ask), 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => Ok((id, cursor)),
            (_, Response::Error { code, .. }) => Err(ChatError::Rejected(code)),
        }
    }

    /// Whether the server has profile pictures (`more::PICTURES`, task T561).
    pub fn pictures_offered(&self) -> bool {
        self.more & crewcraft_proto::more::PICTURES != 0
    }

    /// List who has a profile picture, read one, or give the person's own (task T561): the cursor of a list, and the answer;
    /// `None` when it is the list the person knows, or their own is kept.
    pub fn picture(&mut self, ask: PictureAsk, deadline: Instant) -> Result<(u64, Option<PictureAnswer>), ChatError> {
        if !self.pictures_offered() {
            return Err(ChatError::Unsupported);
        }
        let (known, gives) = match &ask {
            PictureAsk::List { known } => (*known, false),
            PictureAsk::Of { .. } => (0, false),
            PictureAsk::Give { .. } => (0, true),
        };
        let (id, cursor) = match self.exchange(Request::Picture(ask), 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        if gives || (known != 0 && cursor == known) {
            return Ok((cursor, None));
        }
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Picture { id: answered, answer } = event
                    && answered == id
                {
                    return Ok((cursor, Some(answer)));
                }
            }
        }
    }

    /// Whether the server has stickers (`more::STICKERS`, task T641).
    pub fn stickers_offered(&self) -> bool {
        self.more & crewcraft_proto::more::STICKERS != 0
    }

    /// The server's stickers, by name.
    pub fn stickers(&mut self, deadline: Instant) -> Result<Vec<Sticker>, ChatError> {
        let asked = self.ask_stickers(StickerAsk::List, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Stickers { id, stickers } = event
                    && id == asked
                {
                    return Ok(stickers);
                }
            }
        }
    }

    /// Make a sticker called `name` of a picture the person can read in a message or library.
    pub fn add_sticker(&mut self, file: [u8; 16], name: &str, deadline: Instant) -> Result<(), ChatError> {
        self.ask_stickers(StickerAsk::Add { file, name: name.to_owned() }, deadline).map(drop)
    }

    pub fn remove_sticker(&mut self, file: [u8; 16], deadline: Instant) -> Result<(), ChatError> {
        self.ask_stickers(StickerAsk::Remove { file }, deadline).map(drop)
    }

    fn ask_stickers(&mut self, ask: StickerAsk, deadline: Instant) -> Result<u32, ChatError> {
        if !self.stickers_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::Stickers(ask), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => Ok(id),
            (_, Response::Error { code, .. }) => Err(ChatError::Rejected(code)),
        }
    }

    /// Whether rooms have tabs (`more::TABS`, task T645).
    pub fn tabs_offered(&self) -> bool {
        self.more & crewcraft_proto::more::TABS != 0
    }

    /// The tabs of `room`, in their order.
    pub fn tabs(&mut self, room: &str, deadline: Instant) -> Result<Tabs, ChatError> {
        let (asked, _) = self.ask_tabs(room, TabAsk::List, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Tabs { id, tabs } = event
                    && id == asked
                {
                    return Ok(tabs);
                }
            }
        }
    }

    /// Change the tabs of `room`, or save the notes of one: the number of a new tab, or the version the notes have then.
    /// `Rejected(E_CONFLICT)` when somebody else saved them since.
    pub fn change_tabs(&mut self, room: &str, change: TabAsk, deadline: Instant) -> Result<u64, ChatError> {
        self.ask_tabs(room, change, deadline).map(|(_, answer)| answer)
    }

    /// The notes of a tab of `room`; `None` when they are still at version `known`.
    pub fn tab_notes(&mut self, room: &str, tab: u32, known: u64, deadline: Instant) -> Result<Option<Notes>, ChatError> {
        let (id, version) = self.ask_tabs(room, TabAsk::Read { tab, known }, deadline)?;
        self.notes_answer(id, version, known, deadline)
    }

    fn ask_tabs(&mut self, room: &str, ask: TabAsk, deadline: Instant) -> Result<(u32, u64), ChatError> {
        if !self.tabs_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::Tabs { room: room.to_owned(), ask }, 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => Ok((id, cursor)),
            (_, Response::Error { code, .. }) => Err(ChatError::Rejected(code)),
        }
    }

    /// Whether the server has a directory of its people (`more::DIRECTORY`, task T560).
    pub fn directory_offered(&self) -> bool {
        self.more & crewcraft_proto::more::DIRECTORY != 0
    }

    /// Find people, read a card, or give the person's own details, which is answered `None` (task T560).
    pub fn directory(&mut self, ask: DirectoryAsk, deadline: Instant) -> Result<Option<DirectoryAnswer>, ChatError> {
        if !self.directory_offered() {
            return Err(ChatError::Unsupported);
        }
        let gives = matches!(ask, DirectoryAsk::Give { .. });
        // Longer than the message can carry, which the server would refuse for its text.
        if let DirectoryAsk::Give { details } = &ask
            && crewcraft_proto::directory::write_details(&mut Vec::new(), details).is_err()
        {
            return Err(ChatError::Rejected(crate::signed_in::E_BAD_TEXT));
        }
        let id = match self.exchange(Request::Directory(ask), 0, 0, deadline)? {
            (_, Response::Ok { .. }) if gives => return Ok(None),
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Directory { id: answered, answer } = event
                    && answered == id
                {
                    return Ok(Some(answer));
                }
            }
        }
    }

    /// Whether a service may read rooms it is not in (`more::SERVICE_LOOKS`, task T554).
    pub fn a_service_looks(&self) -> bool {
        self.more & crewcraft_proto::more::SERVICE_LOOKS != 0
    }

    /// Whether this person was an administrator when they signed in (`more::ADMINISTRATION`, task T572).
    pub fn administers(&self) -> bool {
        self.more & crewcraft_proto::more::ADMINISTRATION != 0
    }

    /// Look after the people and rooms of the server (tasks T572 to T574), and how long messages are kept (task T639). `endpoint` is what an invitation is made for.
    pub fn administer(&mut self, endpoint: &ServerEndpoint, act: AdminAct, deadline: Instant) -> Result<Administered, ChatError> {
        let about_keeping = matches!(act, AdminAct::Kept { .. } | AdminAct::KeepFor { .. });
        let about_look = matches!(act, AdminAct::Look(_));
        let about_rules = matches!(act, AdminAct::Rules(_));
        let about_groups = matches!(act, AdminAct::Groups(_));
        if !self.administers()
            || about_keeping && !self.says_how_long()
            || about_look && !self.server_look_offered()
            || about_rules && !self.rules_offered()
            || about_groups && !self.group_changes_offered()
        {
            return Err(ChatError::Unsupported);
        }
        let changes = matches!(act, AdminAct::Add { .. } | AdminAct::RemoveDevice { .. } | AdminAct::StartOver { .. } | AdminAct::RoomMember { .. });
        let id = match self.exchange(Request::Administer(act), 0, 0, deadline)? {
            (_, Response::Ok { cursor }) if changes => return Ok(Administered::Done(cursor)),
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                match event {
                    ClientEvent::Devices { id: answered, devices } if answered == id => return Ok(Administered::Devices(devices)),
                    ClientEvent::Administration { id: answered, answer } if answered == id => {
                        return match answer {
                            AdminAnswer::People { people, more } => Ok(Administered::People { people, more }),
                            AdminAnswer::Farewell(farewell) => Ok(Administered::Farewell(farewell)),
                            AdminAnswer::Rooms { rooms, more } => Ok(Administered::Rooms { rooms, more }),
                            AdminAnswer::RoomPeople { people, more } => Ok(Administered::RoomPeople { people, more }),
                            AdminAnswer::Kept(kept) => Ok(Administered::Kept(kept)),
                            AdminAnswer::Look(now) => Ok(Administered::Look(now)),
                            AdminAnswer::Rules(now) => Ok(Administered::Rules(now)),
                            AdminAnswer::Groups(now) => Ok(Administered::Groups(now)),
                            AdminAnswer::Invitation(invitation) => invited(endpoint, &invitation).map(Administered::Invited),
                        };
                    }
                    _ => {}
                }
            }
        }
    }

    /// Whether the server lets moderators look into rooms they are not in (`more::LOOK_INTO`, task T495).
    pub fn looks_into(&self) -> bool {
        self.more & crewcraft_proto::more::LOOK_INTO != 0
    }

    /// One page of the server's rooms, or of what is written in one, and whether there are more (task T495). For a moderator,
    /// whose name the server's audit log then has.
    pub fn look_into(
        &mut self,
        ask: crewcraft_proto::look_into::Ask,
        deadline: Instant,
    ) -> Result<(crewcraft_proto::look_into::Page, bool), ChatError> {
        if !self.looks_into() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::LookInto(ask), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Looked { id: answered, more, page } = event
                    && answered == id
                {
                    return Ok((page, more));
                }
            }
        }
    }

    /// Whether the server keeps files and lists them page after page (`more::FILE_PAGES`, task T493).
    pub fn pages_files(&self) -> bool {
        self.files() && self.more & crewcraft_proto::more::FILE_PAGES != 0
    }

    /// One page of the files `ask` is about, those of the newest message first, and whether there are more (task T493).
    pub fn find_files(
        &mut self,
        ask: crewcraft_proto::file_pages::Ask,
        deadline: Instant,
    ) -> Result<(Vec<crewcraft_proto::file_pages::PagedFile>, bool), ChatError> {
        if !self.pages_files() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::FindFiles(ask), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::FilePage { id: answered, more, files } = event
                    && answered == id
                {
                    return Ok((files, more));
                }
            }
        }
    }

    /// Whether each room has a library (`more::LIBRARIES`, task T541).
    pub fn libraries(&self) -> bool {
        self.files() && self.more & crewcraft_proto::more::LIBRARIES != 0
    }

    /// Ask for something of a library: the number of the request, or of the entry a change made.
    fn ask_library(&mut self, ask: crewcraft_proto::library::Ask, deadline: Instant) -> Result<(u32, u64), ChatError> {
        if !self.libraries() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::Library(ask), 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => Ok((id, cursor)),
            (_, Response::Error { code, .. }) => Err(ChatError::Rejected(code)),
        }
    }

    /// One page of what is in a folder of the library of `room`, or in its bin (task T541).
    pub fn library_page(
        &mut self,
        room: &str,
        at: crewcraft_proto::library::Where,
        after: Option<crewcraft_proto::library::Place>,
        deadline: Instant,
    ) -> Result<crewcraft_proto::library::Page, ChatError> {
        let (id, _) = self.ask_library(crewcraft_proto::library::Ask::Folder { room: room.to_owned(), at, after }, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Shelf { id: answered, page } = event
                    && answered == id
                {
                    return Ok(page);
                }
            }
        }
    }

    /// The versions of a document in the library of `room`, the newest first (task T541).
    pub fn document_versions(&mut self, room: &str, entry: u32, deadline: Instant) -> Result<Vec<crewcraft_proto::library::Version>, ChatError> {
        let (id, _) = self.ask_library(crewcraft_proto::library::Ask::Versions { room: room.to_owned(), entry }, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::DocVersions { id: answered, versions } = event
                    && answered == id
                {
                    return Ok(versions);
                }
            }
        }
    }

    /// Change the library of `room`: the number of the entry it is about (task T541).
    pub fn change_library(&mut self, room: &str, change: crewcraft_proto::library::Change, deadline: Instant) -> Result<u32, ChatError> {
        let (_, entry) = self.ask_library(crewcraft_proto::library::Ask::Change { room: room.to_owned(), change }, deadline)?;
        u32::try_from(entry).map_err(|_| ChatError::Unsupported)
    }

    /// One page of the documents `ask` is about, the one changed last first, and whether there are more (task T546).
    pub fn find_documents(
        &mut self,
        ask: crewcraft_proto::library::Find,
        deadline: Instant,
    ) -> Result<(Vec<crewcraft_proto::library::FoundDocument>, bool), ChatError> {
        let (id, _) = self.ask_library(crewcraft_proto::library::Ask::Find(ask), deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Documents { id: answered, more, found } = event
                    && answered == id
                {
                    return Ok((found, more));
                }
            }
        }
    }

    /// Make a link to a document (task T544): what names it.
    pub fn share_document(&mut self, room: &str, entry: u32, may_save: bool, days: u8, deadline: Instant) -> Result<[u8; 16], ChatError> {
        if !self.libraries() {
            return Err(ChatError::Unsupported);
        }
        let ask = library_shares::Ask::Make { room: room.to_owned(), entry, may_save, days };
        self.exchange_with_id(Request::Library(crewcraft_proto::library::Ask::Share(ask)), 0, deadline)
    }

    fn ask_share(&mut self, ask: library_shares::Ask, deadline: Instant) -> Result<(u32, u64), ChatError> {
        self.ask_library(crewcraft_proto::library::Ask::Share(ask), deadline)
    }

    /// The links to a document, the newest first (task T544).
    pub fn document_links(&mut self, room: &str, entry: u32, deadline: Instant) -> Result<Vec<library_shares::Link>, ChatError> {
        let (id, _) = self.ask_share(library_shares::Ask::List { room: room.to_owned(), entry }, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::DocLinks { id: answered, links } = event
                    && answered == id
                {
                    return Ok(links);
                }
            }
        }
    }

    /// End a link to a document of `room` (task T544).
    pub fn end_share(&mut self, room: &str, share: [u8; 16], deadline: Instant) -> Result<(), ChatError> {
        self.ask_share(library_shares::Ask::End { room: room.to_owned(), share }, deadline).map(|_| ())
    }

    /// The document a link leads to, which can then be downloaded (task T544).
    pub fn open_share(&mut self, share: [u8; 16], deadline: Instant) -> Result<library_shares::Shared, ChatError> {
        let (id, _) = self.ask_share(library_shares::Ask::Open { share }, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::SharedDoc { id: answered, shared } = event
                    && answered == id
                {
                    return Ok(shared);
                }
            }
        }
    }

    /// Save an upload of the person's as the next version of the document a link leads to (task T544): its number.
    pub fn save_share(&mut self, share: [u8; 16], seen: u16, file: [u8; 16], deadline: Instant) -> Result<u16, ChatError> {
        let (_, version) = self.ask_share(library_shares::Ask::Save { share, seen, file }, deadline)?;
        u16::try_from(version).map_err(|_| ChatError::Unsupported)
    }

    /// A copy of a file the person can read, called `name`, for a message of theirs in `room` (task T543).
    pub fn take_file(&mut self, room: &str, file: [u8; 16], name: &str, deadline: Instant) -> Result<[u8; 16], ChatError> {
        if !self.libraries() {
            return Err(ChatError::Unsupported);
        }
        let ask = crewcraft_proto::library::Ask::Take { room: room.to_owned(), file, name: name.to_owned() };
        self.exchange_with_id(Request::Library(ask), 0, deadline)
    }

    /// Whether the server searches page after page (`more::FIND`, task T492).
    pub fn finds(&self) -> bool {
        self.more & crewcraft_proto::more::FIND != 0
    }

    /// One page of the messages `ask` is about, newest first, and whether there are more (task T492).
    pub fn find(&mut self, ask: Ask, deadline: Instant) -> Result<(Vec<Found>, bool), ChatError> {
        if !self.finds() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Find(ask), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Found { id: answered, more, found } = event
                    && answered == id
                {
                    return Ok((found, more));
                }
            }
        }
    }

    /// Whether an administrator can change the groups of people (`more::GROUP_CHANGES`, task T657).
    pub fn group_changes_offered(&self) -> bool {
        self.more & crewcraft_proto::more::GROUP_CHANGES != 0
    }

    /// Whether the server can have rules about what people may do (`more::RULES`, task T656).
    pub fn rules_offered(&self) -> bool {
        self.more & crewcraft_proto::more::RULES != 0
    }

    /// What this person may not do there; nothing at a server without such rules (task T656).
    pub fn may_do(&mut self, deadline: Instant) -> Result<Barred, ChatError> {
        if !self.rules_offered() {
            return Ok(Barred::default());
        }
        match self.exchange(Request::MayDo, 0, 0, deadline)? {
            (_, Response::Ok { cursor }) => Ok(Barred(cursor)),
            (_, Response::Error { code, .. }) => Err(ChatError::Rejected(code)),
        }
    }

    /// Whether the server says how the organization wants the app to look (`more::SERVER_LOOK`, task T653).
    pub fn server_look_offered(&self) -> bool {
        self.more & crewcraft_proto::more::SERVER_LOOK != 0
    }

    /// How the organization wants the app to look, with its hash; `None` when it is the look with the hash `have` (task T653).
    pub fn server_look(&mut self, have: LookHash, deadline: Instant) -> Result<Option<(LookHash, ServerLook)>, ChatError> {
        if !self.server_look_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::ServerLook(have), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::ServerLook { id: answered, look } = event
                    && answered == id
                {
                    let Some((hash, look)) = look else { return Ok(None) };
                    let look = crate::look_file::arrived(&hash, &look).ok_or(ChatError::Rejected(E_BAD_FILE))?;
                    return Ok(Some((hash, look)));
                }
            }
        }
    }

    /// Whether the server looks behind links (`more::LINK_PREVIEWS`, task T579).
    pub fn link_previews_offered(&self) -> bool {
        self.more & crewcraft_proto::more::LINK_PREVIEWS != 0
    }

    /// What the server knows now of what is behind `addresses`, one row for each (task T579).
    pub fn link_previews(&mut self, addresses: &[String], deadline: Instant) -> Result<Vec<Looked>, ChatError> {
        if !self.link_previews_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::LinkPreviews(addresses.to_vec()), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::LinkPreviews { id: answered, rows } = event
                    && answered == id
                {
                    return Ok(rows);
                }
            }
        }
    }

    /// Whether rooms can have polls (`more::POLLS`, task T488).
    pub fn polls_offered(&self) -> bool {
        self.more & crewcraft_proto::more::POLLS != 0
    }

    /// Ask `poll` in `room` (task T488); the cursor of its message.
    pub fn post_poll(&mut self, room: &str, poll: NewPoll, deadline: Instant) -> Result<u64, ChatError> {
        self.about_polls(Request::PostPoll { room: room.to_owned(), poll }, deadline)
    }

    /// Choose `choices` in the poll at `cursor`, and none of the others (task T488).
    pub fn vote(&mut self, room: &str, cursor: u64, choices: u16, deadline: Instant) -> Result<(), ChatError> {
        self.about_polls(Request::Vote { room: room.to_owned(), cursor, choices }, deadline).map(drop)
    }

    /// End the poll at `cursor` (task T488).
    pub fn close_poll(&mut self, room: &str, cursor: u64, deadline: Instant) -> Result<(), ChatError> {
        self.about_polls(Request::ClosePoll { room: room.to_owned(), cursor }, deadline).map(drop)
    }

    fn about_polls(&mut self, request: Request, deadline: Instant) -> Result<u64, ChatError> {
        if !self.polls_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(request, 0, 0, deadline)?.1 {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(ChatError::Rejected(code)),
        }
    }

    /// The polls of `room`, unless nothing changed since `version` (0: whatever they are), and who chose what in the one at
    /// `names` (0: in none) (task T488).
    pub fn polls(&mut self, room: &str, version: u64, names: u64, deadline: Instant) -> Result<Answer, ChatError> {
        if !self.polls_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Polls { room: room.to_owned(), version, names }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Polls { id: answered, answer } = event
                    && answered == id
                {
                    return Ok(answer);
                }
            }
        }
    }

    /// Whether the server sends messages later (`more::LATER`, task T487).
    pub fn later_offered(&self) -> bool {
        self.more & crewcraft_proto::more::LATER != 0
    }

    /// Hand `draft` to the server, which sends it at its time (task T487); the number it waits under.
    pub fn send_later(&mut self, draft: Draft, deadline: Instant) -> Result<u64, ChatError> {
        if !self.later_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::Later { draft }, 0, 0, deadline)?.1 {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(ChatError::Rejected(code)),
        }
    }

    /// Whether the server sends a message again and again (`more::REPEATS`, task T563).
    pub fn repeats_offered(&self) -> bool {
        self.later_offered() && self.more & crewcraft_proto::more::REPEATS != 0
    }

    /// `send_later`, and again at each time of `repeat` (task T563).
    pub fn send_repeatedly(&mut self, draft: Draft, repeat: Repeat, deadline: Instant) -> Result<u64, ChatError> {
        if !self.repeats_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::Repeat { draft, repeat }, 0, 0, deadline)?.1 {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(ChatError::Rejected(code)),
        }
    }

    /// The person's messages that wait to be sent, after doing `act` with one of them (task T487).
    pub fn waiting(&mut self, act: Option<Act>, deadline: Instant) -> Result<Vec<Waiting>, ChatError> {
        if !self.later_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Waiting { act }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Waiting { id: answered, waiting } = event
                    && answered == id
                {
                    return Ok(waiting);
                }
            }
        }
    }

    /// Whether services can suggest messages to the person (`more::SUGGESTIONS`, task T553). What to do with one is
    /// `waiting`'s, so that is needed too.
    pub fn suggestions_offered(&self) -> bool {
        self.more & crewcraft_proto::more::SUGGESTIONS != 0 && self.later_offered()
    }

    /// The messages that services suggest to the person (task T553).
    pub fn suggestions(&mut self, deadline: Instant) -> Result<Vec<crewcraft_proto::suggestions::Suggested>, ChatError> {
        if !self.suggestions_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Suggestions, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Suggestions { id: answered, suggestions } = event
                    && answered == id
                {
                    return Ok(suggestions);
                }
            }
        }
    }

    /// Whether messages can be reported to the server's moderators (`more::REPORTS`, task T486).
    pub fn reports_offered(&self) -> bool {
        self.more & crewcraft_proto::more::REPORTS != 0
    }

    /// Report the message at `target` to the moderators (task T486).
    pub fn report(&mut self, room: &str, target: u64, reason: &str, deadline: Instant) -> Result<(), ChatError> {
        if !self.reports_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::Report { room: room.to_owned(), target, reason: reason.to_owned() }, 0, 0, deadline)?.1 {
            Response::Ok { .. } => Ok(()),
            Response::Error { code, .. } => Err(ChatError::Rejected(code)),
        }
    }

    /// The open reports, for a moderator, after doing `handle` with the one of that number (task T486).
    pub fn reports(&mut self, handle: Option<(Handle, u64)>, deadline: Instant) -> Result<Reports, ChatError> {
        if !self.reports_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Reports { handle }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Reports { id: answered, reports } = event
                    && answered == id
                {
                    return Ok(reports);
                }
            }
        }
    }

    /// Whether the server passes on what people say about the app (`more::FEEDBACK`, task T506).
    pub fn feedback_offered(&self) -> bool {
        self.more & crewcraft_proto::more::FEEDBACK != 0
    }

    /// Send what the person says about the app, and hear what became of it (task T506).
    pub fn send_feedback(
        &mut self,
        feedback: &crewcraft_proto::feedback::Feedback,
        deadline: Instant,
    ) -> Result<crewcraft_proto::feedback::Answer, ChatError> {
        if !self.feedback_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Feedback(feedback.clone()), 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Feedback { id: answered, answer } = event
                    && answered == id
                {
                    return Ok(answer);
                }
            }
        }
    }

    /// Whether the server says who has read how far (`more::RECEIPTS`, task T485).
    pub fn receipts_offered(&self) -> bool {
        self.more & crewcraft_proto::more::RECEIPTS != 0
    }

    /// How far the others in `room` have read, or, with an empty one, only the person's own choice, which `set` changes first
    /// (task T485).
    pub fn receipts(&mut self, room: &str, set: Option<bool>, deadline: Instant) -> Result<Receipts, ChatError> {
        if !self.receipts_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Receipts { room: room.to_owned(), set }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Receipts { id: answered, receipts } = event
                    && answered == id
                {
                    return Ok(receipts);
                }
            }
        }
    }

    /// Whether the server knows who may speak, show a camera and share a screen in a call (`more::CALL_ROLES`, task T565).
    pub fn call_roles_offered(&self) -> bool {
        self.call_acts() && self.more & crewcraft_proto::more::CALL_ROLES != 0
    }

    /// Whether a call can be put on hold (`more::CALL_HOLD`, task T649).
    pub fn call_hold_offered(&self) -> bool {
        self.call_roles_offered() && self.more & crewcraft_proto::more::CALL_HOLD != 0
    }

    /// Whether a call can be split into small groups (`more::CALL_GROUPS`, task T652).
    pub fn call_groups_offered(&self) -> bool {
        self.call_hold_offered() && self.more & crewcraft_proto::more::CALL_GROUPS != 0
    }

    /// Whether the server knows raised hands and the rest of `call_acts` (`more::CALL_ACTS`, task T510).
    pub fn call_acts(&self) -> bool {
        self.more & crewcraft_proto::more::CALL_ACTS != 0
    }

    /// Do `act` in call `call` of `room`, which this person is in; returns how the call is then (task T510).
    pub fn call_act(&mut self, room: &str, call: u64, act: CallAct, deadline: Instant) -> Result<CallNow, ChatError> {
        if !self.call_acts() {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::CallAct { room: room.to_owned(), call, act }, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::CallNow { id: answered, now } = event
                    && answered == id
                {
                    return Ok(now);
                }
            }
        }
    }

    /// Whether the server counts how the sound of calls was (`more::CALL_REPORTS`, task T580).
    pub fn call_reports_offered(&self) -> bool {
        self.more & crewcraft_proto::more::CALL_REPORTS != 0
    }

    /// Say how the sound of a call was for this person (task T580).
    pub fn call_report(&mut self, call: u64, report: CallReport, deadline: Instant) -> Result<(), ChatError> {
        if !self.call_reports_offered() {
            return Err(ChatError::Unsupported);
        }
        self.accepted(Request::CallReport { call, report }, deadline).map(|_| ())
    }

    /// Whether who will do what in a meeting can be chosen beforehand (`more::MEETING_ROLES`, task T566).
    pub fn meeting_roles_offered(&self) -> bool {
        self.meetings() && self.more & crewcraft_proto::more::MEETING_ROLES != 0
    }

    /// The roles of meeting `meeting`, after `act`, one about roles, or `Look` (task T566): `MeetingRoles`, then its frame.
    pub fn meeting_roles(&mut self, meeting: u64, act: CallAct, deadline: Instant) -> Result<MeetingRoles, ChatError> {
        if !self.meeting_roles_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::MeetingRoles { meeting, act }, deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::MeetingRoles { id: answered, roles } = event
                    && answered == id
                {
                    return Ok(roles);
                }
            }
        }
    }

    /// Whether meetings can repeat (`more::MEETING_SERIES`, task T569).
    pub fn series_offered(&self) -> bool {
        self.meetings() && self.more & crewcraft_proto::more::MEETING_SERIES != 0
    }

    /// Whether a series can go on differently from one of its meetings on (`more::SERIES_PLANS`, task T646).
    pub fn series_plans_offered(&self) -> bool {
        self.series_offered() && self.more & crewcraft_proto::more::SERIES_PLANS != 0
    }

    /// Do `act`: the meetings it made, changed or asked for (task T569). `MeetingSeries`, then its frame.
    pub fn meeting_series(&mut self, act: SeriesAct, deadline: Instant) -> Result<Vec<Occurrence>, ChatError> {
        if !self.series_offered() || (matches!(act, SeriesAct::Plan { .. }) && !self.series_plans_offered()) {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::MeetingSeries(act), deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Series { id: answered, meetings } = event
                    && answered == id
                {
                    return Ok(meetings);
                }
            }
        }
    }

    /// Whether the server tells when the people of a room are taken (`more::FREE_TIMES`, task T571).
    pub fn free_times_offered(&self) -> bool {
        self.meetings() && self.more & crewcraft_proto::more::FREE_TIMES != 0
    }

    /// When the people of a room are taken (task T571). `FreeTimes`, then its frame.
    pub fn free_times(&mut self, ask: TimesAsk, deadline: Instant) -> Result<Everybody, ChatError> {
        if !self.free_times_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::FreeTimes(ask), deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::FreeTimes { id: asked, all } = event
                    && asked == id
                {
                    return Ok(all);
                }
            }
        }
    }

    /// Whether people are asked whether they come to a meeting (`more::MEETING_ANSWERS`, task T570).
    pub fn answers_offered(&self) -> bool {
        self.meetings() && self.more & crewcraft_proto::more::MEETING_ANSWERS != 0
    }

    /// Whether another time can be proposed for a meeting (`more::PROPOSED_TIMES`, task T647).
    pub fn proposed_times_offered(&self) -> bool {
        self.answers_offered() && self.more & crewcraft_proto::more::PROPOSED_TIMES != 0
    }

    /// Do `act`: say whether the person comes to meetings, or ask who does (task T570). `MeetingAnswers`, then its frame.
    pub fn meeting_answers(&mut self, act: AnswerAct, deadline: Instant) -> Result<Answered, ChatError> {
        if !self.answers_offered() || (act.proposes() && !self.proposed_times_offered()) {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::MeetingAnswers(act), deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Answers { id: asked, answered } = event
                    && asked == id
                {
                    return Ok(answered);
                }
            }
        }
    }

    /// Whether the server has places to meet (`more::VENUES`, task T648).
    pub fn venues_offered(&self) -> bool {
        self.meetings() && self.more & crewcraft_proto::more::VENUES != 0
    }

    /// Do `ask`: list or change the places to meet, or book one. `Venues`, then its frame.
    pub fn venues(&mut self, ask: VenueAsk, deadline: Instant) -> Result<VenueAnswer, ChatError> {
        if !self.venues_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = self.accepted(Request::Venues(ask), deadline)?;
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Venues { id: asked, answer } = event
                    && asked == id
                {
                    return Ok(answer);
                }
            }
        }
    }

    /// Whether the server tells who came to a meeting (`more::ATTENDANCE`, task T557).
    pub fn attendance_offered(&self) -> bool {
        self.meetings() && self.more & crewcraft_proto::more::ATTENDANCE != 0
    }

    /// Who came to meeting `meeting`, and when (task T557): `Attendance`, then the attendance frame.
    pub fn attendance(&mut self, meeting: u64, deadline: Instant) -> Result<Attendance, ChatError> {
        if !self.attendance_offered() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::Attendance { meeting }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Attendance { id: answered, attendance } = event
                    && answered == id
                {
                    return Ok(attendance);
                }
            }
        }
    }

    /// Whether the server keeps notes for meetings (`more::MEETING_NOTES`, task T558).
    pub fn notes_offered(&self) -> bool {
        self.meetings() && self.more & crewcraft_proto::more::MEETING_NOTES != 0
    }

    /// The notes of meeting `meeting` (task T558); `None` when they are still at version `known`.
    pub fn notes(&mut self, meeting: u64, known: u64, deadline: Instant) -> Result<Option<Notes>, ChatError> {
        let (id, version) = self.ask_notes(NotesAsk::Read { meeting, known }, deadline)?;
        self.notes_answer(id, version, known, deadline)
    }

    /// The notes that request `id` read, which the server has at `version`; `None` when that is the one that is known.
    fn notes_answer(&mut self, id: u32, version: u64, known: u64, deadline: Instant) -> Result<Option<Notes>, ChatError> {
        if version == known {
            return Ok(None);
        }
        if version == 0 {
            return Ok(Some(Notes::default()));
        }
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::Notes { id: answered, notes } = event
                    && answered == id
                {
                    return Ok(Some(notes));
                }
            }
        }
    }

    /// Save `text` as the notes of meeting `meeting`, in the place of version `version` (task T558); returns the version
    /// they have then. `Rejected(E_CONFLICT)` when somebody else saved since.
    pub fn save_notes(&mut self, meeting: u64, version: u64, text: &str, deadline: Instant) -> Result<u64, ChatError> {
        self.ask_notes(NotesAsk::Save { meeting, version, text: text.to_owned() }, deadline).map(|(_, version)| version)
    }

    fn ask_notes(&mut self, ask: NotesAsk, deadline: Instant) -> Result<(u32, u64), ChatError> {
        if !self.notes_offered() {
            return Err(ChatError::Unsupported);
        }
        match self.exchange(Request::MeetingNotes(ask), 0, 0, deadline)? {
            (id, Response::Ok { cursor }) => Ok((id, cursor)),
            (_, Response::Error { code, .. }) => Err(ChatError::Rejected(code)),
        }
    }

    /// Whether the server lists the calls the person had or missed (`more::CALL_HISTORY`, task T480).
    pub fn call_history(&self) -> bool {
        self.more & crewcraft_proto::more::CALL_HISTORY != 0
    }

    /// The calls the person had or missed, or only the missed ones, that started before call `before` (0: the newest), newest
    /// first, and whether there are older ones (task T480).
    pub fn past_calls(&mut self, missed: bool, before: u64, deadline: Instant) -> Result<(Vec<PastCall>, bool), ChatError> {
        if !self.call_history() {
            return Err(ChatError::Unsupported);
        }
        let id = match self.exchange(Request::ListCalls { missed, before }, 0, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(0, 0, deadline)? {
                if let ClientEvent::PastCalls { id: answered, more, calls } = event
                    && answered == id
                {
                    return Ok((calls, more));
                }
            }
        }
    }

    /// Sign out or remove devices of the person; returns how many that changed (task T469).
    pub fn end_device(&mut self, end: EndDevice, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.own_devices() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::EndDevice { end }, now_ms, 0, deadline)
    }

    /// Turn one of the person's own settings for `room` on or off; returns their settings revision for it (T346).
    pub fn set_room_setting(
        &mut self,
        room: &str,
        setting: crewcraft_proto::room_settings::RoomSetting,
        on: bool,
        now_ms: u64,
        deadline: Instant,
    ) -> Result<u64, ChatError> {
        if !self.room_settings() || (setting == crewcraft_proto::room_settings::RoomSetting::MentionsOnly && !self.mentions_only()) {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::SetRoomSetting { room: room.to_owned(), setting, on }, now_ms, 0, deadline)
    }

    /// The person's own settings for every room they are in, as the server lists them (T346). A settings frame of
    /// another length than the answer said closes the session.
    pub fn list_room_settings(
        &mut self,
        now_ms: u64,
        deadline: Instant,
    ) -> Result<Vec<crewcraft_proto::room_settings::ListedRoomSettings>, ChatError> {
        if !self.room_settings() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::ListRoomSettings, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::RoomSettings { id: answered, rows } = event
                    && answered == id
                {
                    if u64::try_from(rows.len()).ok() != Some(count) {
                        self.closed = true;
                        return Err(ChatError::UnexpectedResponse);
                    }
                    let inbox = self.session.client_mut().inbox_mut();
                    for row in &rows {
                        inbox.set_room_settings(&row.room, row.settings);
                    }
                    return Ok(rows);
                }
            }
        }
    }

    /// Whether the server can say which rooms changed in one answer (T354).
    pub fn room_stamps(&self) -> bool {
        self.features() & crewcraft_proto::request::FEATURE_ROOM_STAMPS != 0
    }

    /// Whether `sync` returns only once everything the server sent for it has arrived: one of the snapshots that end
    /// a Sync's answer was agreed. Without one it returns at the room's head, and frames that follow the last event,
    /// or an equal head, are applied by a later request (T354).
    pub fn syncs_whole(&self) -> bool {
        self.pins_saved() || self.read_states() || self.room_settings() || self.guest_meetings_offered()
    }

    /// Every room the person is in, with its head and their change stamp for it, as the server lists them (T354). A
    /// stamps frame of another length than the answer said closes the session.
    pub fn list_room_stamps(&mut self, now_ms: u64, deadline: Instant) -> Result<Vec<crewcraft_proto::room_stamps::RoomStamp>, ChatError> {
        if !self.room_stamps() {
            return Err(ChatError::Unsupported);
        }
        let (id, count) = match self.exchange(Request::RoomStamps, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::RoomStamps { id: answered, rows } = event
                    && answered == id
                {
                    if u64::try_from(rows.len()).ok() != Some(count) {
                        self.closed = true;
                        return Err(ChatError::UnexpectedResponse);
                    }
                    return Ok(rows);
                }
            }
        }
    }

    /// Pin a message, or unpin it only if it is still the room's pin (T343).
    pub fn pin(&mut self, room: &str, target: u64, on: bool, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.pins_saved() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::Pin { room: room.to_owned(), target, on }, now_ms, 0, deadline)
    }

    /// Add or remove a personal bookmark for a message (T343).
    pub fn save_message(&mut self, room: &str, target: u64, on: bool, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.pins_saved() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::SaveMessage { room: room.to_owned(), target, on }, now_ms, 0, deadline)
    }

    /// Fetch every page of the person's saved messages, using their current state (T343). The same operation
    /// deadline bounds the whole walk. A repeated or unordered continuation closes the connection.
    pub fn saved_messages(&mut self, now_ms: u64, deadline: Instant) -> Result<Vec<SavedMessage>, ChatError> {
        if !self.pins_saved() {
            return Err(ChatError::Unsupported);
        }
        let mut after_room = String::new();
        let mut after_cursor = 0;
        let mut messages = Vec::new();
        loop {
            let page = self.saved_page(&after_room, after_cursor, now_ms, deadline)?;
            if page.messages.len() > MAX_SAVED_PAGE || (page.more && page.messages.is_empty()) {
                self.closed = true;
                return Err(ChatError::UnexpectedResponse);
            }
            for message in &page.messages {
                if (message.room.as_str(), message.cursor) <= (after_room.as_str(), after_cursor) {
                    self.closed = true;
                    return Err(ChatError::UnexpectedResponse);
                }
                after_room.clone_from(&message.room);
                after_cursor = message.cursor;
            }
            messages.extend(page.messages);
            if !page.more {
                return Ok(messages);
            }
        }
    }

    fn saved_page(&mut self, after_room: &str, after_cursor: u64, now_ms: u64, deadline: Instant) -> Result<SavedPage, ChatError> {
        let (id, count) = match self.exchange(Request::ListSaved { after_room: after_room.to_owned(), after_cursor }, now_ms, 0, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Saved { id: answered, page } = event
                    && answered == id
                {
                    if u64::try_from(page.messages.len()).ok() != Some(count) {
                        self.closed = true;
                        return Err(ChatError::UnexpectedResponse);
                    }
                    return Ok(page);
                }
            }
        }
    }

    /// Reply to the message at `parent`, in its thread (task T340b); returns the reply's cursor. `Unsupported` without
    /// the feature.
    pub fn reply(&mut self, room: &str, parent: u64, text: &str, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.threads() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::Reply { room: room.to_owned(), parent, text: text.to_owned() }, now_ms, 0, deadline)
    }

    /// Post `text` with `files`, quoting the message at `quoted` (task T342b); returns the new message's cursor.
    /// `Unsupported` without the feature.
    pub fn quote(&mut self, room: &str, quoted: u64, text: &str, files: Vec<[u8; 16]>, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.quotes() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::Quote { room: room.to_owned(), quoted, text: text.to_owned(), files }, now_ms, 0, deadline)
    }

    /// Forward the message at `cursor` in `from` to `to` (task T440); returns the copy's cursor. `Unsupported` without the
    /// feature.
    pub fn forward(&mut self, from: &str, cursor: u64, to: &str, now_ms: u64, deadline: Instant) -> Result<u64, ChatError> {
        if !self.forwards() {
            return Err(ChatError::Unsupported);
        }
        self.request(Request::Forward { from: from.to_owned(), cursor, to: to.to_owned() }, now_ms, 0, deadline)
    }

    /// The bytes the signed-in person's files take and their quota (task T332b). `Unsupported` without files.
    pub fn storage_use(&mut self, now_ms: u64, deadline: Instant) -> Result<(u64, u64), ChatError> {
        self.files_only()?;
        let frame = self.exchange_with_id(Request::StorageUse, now_ms, deadline)?;
        Ok(crewcraft_proto::request::storage_of(&frame))
    }

    fn files_only(&self) -> Result<(), ChatError> {
        if self.files() { Ok(()) } else { Err(ChatError::Unsupported) }
    }

    /// Send `request`, whose `Ok` is followed by an id frame, and return that id.
    fn exchange_with_id(&mut self, request: Request, now_ms: u64, deadline: Instant) -> Result<[u8; 16], ChatError> {
        let id = match self.exchange(request, now_ms, 0, deadline)? {
            (id, Response::Ok { .. }) => id,
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        loop {
            for event in self.receive(now_ms, 0, deadline)? {
                if let ClientEvent::Id { id: answered, value } = event
                    && answered == id
                {
                    return Ok(value);
                }
            }
        }
    }

    /// A request that needs no room and never fails at the server, to keep an idle connection open.
    pub fn ping(&mut self, now_ms: u64, deadline: Instant) -> Result<(), ChatError> {
        self.request(Request::Ping, now_ms, 0, deadline).map(|_| ())
    }

    /// Follow the room and fetch events after its current cursor. Return the acknowledged head
    /// after the timeline reaches it. A gap or incomplete replay leaves the applied prefix visible.
    pub fn sync(&mut self, room: &str, direct: bool, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<u64, ChatError> {
        let (head, gap) = self.sync_once(room, direct, now_ms, local_minute, deadline)?;
        if !gap {
            return Ok(head);
        }
        self.current(room, head, now_ms, local_minute, deadline)?;
        // One recovery attempt per original operation, even when a busy room has lost another tail meanwhile.
        let (head, gap) = self.sync_once(room, direct, now_ms, local_minute, deadline)?;
        if gap {
            let reached = self.view(room).ok_or(ChatError::Closed)?.cursor();
            Err(ChatError::HistoryGap { reached, head })
        } else {
            // Without a terminal metadata snapshot, Sync can stop at a post before its file, thread or time
            // sidebands, or at an equal head before call metadata. Ping drains all of them before success.
            if !self.pins_saved() && !self.read_states() && !self.room_settings() && !self.guest_meetings_offered() {
                self.ping(now_ms, deadline)?;
            }
            Ok(head)
        }
    }

    /// A negotiated explicit gap ends this Sync only after its other metadata has arrived.
    fn sync_once(&mut self, room: &str, direct: bool, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<(u64, bool), ChatError> {
        if self.closed {
            return Err(ChatError::Closed);
        }
        let inbox = self.session.client_mut().inbox_mut();
        inbox.follow(room, direct);
        let start = inbox.view(room).ok_or(ChatError::Closed)?.cursor();
        let guest_lobby = self.guest_meetings_offered();
        let head = match self.request(Request::Sync { room: room.to_owned(), cursor: start }, now_ms, local_minute, deadline) {
            Err(error @ ChatError::Rejected(_)) if guest_lobby => {
                // A refused room has no lobby access, even if its last sync gave us a positive count.
                self.clear_guest_lobby_state(room);
                return Err(error);
            }
            result => result?,
        };
        let pins_saved = self.pins_saved();
        let read_states = self.read_states();
        let gap_replay = self.features() & FEATURE_GAP_REPLAY != 0;
        let room_settings = self.room_settings();
        let has_metadata = pins_saved || read_states || room_settings || guest_lobby;
        if guest_lobby {
            // The matched response is one frame. Its fresh lobby snapshot has yet to arrive, even at an equal head.
            self.session.client_mut().inbox_mut().view_mut(room).ok_or(ChatError::Closed)?.expect_guest_lobby_state();
        }
        if room_settings {
            self.session.client_mut().inbox_mut().view_mut(room).ok_or(ChatError::Closed)?.expect_room_settings();
        }
        if pins_saved {
            // receive() reads exactly one framed payload. Older sideband frames were drained before the matched
            // response, and this response cannot also consume its following pin snapshot.
            self.session.client_mut().inbox_mut().view_mut(room).ok_or(ChatError::Closed)?.expect_pin_state();
        }
        if read_states {
            self.session.client_mut().inbox_mut().view_mut(room).ok_or(ChatError::Closed)?.expect_read_state();
        }

        let has_received_metadata = |view: &RoomView| {
            (!pins_saved || (!view.awaiting_pin() && view.pin_revision().is_some_and(|revision| revision >= head)))
                && (!read_states || (!view.awaiting_read_state() && view.read_state().is_some_and(|state| state.head >= head)))
                && (!room_settings || (!view.awaiting_room_settings() && view.room_settings().is_some_and(|state| state.head >= head)))
                && (!guest_lobby || (!view.awaiting_guest_lobby_state() && view.guest_lobby_state().is_some_and(|state| state.head >= head)))
        };
        loop {
            let view = self.view(room).ok_or(ChatError::Closed)?;
            let reached = view.cursor();
            let metadata_received = has_received_metadata(view);
            if head < start {
                self.closed = true;
                return Err(ChatError::HistoryGap { reached, head });
            }
            if !gap_replay && view.needs_resync() && metadata_received {
                self.closed = !has_metadata;
                return Err(ChatError::HistoryGap { reached, head });
            }
            if reached >= head && metadata_received {
                return Ok((head, false));
            }
            // The metadata snapshot ends this sync even when retained history cannot replay its prefix.
            // Keep the authoritative metadata and a usable transport while reporting the history gap.
            if !gap_replay && has_metadata && metadata_received && reached < head {
                return Err(ChatError::HistoryGap { reached, head });
            }
            match self.receive(now_ms, local_minute, deadline) {
                Err(ChatError::Io(reason)) => return Err(ChatError::SyncIncomplete { reached, head, reason }),
                Err(error) => return Err(error),
                Ok(events) => {
                    for event in events {
                        if let ClientEvent::Gap { room: of, head: gap_head, after, .. } = event {
                            if !gap_replay || of != room || gap_head != head || after != start {
                                self.closed = true;
                                return Err(ChatError::UnexpectedResponse);
                            }
                            if !has_received_metadata(self.view(room).ok_or(ChatError::Closed)?) {
                                self.closed = true;
                                return Err(ChatError::UnexpectedResponse);
                            }
                            return Ok((head, true));
                        }
                    }
                }
            }
        }
    }

    fn current(&mut self, room: &str, gap_head: u64, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<(), ChatError> {
        let (id, head) = match self.exchange(Request::Current { room: room.to_owned() }, now_ms, local_minute, deadline)? {
            (id, Response::Ok { cursor }) => (id, cursor),
            (_, Response::Error { code, .. }) => {
                if self.guest_meetings_offered() {
                    self.clear_guest_lobby_state(room);
                }
                return Err(ChatError::Rejected(code));
            }
        };
        let reached = self.view(room).ok_or(ChatError::Closed)?.cursor();
        if head < reached || head < gap_head {
            self.closed = true;
            return Err(ChatError::UnexpectedResponse);
        }
        let window = self.read_window(id, room, Some(head), now_ms, deadline)?;
        let view = self.session.client_mut().inbox_mut().view_mut(room).ok_or(ChatError::Closed)?;
        view.install_current(window).map_err(|_| {
            self.closed = true;
            ChatError::UnexpectedResponse
        })
    }

    /// Whether the server offers windows of older messages (task T353).
    pub fn older_messages(&self) -> bool {
        self.features() & FEATURE_OLDER_MESSAGES != 0
    }

    /// Load messages of `range`, one of the ranges `room`'s view has not loaded (task T353). Returns how many were
    /// added. `Unsupported`, with nothing sent, without the feature.
    pub fn load_window(
        &mut self,
        room: &str,
        range: Unloaded,
        from: WindowFrom,
        now_ms: u64,
        local_minute: u16,
        deadline: Instant,
    ) -> Result<usize, ChatError> {
        if !self.older_messages() {
            return Err(ChatError::Unsupported);
        }
        let request = Request::Window { room: room.to_owned(), after: range.after, before: range.before, from };
        let (id, newer) = match self.exchange(request, now_ms, local_minute, deadline)? {
            (id, Response::Ok { cursor: newer @ 0..=1 }) => (id, newer == 1),
            (_, Response::Ok { .. }) => {
                self.closed = true;
                return Err(ChatError::UnexpectedResponse);
            }
            (_, Response::Error { code, .. }) => return Err(ChatError::Rejected(code)),
        };
        let window = self.read_window(id, room, None, now_ms, deadline)?;
        let view = self.session.client_mut().inbox_mut().view_mut(room).ok_or(ChatError::Closed)?;
        view.install_window(window, range, newer).map_err(|_| {
            self.closed = true;
            ChatError::UnexpectedResponse
        })
    }

    /// Read the pages that answer request `id`, staged away from the visible room. Without a `head` from the answer
    /// itself, the first page says it.
    fn read_window(&mut self, id: u32, room: &str, head: Option<u64>, now_ms: u64, deadline: Instant) -> Result<CurrentWindow, ChatError> {
        let mut staged = head.map(|head| CurrentWindow::new(room, head));
        loop {
            // Capture pages never enter the ordinary push path, so unexpected records cannot change the old view.
            let frame = self.read_frame(frame::MAX_FRAME, deadline)?;
            let (answered, page) = crewcraft_proto::current::decode_page(frame.payload()).map_err(|_| {
                self.closed = true;
                ChatError::UnexpectedResponse
            })?;
            if answered != id {
                self.closed = true;
                return Err(ChatError::UnexpectedResponse);
            }
            let mut window = staged.take().unwrap_or_else(|| CurrentWindow::new(room, page.head));
            let complete = window.page(page, frame.as_bytes().len()).map_err(|_| {
                self.closed = true;
                ChatError::UnexpectedResponse
            })?;
            if complete {
                // Seal the stream before installation. Ordinary receive refuses any page after the last flag;
                // Ping's matched reply proves no duplicate or surplus capture page was left unread.
                self.ping(now_ms, deadline)?;
                return Ok(window);
            }
            staged = Some(window);
        }
    }

    pub fn view(&mut self, room: &str) -> Option<&RoomView> {
        self.session.client_mut().inbox().view(room)
    }

    fn clear_guest_lobby_state(&mut self, room: &str) {
        if let Some(view) = self.session.client_mut().inbox_mut().view_mut(room) {
            let cursor = view.cursor();
            let head = view.guest_lobby_state().map_or(cursor, |state| state.head.max(cursor));
            view.expect_guest_lobby_state();
            view.set_guest_lobby_state(GuestLobbyState { head, revision: 0, waiting: 0 });
        }
    }

    fn authenticate(&mut self, opening: &Opening<'_>, deadline: Instant) -> Result<Zeroizing<String>, ChatError> {
        let request = Zeroizing::new(signin::encode_opening(opening).map_err(|_| ChatError::SignInProtocol)?);
        let framed = Zeroizing::new(frame::encode(&request).map_err(|_| ChatError::SignInProtocol)?);
        self.write_frame(&framed, deadline)?;

        let reply = self.read_frame(SIGN_IN_REPLY_LIMIT, deadline)?;
        match signin::decode_reply(reply.payload()).map_err(|_| ChatError::SignInProtocol)? {
            signin::Reply::Accepted { token } => Ok(Zeroizing::new(token.to_owned())),
            signin::Reply::Refused => Err(ChatError::SignInRefused),
            // An external-sign-in start is only an answer to BeginExternal (task T611a), never to these openings.
            signin::Reply::Ended | signin::Reply::ExternalStart { .. } => Err(ChatError::SignInProtocol),
        }
    }

    fn request(&mut self, request: Request, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<u64, ChatError> {
        match self.exchange(request, now_ms, local_minute, deadline)?.1 {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(ChatError::Rejected(code)),
        }
    }

    /// Send one request and return its id and matched response.
    fn exchange(&mut self, request: Request, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<(u32, Response), ChatError> {
        if self.closed {
            return Err(ChatError::Closed);
        }
        let request = match (self.marking, request) {
            (Some(importance), post @ (Request::Post { .. } | Request::PostFiles { .. } | Request::Quote { .. } | Request::Reply { .. })) => {
                if !self.marks() {
                    return Err(ChatError::Unsupported);
                }
                Request::Marked { importance, post: Box::new(post) }
            }
            (_, request) => request,
        };
        let frame = self.session.client_mut().send(request, now_ms).map_err(ChatError::Request)?;
        self.write_frame(&frame, deadline)?;

        // There is exactly one request in flight. Client::receive matches its id and ignores old ids.
        loop {
            let events = self.receive(now_ms, local_minute, deadline)?;
            if let Some(ClientEvent::Reply(RequestReply::Done { id, response, .. })) = events.into_iter().next() {
                return Ok((id, response));
            }
        }
    }

    fn receive(&mut self, now_ms: u64, local_minute: u16, deadline: Instant) -> Result<Vec<ClientEvent>, ChatError> {
        self.receive_for(now_ms, local_minute, deadline, None)
    }

    fn receive_for(&mut self, now_ms: u64, local_minute: u16, deadline: Instant, guest_request: Option<u32>) -> Result<Vec<ClientEvent>, ChatError> {
        let frame = self.read_frame(frame::MAX_FRAME, deadline)?;
        let events = self.session.receive(frame.as_bytes(), now_ms, local_minute).map_err(|error| {
            self.closed = true;
            ChatError::Session(error)
        })?;
        if events.iter().any(|event| match event {
            ClientEvent::Current { .. } | ClientEvent::Activity { .. } => true,
            ClientEvent::Guest { id, .. } => guest_request != Some(*id),
            _ => false,
        }) {
            self.closed = true;
            return Err(ChatError::UnexpectedResponse);
        }
        for event in &events {
            match event {
                // A meeting's system line is kept for its room, as call lines are (task T370b2).
                ClientEvent::MeetingLine { room, cursor, author, text, change, .. } => {
                    let text = crate::local_clock::meeting_line(crate::local_clock::clock(), *change, text);
                    let lines = self.meeting_lines.entry(room.clone()).or_default();
                    if lines.insert(*cursor, format!("{author} {text}")).is_none() {
                        self.meeting_changes += 1;
                    }
                }
                ClientEvent::Media { id, address, credential } => self.media = Some((*id, address.clone(), credential.clone())),
                ClientEvent::Answer { id, answer } => self.answer = Some((*id, answer.clone())),
                _ => {}
            }
        }
        Ok(events)
    }

    /// The meeting lines of `room` this session has seen, by cursor (task T370b2).
    pub fn meeting_lines(&self, room: &str) -> Vec<(u64, String)> {
        self.meeting_lines.get(room).map(|lines| lines.iter().map(|(cursor, text)| (*cursor, text.clone())).collect()).unwrap_or_default()
    }

    /// How many meeting lines this session has seen so far (task T370b2).
    pub fn meeting_changes(&self) -> u64 {
        self.meeting_changes
    }

    /// Allow each frame `frame_timeout` from now on, within the time of its operation.
    pub(crate) fn set_frame_timeout(&mut self, frame_timeout: Duration) {
        self.frame_timeout = frame_timeout;
    }

    fn prepare_frame(&mut self, deadline: Instant) -> Result<(), ChatError> {
        let now = Instant::now();
        if deadline <= now || self.frame_timeout.is_zero() {
            self.closed = true;
            return Err(ChatError::Io(io::ErrorKind::TimedOut));
        }
        let cutoff = now.checked_add(self.frame_timeout).map_or(deadline, |frame_deadline| frame_deadline.min(deadline));
        (self.set_deadline)(&mut self.stream, cutoff);
        Ok(())
    }

    fn write_frame(&mut self, frame: &[u8], deadline: Instant) -> Result<(), ChatError> {
        self.prepare_frame(deadline)?;
        self.stream.write_all(frame).and_then(|()| self.stream.flush()).map_err(|error| {
            self.closed = true;
            ChatError::Io(error.kind())
        })
    }

    fn read_frame(&mut self, limit: usize, deadline: Instant) -> Result<ReceivedFrame, ChatError> {
        self.prepare_frame(deadline)?;
        match frame::read_frame(&mut self.stream, limit) {
            Ok(Some(frame)) => Ok(frame),
            result => {
                self.closed = true;
                Err(ChatError::Io(result.err().map_or(io::ErrorKind::UnexpectedEof, |error| error.kind())))
            }
        }
    }
}

/// What the server answers to the start of an external sign-in (task T611g).
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalStart {
    pub issuer: String,
    pub client_id: String,
    pub authorization_endpoint: String,
    /// Bound by the server to this device; the provider puts it in the ID token.
    pub nonce: Zeroizing<String>,
}

impl std::fmt::Debug for ExternalStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalStart")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("authorization_endpoint", &self.authorization_endpoint)
            .finish_non_exhaustive()
    }
}

/// Ask the server to begin an external sign-in for this device (task T611g), over a stream that has authenticated the
/// device. `None` when the server has no identity provider, or refuses. The server then closes the connection: the
/// finish comes on a new one.
pub fn begin_external<S: Read + Write>(
    stream: &mut S,
    mut set_deadline: impl FnMut(&mut S, Instant),
    deadline: Instant,
) -> Result<Option<ExternalStart>, ChatError> {
    let request = signin::encode_opening(&Opening::BeginExternal).map_err(|_| ChatError::SignInProtocol)?;
    let framed = frame::encode(&request).map_err(|_| ChatError::SignInProtocol)?;
    set_deadline(stream, deadline);
    stream.write_all(&framed).and_then(|()| stream.flush()).map_err(|error| ChatError::Io(error.kind()))?;
    set_deadline(stream, deadline);
    let reply = match frame::read_frame(stream, EXTERNAL_START_LIMIT) {
        Ok(Some(reply)) => reply,
        Ok(None) => return Err(ChatError::Io(io::ErrorKind::UnexpectedEof)),
        Err(error) => return Err(ChatError::Io(error.kind())),
    };
    match signin::decode_reply(reply.payload()).map_err(|_| ChatError::SignInProtocol)? {
        signin::Reply::ExternalStart { issuer, client_id, authorization_endpoint, nonce } => Ok(Some(ExternalStart {
            issuer: issuer.to_owned(),
            client_id: client_id.to_owned(),
            authorization_endpoint: authorization_endpoint.to_owned(),
            nonce: Zeroizing::new(nonce.to_owned()),
        })),
        signin::Reply::Refused => Ok(None),
        _ => Err(ChatError::SignInProtocol),
    }
}

/// End the session `token` belongs to (task T240), over a stream whose device that session belongs to: the server
/// revokes it and answers `Ended` whether or not there was one. `set_deadline` bounds each frame as in `connect`.
pub fn end_session<S: Read + Write>(
    stream: &mut S,
    mut set_deadline: impl FnMut(&mut S, Instant),
    token: &str,
    deadline: Instant,
) -> Result<(), ChatError> {
    let request = Zeroizing::new(signin::encode_opening(&Opening::End { token }).map_err(|_| ChatError::SignInProtocol)?);
    let framed = Zeroizing::new(frame::encode(&request).map_err(|_| ChatError::SignInProtocol)?);
    set_deadline(stream, deadline);
    stream.write_all(&framed).and_then(|()| stream.flush()).map_err(|error| ChatError::Io(error.kind()))?;
    set_deadline(stream, deadline);
    let reply = match frame::read_frame(stream, SIGN_IN_REPLY_LIMIT) {
        Ok(Some(reply)) => reply,
        Ok(None) => return Err(ChatError::Io(io::ErrorKind::UnexpectedEof)),
        Err(error) => return Err(ChatError::Io(error.kind())),
    };
    match signin::decode_reply(reply.payload()).map_err(|_| ChatError::SignInProtocol)? {
        signin::Reply::Ended => Ok(()),
        _ => Err(ChatError::SignInProtocol),
    }
}

/// The invitation as a link for `endpoint`, which is what a person passes on.
fn invited(endpoint: &ServerEndpoint, invitation: &crewcraft_proto::administration::Invitation) -> Result<Invited, ChatError> {
    let link = endpoint.invitation_link(&invitation.code, invitation.organization).ok_or(ChatError::UnexpectedResponse)?;
    Ok(Invited { link, expires_ms: invitation.expires_ms })
}
