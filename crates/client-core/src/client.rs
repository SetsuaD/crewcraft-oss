//! The client side of a connection: requests out; replies and pushes in. Frames (`proto::frame`, T100) carry requests
//! (`proto::request`, T124) one way and responses and pushes (`proto::push`, T131) the other. Replies are matched by
//! `requests::Requests` (T129) and pushes go to `inbox::Inbox` (T132). Task T136.

use crewcraft_proto::call_acts;
use crewcraft_proto::frame::{Decoder, FrameError};
use crewcraft_proto::message::CodecError;
use crewcraft_proto::push::{Push, decode_push};
use crewcraft_proto::request::{
    ANSWER_TAG, BYTES_TAG, CONTINUED_TAG, FILES_TAG, HITS_TAG, ID_TAG, ListedFile, MEDIA_TAG, ROOMS_TAG, Request, SAVED_TAG, SavedPage, SearchHit,
    decode_answer, decode_bytes, decode_continued, decode_files, decode_hits, decode_id, decode_media, decode_rooms, decode_saved,
};

use crate::inbox::Inbox;
use crate::notify::{Notify, Settings};
use crate::requests::{Reply, Requests};
use crate::timeline::Apply;

/// The Activity selection shared with the I/O-free UI command model (T347).
pub use crewcraft_proto::activity::ActivityFilter;
pub use crewcraft_proto::members::{Changes, MemberChange, MemberRole, Members};
pub use crewcraft_proto::room_details::Detail;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    /// A response frame, as `Requests::on_reply` matched it (`Done` or `Unknown`).
    Reply(Reply),
    /// A push for a followed room, as `Inbox::on_push` applied it.
    Pushed { room: String, apply: Apply, notify: Notify },
    /// A push for a room not followed (nothing changed).
    Ignored { room: String },
    /// The room list that follows the `Ok` answering `ListRooms` request `id`.
    Rooms { id: u32, rooms: Vec<String> },
    /// Which rooms of the list answering `ListRooms` request `id` are direct messages, right after `Rooms` (task T318).
    Directs { id: u32, directs: Vec<crewcraft_proto::direct::Direct> },
    /// The name and topic of each room of the list answering `ListRooms` request `id`, after `Rooms` (task T319c).
    RoomDetails { id: u32, rooms: Vec<crewcraft_proto::room_details::RoomDetail> },
    /// The listed rooms where not everyone can write, after the details that answer `ListRooms` request `id` (task T521).
    Posting { id: u32, rooms: Vec<(String, crewcraft_proto::posting::Rule)> },
    /// The listed rooms that keep their messages for some days only, after the frames above (task T639).
    KeptRooms { id: u32, rooms: Vec<(String, u32)> },
    /// The listed rooms that are channels of several teams, before `Teams` of the same request (task T539).
    SharedChannels { id: u32, channels: Vec<crewcraft_proto::teams::SharedChannel> },
    /// The person's teams and which of the listed rooms are their channels, the last of what answers `ListRooms` request
    /// `id` (task T533).
    Teams { id: u32, teams: Vec<crewcraft_proto::teams::Team> },
    /// The listed rooms that somebody archived, after the details that answer `ListRooms` request `id` (task T509).
    ArchivedRooms { id: u32, rooms: Vec<String> },
    /// This device's new certificate, answering `RenewCertificate` request `id` (task T242).
    Renewed { id: u32, renewed: crewcraft_proto::renewal::Renewed },
    /// A newer version of the app, answering `AppUpdate` request `id` (task T413a).
    AppOffer { id: u32, offer: crewcraft_proto::app_update::Offer },
    /// The hits that follow the `Ok` answering `Search` request `id` (task T320c).
    Hits { id: u32, hits: Vec<SearchHit> },
    /// The files frame answering `ListFiles` request `id` (task T331a).
    Files { id: u32, files: Vec<ListedFile> },
    /// A page of the person's saved messages in their current state (T343).
    Saved { id: u32, page: SavedPage },
    /// One bounded, current-membership Activity result matched to a request (T347).
    Activity { id: u32, snapshot: crewcraft_proto::activity::ActivitySnapshot },
    /// One bounded current-state page; its framed byte count includes the four-byte length prefix (T345).
    Current { id: u32, page: crewcraft_proto::current::CurrentPage, framed_bytes: usize },
    /// The person's own settings for their rooms, answering `ListRoomSettings` request `id` (T346).
    RoomSettings { id: u32, rows: Vec<crewcraft_proto::room_settings::ListedRoomSettings> },
    /// Every room's head and the person's change stamp for it, answering `RoomStamps` request `id` (T354).
    RoomStamps { id: u32, rows: Vec<crewcraft_proto::room_stamps::RoomStamp> },
    /// The person's own sections of their room list, answering `ListSections` request `id` (T447).
    Sections { id: u32, revision: u64, sections: Vec<crewcraft_proto::sections::Section> },
    /// The person's own devices, answering `ListDevices` request `id` (T469).
    Devices { id: u32, devices: Vec<crewcraft_proto::devices::OwnDevice> },
    /// The groups with people in a room, answering `ListGroups` request `id` (T520).
    Groups { id: u32, groups: Vec<crewcraft_proto::people_groups::Group> },
    /// Earlier versions of a message, answering `ListVersions` request `id`: newest first, and the number of the first (T479).
    Versions { id: u32, first: u32, versions: Vec<crewcraft_proto::versions::EarlierVersion> },
    /// Who is there, answering `Here` request `id` (T481).
    Presence { id: u32, presence: crewcraft_proto::presence::Presence },
    /// Who else writes in the room that `Writing` request `id` asked about (T483).
    Writing { id: u32, people: Vec<String> },
    /// People of the server or an invitation, answering `Administer` request `id` (T572).
    Administration { id: u32, answer: crewcraft_proto::administration::AdminAnswer },
    /// The rooms or messages `LookInto` request `id` asked for, and whether there are more (T495).
    Looked { id: u32, more: bool, page: crewcraft_proto::look_into::Page },
    /// What is behind the links `LinkPreviews` request `id` asked about, in that order (T579).
    LinkPreviews { id: u32, rows: Vec<crewcraft_proto::link_previews::Looked> },
    /// How the organization wants the app to look, with the hash the server gives, answering `ServerLook` request `id`; `None` when
    /// it is the one the request named (T653).
    ServerLook { id: u32, look: crewcraft_proto::server_look::Brought },
    /// What became of the feedback of `Feedback` request `id` (T506).
    Feedback { id: u32, answer: crewcraft_proto::feedback::Answer },
    /// The part of a library that `Library` request `id` asked for (T541).
    Shelf { id: u32, page: crewcraft_proto::library::Page },
    /// The versions of a document that `Library` request `id` asked for (T541).
    DocVersions { id: u32, versions: Vec<crewcraft_proto::library::Version> },
    /// The documents `Library` request `id` found, and whether there are more (T546).
    Documents { id: u32, more: bool, found: Vec<crewcraft_proto::library::FoundDocument> },
    /// The links to a document that `Library` request `id` asked for (T544).
    DocLinks { id: u32, links: Vec<crewcraft_proto::library_shares::Link> },
    /// The document behind the link that `Library` request `id` opened (T544).
    SharedDoc { id: u32, shared: crewcraft_proto::library_shares::Shared },
    /// The files `FindFiles` request `id` asked for, and whether there are more (T493).
    FilePage { id: u32, more: bool, files: Vec<crewcraft_proto::file_pages::PagedFile> },
    /// What `Find` request `id` found, and whether there is more (T492).
    Found { id: u32, more: bool, found: Vec<crewcraft_proto::find::Found> },
    /// The polls of a room, which `Polls` request `id` asked for (T488).
    Polls { id: u32, answer: crewcraft_proto::polls::Answer },
    /// The person's messages that wait to be sent, which `Waiting` request `id` asked for (T487).
    Waiting { id: u32, waiting: Vec<crewcraft_proto::later::Waiting> },
    /// The messages services suggest to the person, which `Suggestions` request `id` asked for (T553).
    Suggestions { id: u32, suggestions: Vec<crewcraft_proto::suggestions::Suggested> },
    /// The messages people reported, which `Reports` request `id` asked for (T486).
    Reports { id: u32, reports: crewcraft_proto::reports::Reports },
    /// Who has read how far in the room that `Receipts` request `id` asked about (T485).
    Receipts { id: u32, receipts: crewcraft_proto::receipts::Receipts },
    /// Calls the person had or missed, answering `ListCalls` request `id`: newest first, and whether there are older ones (T480).
    PastCalls { id: u32, more: bool, calls: Vec<crewcraft_proto::call_history::PastCall> },
    /// When people work, answering `WorkHours` request `id` (T559).
    WorkHours { id: u32, all: crewcraft_proto::work_hours::AllHours },
    /// People found or a card, answering `Directory` request `id` (T560).
    Directory { id: u32, answer: crewcraft_proto::directory::DirectoryAnswer },
    /// Who has a picture or one of them, answering `Picture` request `id` (T561).
    Picture { id: u32, answer: crewcraft_proto::pictures::PictureAnswer },
    /// The server's stickers, for `Stickers` request `id` (T641).
    Stickers { id: u32, stickers: Vec<crewcraft_proto::stickers::Sticker> },
    /// The places to meet, or which meetings have one, for `Venues` request `id` (T648).
    Venues { id: u32, answer: crewcraft_proto::venues::VenueAnswer },
    /// The tabs of a room, for `Tabs` request `id` (T645).
    Tabs { id: u32, tabs: crewcraft_proto::tabs::Tabs },
    /// The notes that `MeetingNotes` or `Tabs` request `id` asked about (T558, T645).
    Notes { id: u32, notes: crewcraft_proto::meeting_notes::Notes },
    /// The roles of the meeting that `MeetingRoles` request `id` is about (T566).
    MeetingRoles { id: u32, roles: crewcraft_proto::call_roles::MeetingRoles },
    /// Meetings that repeat, answering `MeetingSeries` request `id` (T569).
    Series { id: u32, meetings: Vec<crewcraft_proto::series::Occurrence> },
    /// When the people of a room are taken, answering `FreeTimes` request `id` (T571).
    FreeTimes { id: u32, all: crewcraft_proto::free_times::Everybody },
    /// Who comes to meetings, answering `MeetingAnswers` request `id` (T570).
    Answers { id: u32, answered: crewcraft_proto::answers::Answered },
    /// Who came to the meeting that `Attendance` request `id` asked about (T557).
    Attendance { id: u32, attendance: crewcraft_proto::attendance::Attendance },
    /// How the call is that `CallAct` request `id` was about (T510).
    CallNow { id: u32, now: crewcraft_proto::call_acts::CallNow },
    /// Explicit missing event history, sent after this Sync's other metadata (T345).
    Gap { room: String, head: u64, after: u64, oldest: u64 },
    /// The upload or file id that follows the `Ok` answering an upload request `id` (task T330e).
    Id { id: u32, value: [u8; 16] },
    /// The bytes that follow the `Ok` answering `Download` request `id` (task T330e).
    Bytes { id: u32, data: Vec<u8> },
    /// The media server's address and this device's media credential, after the `Ok` answering `CallStart` or
    /// `CallJoin` request `id` with `FEATURE_MEDIA` (task T360b2). The credential goes into a `CallOffer`.
    Media { id: u32, address: String, credential: Vec<u8> },
    /// The media server's WebRTC answer (SDP) to the offer of `CallOffer` request `id` (task T360b6).
    Answer { id: u32, answer: String },
    /// The room an archive continues in, after the `Ok` answering `Continue` request `id` (task T352).
    Continued { id: u32, room: String },
    /// The people `FindPeople` request `id` found, after its `Ok` (task T317).
    People { id: u32, found: crewcraft_proto::new_room::FoundPeople },
    /// The people of a room, after the `Ok` answering `ListMembers` request `id` (task T319a).
    Members { id: u32, members: crewcraft_proto::members::Members },
    /// The members of that room who can post though only admins may, before `Members` of the same request (task T540).
    Posters { id: u32, people: Vec<String> },
    /// The room `CreateRoom` request `id` made (task T317) or `OpenDirect` request `id` opened (task T318), after its `Ok`.
    RoomMade { id: u32, room: String },
    /// The meetings frame answering `MeetingSave` or `MeetingList` request `id` (task T370a).
    Meetings { id: u32, page: crewcraft_proto::meeting::MeetingPage },
    /// A staff guest-meeting result, correlated with its request by `guest::GuestRequest` (T370c).
    Guest { id: u32, reply: crewcraft_proto::guest::GuestReply },
    /// A meeting's system line, newly applied to its followed room (after that push's `Pushed`; task T370a). A calendar
    /// showing the meeting asks again.
    MeetingLine {
        room: String,
        cursor: u64,
        meeting: u64,
        change: crewcraft_proto::meeting::MeetingChange,
        version: u64,
        author: String,
        text: String,
    },
}

/// A fatal error: the connection must be closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientError {
    /// The frame layer refused the bytes.
    Frame(FrameError),
    /// A frame is neither a response nor a push, or does not decode: `Truncated` for an empty frame, `BadKind(byte)` when
    /// its first byte is neither a response tag (128, 129), a push tag (64 to 67, or 70 for a message's files), the
    /// room-list tag (131) nor the hits tag (132), otherwise the decoder's error.
    Malformed(CodecError),
}

pub struct Client {
    requests: Requests,
    inbox: Inbox,
    decoder: Decoder,
}

impl Client {
    /// A client for `me`, following no rooms, with these notification settings; request ids start at 1.
    pub fn new(me: &str, settings: Settings) -> Self {
        Self { requests: Requests::new(), inbox: Inbox::new(me, settings), decoder: Decoder::new() }
    }

    /// The bytes to send for `request`: `Requests::send` at `now_ms`, framed (`frame::encode`). Errors as
    /// `Requests::send` (nothing is sent or remembered).
    pub fn send(&mut self, request: Request, now_ms: u64) -> Result<Vec<u8>, CodecError> {
        self.send_tracked(request, now_ms).map(|(_, frame)| frame)
    }

    pub(crate) fn send_tracked(&mut self, request: Request, now_ms: u64) -> Result<(u32, Vec<u8>), CodecError> {
        let (id, payload) = self.requests.send(request, now_ms)?;
        match crewcraft_proto::frame::encode(&payload) {
            Ok(frame) => Ok((id, frame)),
            Err(_) => Err(CodecError::FieldLength),
        }
    }

    /// Feed received bytes. They are buffered until they form whole frames. Each complete frame, in order, is told apart
    /// by its first byte: a response goes to `Requests::on_reply` (`Reply`; a `Reply::Malformed` is fatal, as
    /// `Malformed` with its error); a push is decoded (`decode_push`) and goes to `Inbox::on_push` at `now_ms` and
    /// `local_minute` (`Pushed`, or `Ignored` for a room not followed); a room list is decoded (`decode_rooms`) and
    /// reported as `Rooms`. Returns the events in order. On a fatal error,
    /// returns only the error.
    pub fn receive(&mut self, bytes: &[u8], now_ms: u64, local_minute: u16) -> Result<Vec<ClientEvent>, ClientError> {
        self.decoder.push(bytes);
        let mut events = Vec::new();

        loop {
            let payload = match self.decoder.next_frame() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(e) => return Err(ClientError::Frame(e)),
            };

            if payload.is_empty() {
                return Err(ClientError::Malformed(CodecError::Truncated));
            }

            let first = payload[0];

            if (128..=129).contains(&first) {
                let reply = self.requests.on_reply(&payload);
                match reply {
                    Reply::Malformed(e) => return Err(ClientError::Malformed(e)),
                    _ => events.push(ClientEvent::Reply(reply)),
                }
            } else if (64..=67).contains(&first)
                || first == crewcraft_proto::push::ATTACHED
                || first == crewcraft_proto::push::THREADED
                || first == crewcraft_proto::push::QUOTED
                || first == crewcraft_proto::push::FORWARDED
                || first == crewcraft_proto::push::MARKED
                || first == crewcraft_proto::push::REACTED
                || first == crewcraft_proto::push::ARCHIVED
                || first == crewcraft_proto::push::SENT
                || first == crewcraft_proto::push::CALL_LINE
                || first == crewcraft_proto::push::CALL_STATE
                || first == crewcraft_proto::push::CALL_KEYS
                || first == crewcraft_proto::push::CALL_SEALED
                || first == crewcraft_proto::push::CALL_GUESTS
                || first == crewcraft_proto::push::CALL_RUNG
                || first == crewcraft_proto::push::PINNED
                || first == crewcraft_proto::push::READ_STATE
                || first == crewcraft_proto::push::GAP
                || first == crewcraft_proto::push::CONTINUED
                || first == crewcraft_proto::push::ROOM_SETTINGS
                || first == crewcraft_proto::push::MEETING_LINE
                || first == crewcraft_proto::push::GUEST_LOBBY_STATE
                || first == crewcraft_proto::push::ROOM_LINE
            {
                let push = decode_push(&payload).map_err(ClientError::Malformed)?;
                if let Push::Gap { room, cursor, after, oldest } = push {
                    self.inbox.on_push(Push::Gap { room: room.clone(), cursor, after, oldest }, now_ms, local_minute);
                    events.push(ClientEvent::Gap { room, head: cursor, after, oldest });
                    continue;
                }
                let room = match &push {
                    Push::Posted { room, .. } => room.clone(),
                    Push::Edited { room, .. } => room.clone(),
                    Push::Deleted { room, .. } => room.clone(),
                    Push::Other { room, .. } => room.clone(),
                    Push::Attached { room, .. }
                    | Push::Threaded { room, .. }
                    | Push::Quoted { room, .. }
                    | Push::Forwarded { room, .. }
                    | Push::Marked { room, .. }
                    | Push::Reacted { room, .. } => room.clone(),
                    Push::Archived { room, .. } | Push::Sent { room, .. } => room.clone(),
                    Push::CallLine { room, .. } | Push::CallState { room, .. } => room.clone(),
                    Push::CallKeys { room, .. } | Push::CallSealed { room, .. } | Push::CallGuests { room, .. } => room.clone(),
                    Push::CallRung { room, .. } => room.clone(),
                    Push::Pinned { room, .. } => room.clone(),
                    Push::ReadState { room, .. } => room.clone(),
                    Push::Gap { room, .. } => room.clone(),
                    Push::Continued { room, .. } => room.clone(),
                    Push::RoomSettings { room, .. } => room.clone(),
                    Push::MeetingLine { room, .. } => room.clone(),
                    Push::GuestLobbyState { room, .. } => room.clone(),
                    Push::RoomLine { room, .. } => room.clone(),
                };
                let line = match &push {
                    Push::MeetingLine { room, cursor, meeting, change, version, author, text } => Some(ClientEvent::MeetingLine {
                        room: room.clone(),
                        cursor: *cursor,
                        meeting: *meeting,
                        change: *change,
                        version: *version,
                        author: author.clone(),
                        text: text.clone(),
                    }),
                    _ => None,
                };
                match self.inbox.on_push(push, now_ms, local_minute) {
                    Some((apply, notify)) => {
                        events.push(ClientEvent::Pushed { room, apply, notify });
                        if apply == Apply::Applied {
                            events.extend(line);
                        }
                    }
                    None => events.push(ClientEvent::Ignored { room }),
                }
            } else if first == ROOMS_TAG {
                let (id, rooms) = decode_rooms(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Rooms { id, rooms });
            } else if first == crewcraft_proto::direct::DIRECTS_TAG {
                let (id, directs) = crewcraft_proto::direct::decode_directs(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Directs { id, directs });
            } else if first == crewcraft_proto::room_details::DETAILS_TAG {
                let (id, rooms) = crewcraft_proto::room_details::decode_details(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::RoomDetails { id, rooms });
            } else if first == crewcraft_proto::posting::POSTING_TAG {
                let (id, rooms) = crewcraft_proto::posting::decode_posting(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Posting { id, rooms });
            } else if first == crewcraft_proto::keeping::KEPT_ROOMS_TAG {
                let (id, rooms) = crewcraft_proto::keeping::decode_kept_rooms(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::KeptRooms { id, rooms });
            } else if first == crewcraft_proto::teams::SHARED_TAG {
                let (id, channels) = crewcraft_proto::teams::decode_shared(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::SharedChannels { id, channels });
            } else if first == crewcraft_proto::teams::TEAMS_TAG {
                let (id, teams) = crewcraft_proto::teams::decode_teams(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Teams { id, teams });
            } else if first == crewcraft_proto::room_details::ARCHIVED_ROOMS_TAG {
                let (id, rooms) = crewcraft_proto::room_details::decode_archived(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::ArchivedRooms { id, rooms });
            } else if first == crewcraft_proto::renewal::RENEWED_TAG {
                let (id, renewed) = crewcraft_proto::renewal::decode_renewed(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Renewed { id, renewed });
            } else if first == crewcraft_proto::app_update::OFFER_TAG {
                let (id, offer) = crewcraft_proto::app_update::decode_offer(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::AppOffer { id, offer });
            } else if first == FILES_TAG {
                let (id, files) = decode_files(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Files { id, files });
            } else if first == HITS_TAG {
                let (id, hits) = decode_hits(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Hits { id, hits });
            } else if first == SAVED_TAG {
                let (id, page) = decode_saved(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Saved { id, page });
            } else if first == crewcraft_proto::room_settings::ROOM_SETTINGS_TAG {
                let (id, rows) = crewcraft_proto::room_settings::decode_list(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::RoomSettings { id, rows });
            } else if first == crewcraft_proto::room_stamps::ROOM_STAMPS_TAG {
                let (id, rows) = crewcraft_proto::room_stamps::decode_stamps(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::RoomStamps { id, rows });
            } else if first == crewcraft_proto::sections::SECTIONS_TAG {
                let (id, revision, sections) = crewcraft_proto::sections::decode_sections(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Sections { id, revision, sections });
            } else if first == crewcraft_proto::devices::DEVICES_TAG {
                let (id, devices) = crewcraft_proto::devices::decode_devices(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Devices { id, devices });
            } else if first == crewcraft_proto::versions::VERSIONS_TAG {
                let (id, first, versions) = crewcraft_proto::versions::decode_versions(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Versions { id, first, versions });
            } else if first == crewcraft_proto::people_groups::GROUPS_TAG {
                let (id, groups) = crewcraft_proto::people_groups::decode_groups(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Groups { id, groups });
            } else if first == crewcraft_proto::presence::PRESENCE_TAG {
                let (id, presence) = crewcraft_proto::presence::decode_presence(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Presence { id, presence });
            } else if first == crewcraft_proto::feedback::FEEDBACK_TAG {
                let (id, answer) = crewcraft_proto::feedback::decode_answer(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Feedback { id, answer });
            } else if first == crewcraft_proto::server_look::SERVER_LOOK_TAG {
                let (id, look) = crewcraft_proto::server_look::decode_answer(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::ServerLook { id, look });
            } else if first == crewcraft_proto::link_previews::LINK_PREVIEWS_TAG {
                let (id, rows) = crewcraft_proto::link_previews::decode_looked(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::LinkPreviews { id, rows });
            } else if first == crewcraft_proto::administration::ADMINISTRATION_TAG {
                let (id, answer) = crewcraft_proto::administration::decode_administration(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Administration { id, answer });
            } else if first == crewcraft_proto::look_into::LOOK_TAG {
                let (id, more, page) = crewcraft_proto::look_into::decode_page(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Looked { id, more, page });
            } else if first == crewcraft_proto::library::PAGE_TAG {
                let (id, page) = crewcraft_proto::library::decode_page(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Shelf { id, page });
            } else if first == crewcraft_proto::library::FOUND_TAG {
                let (id, more, found) = crewcraft_proto::library::decode_found(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Documents { id, more, found });
            } else if first == crewcraft_proto::library_shares::LINKS_TAG {
                let (id, links) = crewcraft_proto::library_shares::decode_links(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::DocLinks { id, links });
            } else if first == crewcraft_proto::library_shares::SHARED_TAG {
                let (id, shared) = crewcraft_proto::library_shares::decode_shared(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::SharedDoc { id, shared });
            } else if first == crewcraft_proto::library::VERSIONS_TAG {
                let (id, versions) = crewcraft_proto::library::decode_versions(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::DocVersions { id, versions });
            } else if first == crewcraft_proto::file_pages::PAGE_TAG {
                let (id, more, files) = crewcraft_proto::file_pages::decode_page(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::FilePage { id, more, files });
            } else if first == crewcraft_proto::find::FOUND_TAG {
                let (id, more, found) = crewcraft_proto::find::decode_found(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Found { id, more, found });
            } else if first == crewcraft_proto::polls::POLLS_TAG {
                let (id, answer) = crewcraft_proto::polls::decode_polls(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Polls { id, answer });
            } else if [crewcraft_proto::later::WAITING_TAG, crewcraft_proto::later::REPEATING_TAG].contains(&first) {
                let (id, waiting) = crewcraft_proto::later::decode_waiting(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Waiting { id, waiting });
            } else if first == crewcraft_proto::suggestions::SUGGESTIONS_TAG {
                let (id, suggestions) = crewcraft_proto::suggestions::decode_suggestions(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Suggestions { id, suggestions });
            } else if first == crewcraft_proto::reports::REPORTS_TAG {
                let (id, reports) = crewcraft_proto::reports::decode_reports(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Reports { id, reports });
            } else if first == crewcraft_proto::receipts::RECEIPTS_TAG {
                let (id, receipts) = crewcraft_proto::receipts::decode_receipts(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Receipts { id, receipts });
            } else if first == crewcraft_proto::writing::WRITING_TAG {
                let (id, people) = crewcraft_proto::writing::decode_writing(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Writing { id, people });
            } else if matches!(first, call_acts::CALL_NOW_TAG | call_acts::CALL_ROLES_TAG | call_acts::CALL_HELD_TAG | call_acts::CALL_GROUPS_TAG) {
                let (id, now) = call_acts::decode_call_now(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::CallNow { id, now });
            } else if first == crewcraft_proto::work_hours::WORK_HOURS_TAG {
                let (id, all) = crewcraft_proto::work_hours::decode_work_hours(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::WorkHours { id, all });
            } else if first == crewcraft_proto::directory::DIRECTORY_TAG {
                let (id, answer) = crewcraft_proto::directory::decode_directory(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Directory { id, answer });
            } else if first == crewcraft_proto::pictures::PICTURE_TAG {
                let (id, answer) = crewcraft_proto::pictures::decode_picture(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Picture { id, answer });
            } else if first == crewcraft_proto::stickers::STICKERS_TAG {
                let (id, stickers) = crewcraft_proto::stickers::decode_stickers(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Stickers { id, stickers });
            } else if first == crewcraft_proto::venues::VENUES_TAG {
                let (id, answer) = crewcraft_proto::venues::decode_venues(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Venues { id, answer });
            } else if first == crewcraft_proto::tabs::TABS_TAG {
                let (id, tabs) = crewcraft_proto::tabs::decode_tabs(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Tabs { id, tabs });
            } else if first == crewcraft_proto::meeting_notes::NOTES_TAG {
                let (id, notes) = crewcraft_proto::meeting_notes::decode_notes(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Notes { id, notes });
            } else if first == crewcraft_proto::call_roles::MEETING_ROLES_TAG {
                let (id, roles) = crewcraft_proto::call_roles::decode_meeting_roles(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::MeetingRoles { id, roles });
            } else if first == crewcraft_proto::free_times::FREE_TIMES_TAG {
                let (id, all) = crewcraft_proto::free_times::decode_free_times(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::FreeTimes { id, all });
            } else if first == crewcraft_proto::answers::ANSWERS_TAG {
                let (id, answered) = crewcraft_proto::answers::decode_answers(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Answers { id, answered });
            } else if first == crewcraft_proto::series::SERIES_TAG {
                let (id, meetings) = crewcraft_proto::series::decode_series(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Series { id, meetings });
            } else if first == crewcraft_proto::attendance::ATTENDANCE_TAG {
                let (id, attendance) = crewcraft_proto::attendance::decode_attendance(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Attendance { id, attendance });
            } else if first == crewcraft_proto::call_history::CALLS_TAG {
                let (id, more, calls) = crewcraft_proto::call_history::decode_calls(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::PastCalls { id, more, calls });
            } else if first == crewcraft_proto::current::CURRENT_TAG {
                let (id, page) = crewcraft_proto::current::decode_page(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Current { id, page, framed_bytes: payload.len() + 4 });
            } else if first == crewcraft_proto::activity::ACTIVITY_TAG {
                let (id, snapshot) = crewcraft_proto::activity::decode_snapshot(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Activity { id, snapshot });
            } else if first == ID_TAG {
                let (id, value) = decode_id(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Id { id, value });
            } else if first == BYTES_TAG {
                let (id, data) = decode_bytes(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Bytes { id, data });
            } else if first == MEDIA_TAG {
                let (id, address, credential) = decode_media(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Media { id, address, credential });
            } else if first == CONTINUED_TAG {
                let (id, room) = decode_continued(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Continued { id, room });
            } else if first == crewcraft_proto::new_room::PEOPLE_TAG {
                let (id, found) = crewcraft_proto::new_room::decode_people(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::People { id, found });
            } else if first == crewcraft_proto::posting::POSTERS_TAG {
                let (id, people) = crewcraft_proto::posting::decode_posters(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Posters { id, people });
            } else if first == crewcraft_proto::members::MEMBERS_TAG {
                let (id, members) = crewcraft_proto::members::decode_members(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Members { id, members });
            } else if first == crewcraft_proto::new_room::ROOM_TAG {
                let (id, room) = crewcraft_proto::new_room::decode_room(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::RoomMade { id, room });
            } else if first == crewcraft_proto::meeting::MEETINGS_TAG {
                let (id, page) = crewcraft_proto::meeting::decode_meetings(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Meetings { id, page });
            } else if first == crewcraft_proto::guest::GUEST_TAG {
                let (id, reply) = crewcraft_proto::guest::decode_guest(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Guest { id, reply });
            } else if first == ANSWER_TAG {
                let (id, answer) = decode_answer(&payload).map_err(ClientError::Malformed)?;
                events.push(ClientEvent::Answer { id, answer });
            } else {
                return Err(ClientError::Malformed(CodecError::BadKind(first)));
            }
        }

        Ok(events)
    }

    /// Requests whose time is up (as `Requests::expire`).
    pub fn expire(&mut self, now_ms: u64) -> Vec<(u32, Request)> {
        self.requests.expire(now_ms)
    }

    pub fn inbox(&self) -> &Inbox {
        &self.inbox
    }

    /// To follow rooms, send messages from a room view, or apply a snapshot.
    pub fn inbox_mut(&mut self) -> &mut Inbox {
        &mut self.inbox
    }
}
