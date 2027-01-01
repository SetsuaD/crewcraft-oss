//! One request from a signed-in user, applied to the server: the server side of `proto::request` (T124) over
//! `server::Server` (T122). Task T128.

use crewcraft_proto::message::MAX_NAME;
use crewcraft_proto::request::{MAX_ROOMS, Request, Response};

use crate::durable::{DurableError, DurableServer};
use crate::room::RoomError;
use crate::room_service::ServiceError;
use crate::server::{Server, ServerError};

/// Error codes carried in `Response::Error`. Codes are the contract: `detail` is always empty, so no text about other
/// rooms or users leaks out.
///
/// A room the user is not a member of answers `E_NO_SUCH_ROOM`, exactly like a room that does not exist, so a
/// non-member cannot probe which rooms exist.
pub const E_NO_SUCH_ROOM: u16 = 1;
pub const E_RATE_LIMITED: u16 = 2;
/// `Service(NotAllowed)` and `Service(Room(Forbidden))`; a notice's person took the service out of its room (task T621).
pub const E_NOT_ALLOWED: u16 = 3;
/// `Service(EmptyText)` and `Service(TooLong)`.
pub const E_BAD_TEXT: u16 = 4;
pub const E_NO_SUCH_MESSAGE: u16 = 5;
/// An upload that cannot be accepted: a bad name or size, a chunk outside it, bytes that do not match (task T330b).
pub const E_BAD_FILE: u16 = 6;
/// This server keeps no files (task T330b).
pub const E_NO_STORAGE: u16 = 7;
/// No such upload in progress for this person (task T330b).
pub const E_NO_SUCH_UPLOAD: u16 = 8;
/// No such file, or not one this person can reach (task T330d); no such folder or document in the library (task T541).
pub const E_NO_SUCH_FILE: u16 = 9;
/// A post's files are not the poster's own unattached uploads in that room (task T330c).
pub const E_BAD_ATTACHMENT: u16 = 10;
/// No such open call in the room, or the person is not in it (task T360a1): the client leaves the call.
pub const E_NO_SUCH_CALL: u16 = 11;
/// The upload would take the person past their storage quota (task T332a).
pub const E_OVER_QUOTA: u16 = 12;
/// A meeting edit or cancel carried a version that is no longer current (task T370a), or a person's sections were changed
/// on another device since (task T447), or somebody else saved a version of a document (task T541): reload, never resend blindly.
pub const E_CONFLICT: u16 = 13;
/// No such meeting, or one in a room the person is not in (task T370a).
pub const E_NO_SUCH_MEETING: u16 = 14;
/// A private activity watermark cannot be advanced beyond the signed-in person's issued activity head (T347).
pub const E_ACTIVITY_POSITION: u16 = 17;
/// An unknown guest, or a guest record outside the room the staff member can access (T370c).
pub const E_NO_SUCH_GUEST: u16 = 18;
/// A guest link has expired or closed (T370c).
pub const E_GUEST_LINK_CLOSED: u16 = 19;
/// Someone named has no account here they can use (task T317).
pub const E_NO_SUCH_PERSON: u16 = 20;
/// A room's name is empty, too long or has a control character (task T317), or its topic is too long or has one
/// (task T319c).
pub const E_BAD_NAME: u16 = 21;
/// The person made as many rooms in the last day as one person may (`new_room::MAX_ROOMS_A_DAY`, task T317), or the
/// service has as many for this person as it may (`service_notice::MAX_NOTICE_ROOMS`, task T621), or
/// made as many rooms for records in the last day as one may (`linked_room::MAX_LINKED_ROOMS_A_DAY`, task T494).
pub const E_TOO_MANY_ROOMS: u16 = 22;
/// The room's people cannot be changed that way: a direct message, someone's notes or an archive (task T319a). Such
/// a room's name and topic cannot be changed either (task T319c).
pub const E_FIXED_ROOM: u16 = 23;
/// The room would be left without an owner who can sign in (task T319a).
pub const E_LAST_OWNER: u16 = 24;
/// The room has as many people as one may be filled to (`members::MAX_ROOM_MEMBERS`, task T319a).
pub const E_ROOM_FULL: u16 = 25;
/// A service's post has a key that is not `crewcraft_proto::service_post::valid_key` (task T620f; 23 to 25 are in
/// use by open pull requests).
pub const E_BAD_KEY: u16 = 26;
/// The person sent as many urgent messages in the last hour as they can (task T441).
pub const E_TOO_MANY_URGENT: u16 = 27;
/// The person has no such device, or it was removed (task T469).
pub const E_NO_SUCH_DEVICE: u16 = 28;
/// As many messages of the person wait to be sent as can (task T487).
pub const E_TOO_MANY_WAITING: u16 = 29;
/// The poll is closed, or as many polls of the room are open as can be (task T488).
pub const E_POLL_CLOSED: u16 = 30;
pub const E_TOO_MANY_POLLS: u16 = 31;
/// Another channel of the team has this name (task T533), or something else in the library's folder (task T541).
pub const E_NAME_TAKEN: u16 = 32;
/// The folders of a library would go too deep, or one into itself (task T541).
pub const E_TOO_DEEP: u16 = 33;
/// The library has as much in it as it can (task T541).
pub const E_LIBRARY_FULL: u16 = 34;
/// An authenticator's code is needed and none came (task T630).
pub const E_CODE_NEEDED: u16 = 35;
/// The authenticator's code was not accepted, or was used before (task T630).
pub const E_CODE_WRONG: u16 = 36;
/// The message has as many different reactions as one can have (task T643).
pub const E_TOO_MANY_REACTIONS: u16 = 37;
/// The organization does not let the person do this (task T656, `rules`).
pub const E_NOT_BY_RULE: u16 = 38;
/// Anything else (`AlreadyMember`, `LastOwner`, `BadName`).
pub const E_OTHER: u16 = 99;

/// The code for a refused upload request (task T330b). `Durable` is not here: a storage failure is fatal.
pub fn upload_error_code(error: crate::durable::UploadError) -> u16 {
    use crate::durable::UploadError as U;
    match error {
        U::NoStorage => E_NO_STORAGE,
        U::NotMember => E_NO_SUCH_ROOM,
        U::ReadOnly => E_NOT_ALLOWED,
        U::BadName | U::BadSize | U::BadChunk | U::WrongContent => E_BAD_FILE,
        U::TooMany => E_RATE_LIMITED,
        U::OverQuota => E_OVER_QUOTA,
        U::NoSuchUpload => E_NO_SUCH_UPLOAD,
        U::Storage | U::Durable(_) => E_OTHER,
    }
}

/// The code for a refused meeting request (task T370a). A storage failure is fatal and has no code; a refusal by the
/// server itself has its own.
pub fn meeting_error_code(error: crate::meetings::MeetingError) -> u16 {
    use crate::meetings::MeetingError as M;
    match error {
        M::NoSuchRoom => E_NO_SUCH_ROOM,
        M::NoSuchMeeting => E_NO_SUCH_MEETING,
        M::NotAllowed => E_NOT_ALLOWED,
        M::Conflict => E_CONFLICT,
        M::BadField => E_BAD_TEXT,
        M::Durable(DurableError::Server(error)) => error_code(error),
        M::Durable(_) => E_OTHER,
    }
}

/// The code for an error: `NoSuchRoom` and `Service(Room(NotMember))` are `E_NO_SUCH_ROOM`, then as listed above.
pub fn error_code(error: ServerError) -> u16 {
    match error {
        ServerError::NoSuchRoom => E_NO_SUCH_ROOM,
        ServerError::RateLimited => E_RATE_LIMITED,
        ServerError::BadName(_) => E_OTHER,
        ServerError::Changed => E_CONFLICT,
        ServerError::Service(se) => match se {
            ServiceError::Room(re) => match re {
                RoomError::NotMember => E_NO_SUCH_ROOM,
                RoomError::Forbidden => E_NOT_ALLOWED,
                RoomError::AlreadyMember | RoomError::LastOwner => E_OTHER,
            },
            ServiceError::NotAllowed => E_NOT_ALLOWED,
            ServiceError::EmptyText | ServiceError::TooLong => E_BAD_TEXT,
            ServiceError::NoSuchMessage => E_NO_SUCH_MESSAGE,
            ServiceError::BadReaction => E_OTHER,
            ServiceError::TooManyReactions => E_TOO_MANY_REACTIONS,
        },
    }
}

/// Apply `request` from `user` at `now_ms`:
/// - `Post`, `Edit`, `Delete`: the matching `Server` call; `Ok { cursor }` is the new event's cursor.
/// - `Sync`: the user must be a member (`RoomService::sync`); `Ok { cursor }` is the room's head. The events themselves
///   go out as separate frames, not in this response.
/// - `MarkRead`: `Server::mark_read`; `Ok { cursor }` is the room's head, whether or not the marker moved.
/// - `MarkUnread` (task T344): resolve a live target for this member; `Ok.cursor` is their final read position.
/// - `SetRoomSetting` (task T346): one of the member's own settings for the room; `Ok.cursor` is their settings
///   revision for it afterwards. Anyone else gets `E_NO_SUCH_ROOM`.
/// - `ListRoomSettings` (task T346): `Ok { cursor }` counts `listed_room_settings`; the rows follow in one frame.
/// - `RoomStamps` (task T354): `Ok { cursor }` counts `room_heads`; the rows follow in one frame.
/// - `Ping`: `Ok { cursor: 0 }`; it needs no room and never fails.
/// - `ListRooms`: `Ok { cursor }` is how many rooms `listed_rooms` gives for `user`. The names themselves go out as
///   one room-list frame after this response (`request::encode_rooms`), as `Sync`'s events do. It never fails.
/// - `Search` (task T320b): `Ok { cursor }` is how many hits `DurableServer::found` gives for `user`; the hits go out as
///   one hits frame after this response (`request::encode_hits`). A server without a journal has no index and finds
///   nothing. It never fails.
///
/// Any error is `Error { code: error_code(e), detail: "" }`.
pub fn handle(server: &mut Server, user: &str, request: &Request, now_ms: u64) -> Response {
    handle_backend(&mut Backend::Memory(server), user, request, now_ms).unwrap_or_else(|_| refusal(E_OTHER))
}

pub(crate) enum Backend<'a> {
    Memory(&'a mut Server),
    Durable(&'a mut DurableServer),
}

impl Backend<'_> {
    pub(crate) fn server(&self) -> &Server {
        match self {
            Self::Memory(server) => server,
            Self::Durable(server) => server.server(),
        }
    }

    /// What `Search` finds for `user` (task T320b): nothing without a journal.
    pub(crate) fn found(&self, user: &str, query: &str) -> Vec<crewcraft_proto::request::SearchHit> {
        match self {
            Self::Memory(_) => Vec::new(),
            Self::Durable(server) => server.found(user, query),
        }
    }

    fn change<T>(
        &mut self,
        memory: impl FnOnce(&mut Server) -> Result<T, ServerError>,
        durable: impl FnOnce(&mut DurableServer) -> Result<T, DurableError>,
    ) -> Result<T, DurableError> {
        match self {
            Self::Memory(server) => memory(server).map_err(DurableError::Server),
            Self::Durable(server) => durable(server),
        }
    }
}

/// The rooms `ListRooms` lists for `user`: the slugs of the rooms they are a member of (`Server::rooms_of`), sorted,
/// and nothing about anyone else's. At most `request::MAX_ROOMS` (the first by slug); a slug longer than
/// `message::MAX_NAME` bytes, which no request could name, is left out, and so is a direct message someone else opened
/// with nothing in it yet (task T318).
pub fn listed_rooms(server: &Server, user: &str) -> Vec<String> {
    let listed = |slug: &String| !slug.is_empty() && slug.len() <= MAX_NAME && !crate::direct::still_empty_for(server, slug, user);
    server.rooms_of(user).into_iter().map(|room| room.slug).filter(listed).take(MAX_ROOMS).collect()
}

/// The asking person's own settings for every room `listed_rooms` lists, strictly ordered by room (task T346).
pub fn listed_room_settings(server: &Server, user: &str) -> Vec<crewcraft_proto::room_settings::ListedRoomSettings> {
    let mut rooms = listed_rooms(server, user);
    rooms.sort();
    rooms.dedup();
    rooms
        .into_iter()
        .filter_map(|room| {
            let (settings, revision) = server.room(&room).ok()?.room_settings(user).ok()?;
            Some(crewcraft_proto::room_settings::ListedRoomSettings { room, revision, settings })
        })
        .collect()
}

/// Every room `listed_rooms` lists with its event head, strictly ordered by room (task T354). The connection adds
/// the asking person's change stamp to each row (`connection::room_stamp`).
pub fn room_heads(server: &Server, user: &str) -> Vec<(String, u64)> {
    let mut rooms = listed_rooms(server, user);
    rooms.sort();
    rooms.dedup();
    rooms.into_iter().filter_map(|room| Some((server.room(&room).ok()?.head(), room))).map(|(head, room)| (room, head)).collect()
}

pub(crate) fn refusal(code: u16) -> Response {
    Response::Error { code, detail: String::new() }
}

pub(crate) fn handle_backend(backend: &mut Backend<'_>, user: &str, request: &Request, now_ms: u64) -> Result<Response, DurableError> {
    let result = match request {
        Request::Ping => return Ok(Response::Ok { cursor: 0 }),
        Request::ListRooms => return Ok(Response::Ok { cursor: listed_rooms(backend.server(), user).len() as u64 }),
        Request::ListRoomSettings => return Ok(Response::Ok { cursor: listed_room_settings(backend.server(), user).len() as u64 }),
        Request::RoomStamps => return Ok(Response::Ok { cursor: room_heads(backend.server(), user).len() as u64 }),
        Request::ListSections { .. } => return Ok(Response::Ok { cursor: backend.server().sections(user).0 }),
        Request::Search { query } => return Ok(Response::Ok { cursor: backend.found(user, query).len() as u64 }),
        // Current and Window require a full durable projection and correlated follow frames, supplied by the connection.
        Request::Current { room } | Request::Window { room, .. } => {
            return Ok(match backend.server().room(room) {
                Ok(service) if service.role(user).is_some() => refusal(E_NO_STORAGE),
                _ => refusal(E_NO_SUCH_ROOM),
            });
        }
        // A certificate is renewed by the transport, which knows the device (task T242): never here.
        // Nor are the person's devices listed or ended here (task T469): the accounts hold them.
        Request::RenewCertificate { .. }
        | Request::AppUpdate { .. }
        | Request::AppPackage(_)
        | Request::ServerLook(_)
        | Request::MayDo
        | Request::ListDevices
        | Request::EndDevice { .. }
        | Request::DeviceCode(_) => {
            return Ok(refusal(E_NOT_ALLOWED));
        }
        // Uploads (task T330b) need a journal; the connection answers them (`connection::Connection::receive_durable`)
        // because their answer carries an id frame. Without a journal there is nowhere to keep files.
        Request::UploadBegin { .. }
        | Request::UploadChunk { .. }
        | Request::UploadFinish { .. }
        | Request::Download { .. }
        | Request::CallStart { .. }
        | Request::CallJoin { .. }
        | Request::CallHeartbeat { .. }
        | Request::CallLeave { .. }
        | Request::ListFiles
        | Request::StorageUse
        | Request::SaveMessage { .. }
        | Request::ListSaved { .. }
        | Request::ListActivity { .. }
        | Request::MarkActivitySeen { .. }
        | Request::CallKey { .. }
        | Request::CallSeal { .. }
        | Request::CallOffer { .. }
        | Request::MeetingSave { .. }
        | Request::MeetingCancel { .. }
        | Request::MeetingList { .. }
        | Request::MeetingJoin { .. }
        | Request::Attendance { .. }
        | Request::MeetingNotes(_)
        | Request::MeetingRoles { .. }
        | Request::MeetingSeries(_)
        | Request::MeetingAnswers(_)
        | Request::FreeTimes(_)
        | Request::Administer(_)
        | Request::LinkPreviews(_)
        | Request::CallReport { .. }
        | Request::WorkHours(_)
        | Request::Directory(_)
        | Request::Picture(_)
        | Request::Stickers(_)
        | Request::Tabs { .. }
        | Request::Venues(_)
        | Request::GuestMeetingSave { .. }
        | Request::GuestLinkClose { .. }
        | Request::GuestLinkPlace { .. }
        | Request::GuestLobbyList { .. }
        | Request::GuestLobbyDecide { .. }
        | Request::PostFiles { .. }
        | Request::Continue { .. }
        | Request::FindPeople { .. }
        | Request::CreateRoom { .. }
        | Request::OpenDirect { .. }
        | Request::ListMembers { .. }
        | Request::ListVersions { .. }
        | Request::ListCalls { .. }
        | Request::Find(_)
        | Request::FindFiles(_)
        | Request::LookInto(_)
        | Request::Feedback(_)
        | Request::CallAct { .. }
        | Request::Here { .. }
        | Request::SetStatus { .. }
        | Request::SetAbsence { .. }
        | Request::ListGroups { .. }
        | Request::Team(_)
        | Request::Library(_)
        | Request::Writing { .. }
        | Request::Receipts { .. }
        | Request::Report { .. }
        | Request::PostPoll { .. }
        | Request::Polls { .. }
        | Request::Vote { .. }
        | Request::ClosePoll { .. }
        | Request::Later { .. }
        | Request::Repeat { .. }
        | Request::Waiting { .. }
        | Request::Reports { .. }
        | Request::ChangeMember { .. }
        | Request::DescribeRoom { .. }
        | Request::ServicePost { .. }
        | Request::ServicePostFiles { .. }
        | Request::ServiceNotify { .. }
        | Request::ServiceRead { .. }
        | Request::ServiceReply { .. }
        | Request::ServiceRoom { .. }
        | Request::ServiceRooms { .. }
        | Request::ServiceDirect { .. }
        | Request::ServiceSuggest(_)
        | Request::ServiceSuggestions { .. }
        | Request::Suggestions
        | Request::Quote { .. }
        | Request::Forward { .. }
        | Request::Marked { .. }
        | Request::MoreFeatures { .. }
        | Request::Reply { .. } => {
            return Ok(refusal(E_NO_STORAGE));
        }
        Request::Post { room, text } => backend.change(|s| s.post(room, user, text, now_ms), |s| s.post(room, user, text, now_ms)),
        Request::Edit { room, target, text } => {
            backend.change(|s| s.edit(room, user, *target, text, now_ms), |s| s.edit(room, user, *target, text, now_ms))
        }
        Request::Delete { room, target } => backend.change(|s| s.delete(room, user, *target), |s| s.delete(room, user, *target)),
        Request::React { room, target, reaction, on } => {
            backend.change(|s| s.react(room, user, *target, *reaction, *on, now_ms), |s| s.react(room, user, *target, *reaction, *on, now_ms))
        }
        Request::Pin { room, target, on } => backend.change(|s| s.pin(room, user, *target, *on, now_ms), |s| s.pin(room, user, *target, *on, now_ms)),
        Request::Sync { room, .. } => {
            return Ok(match backend.server().room(room) {
                Ok(service) if service.role(user).is_some() => Response::Ok { cursor: service.head() },
                _ => refusal(E_NO_SUCH_ROOM),
            });
        }
        Request::MarkRead { room, cursor } => backend
            .change(|s| s.mark_read(room, user, *cursor), |s| s.mark_read(room, user, *cursor))
            .and_then(|_| backend.server().room(room).map(|service| service.head()).map_err(|_| DurableError::Server(ServerError::NoSuchRoom))),
        Request::MarkUnread { room, target } => backend.change(|s| s.mark_unread(room, user, *target), |s| s.mark_unread(room, user, *target)),
        Request::SetRoomSetting { room, setting, on } => backend.change(
            |s| s.set_room_setting(room, user, *setting, *on).map(|(revision, _)| revision),
            |s| s.set_room_setting(room, user, *setting, *on),
        ),
        Request::SetSections { base, sections } => backend.change(
            |s| s.set_sections(user, *base, sections, now_ms).map(|(revision, _)| revision),
            |s| s.set_sections(user, *base, sections, now_ms),
        ),
    };
    match result {
        Ok(cursor) => Ok(Response::Ok { cursor }),
        Err(DurableError::Server(error)) => Ok(refusal(error_code(error))),
        Err(error) => Err(error),
    }
}
