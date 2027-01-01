//! One signed-in client's connection on the server: bytes in, bytes out. Frames (`proto::frame`, T100) carry requests
//! (`proto::request`, T124); each request is applied with `dispatch::handle` (T128) and answered with exactly one
//! response frame; after a successful `Sync`, the room's events follow as push frames (`proto::push`, T131), and after
//! a `ListRooms` the room-list frame follows (`proto::request::encode_rooms`, T233). Task T135.

use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::devices::{AuthenticatorCode, EndDevice};
use crewcraft_proto::frame::{Decoder, FrameError, encode};
use crewcraft_proto::guest::{GuestReply, encode_guest};
use crewcraft_proto::meeting::MeetingChange;
use crewcraft_proto::message::CodecError;
use crewcraft_proto::push::{MAX_MENTIONS, Push, encode_push, shorten_addresses};
use crewcraft_proto::reaction::Reaction;
use crewcraft_proto::request::{Request, Response, SearchHit, decode_request, encode_bytes, encode_hits, encode_id, encode_response, encode_rooms};
use crewcraft_proto::room_settings::RoomSetting;

use crate::cursor_log::Since;
use crate::dispatch::{Backend, handle, handle_backend, listed_rooms};
use crate::durable::{DurableError, DurableServer};
use crate::guests::GuestError;
use crate::new_room::People;
use crate::room_service::{Event, EventKind};
use crate::server::Server;

/// A fatal error: the connection must be closed, and nothing more is sent on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnError {
    /// The frame layer refused the bytes (a frame longer than `frame::MAX_FRAME`).
    Frame(FrameError),
    /// A complete frame is not a request (`decode_request` failed). Its id is unknown, so it cannot be answered.
    Request(CodecError),
}

/// Fatal failure of a connection backed by a durable server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurableConnError {
    Protocol(ConnError),
    Storage(DurableError),
}

impl From<ConnError> for DurableConnError {
    fn from(error: ConnError) -> Self {
        Self::Protocol(error)
    }
}

/// Map a room event to its wire push. Redacted posts and edits use the same cursor-only `Push::Other` as membership
/// events. Live posts and edits include their body and up to the first `push::MAX_MENTIONS` mentions, so the push fits
/// the codec's mention limit. A deletion sends `Push::Deleted` with its target.
pub fn to_push(room: &str, cursor: u64, event: &Event) -> Push {
    match &event.kind {
        // Live post and edit bodies are nonempty. Advance through redacted entries without showing or notifying.
        EventKind::Posted | EventKind::Edited { .. } if event.html.is_empty() => Push::Other { room: room.to_string(), cursor },
        EventKind::Posted => {
            Push::Posted { room: room.to_string(), cursor, author: event.actor.clone(), html: event.html.clone(), mentions: first_mentions(event) }
        }
        EventKind::Edited { target } => {
            Push::Edited { room: room.to_string(), cursor, target: *target, html: event.html.clone(), mentions: first_mentions(event) }
        }
        EventKind::Deleted { target } => Push::Deleted { room: room.to_string(), cursor, target: *target },
        EventKind::Joined { .. } | EventKind::Left { .. } | EventKind::Pinned { .. } => Push::Other { room: room.to_string(), cursor },
        EventKind::CallLine { call, ended } => Push::CallLine {
            room: room.to_string(),
            cursor,
            call: *call,
            ended: *ended,
            author: event.actor.clone(),
            text: crate::html_text::html_text(&event.html),
        },
        EventKind::Continued { archive } => Push::Continued {
            room: room.to_string(),
            cursor,
            archive: archive.clone(),
            author: event.actor.clone(),
            text: crate::html_text::html_text(&event.html),
        },
        EventKind::MeetingLine { meeting, change, version } => Push::MeetingLine {
            room: room.to_string(),
            cursor,
            meeting: *meeting,
            change: *change,
            version: *version,
            author: event.actor.clone(),
            text: crate::html_text::html_text(&event.html),
        },
        EventKind::RoomLine => Push::RoomLine { room: room.to_string(), cursor, text: crate::html_text::html_text(&event.html) },
        EventKind::Reacted { target, reaction, on } => {
            Push::Reacted { room: room.to_string(), cursor, target: *target, author: event.actor.clone(), reaction: *reaction, on: *on }
        }
    }
}

/// Whether `event` mentions `person`, in a room they are in.
fn mentions(event: &Event, person: &str) -> bool {
    event.actor != person && event.mentions.iter().any(|named| named == person || named == crewcraft_proto::mention::EVERYONE)
}

/// Name `person` in a push that mentions them: they may be one of everyone, or come after the first `MAX_MENTIONS` (T442).
fn name_reader(push: &mut Push, event: &Event, person: &str) {
    if let Push::Posted { mentions: named, .. } | Push::Edited { mentions: named, .. } = push
        && mentions(event, person)
        && !named.iter().any(|name| name == person)
    {
        named.truncate(MAX_MENTIONS - 1);
        named.push(person.to_owned());
    }
}

fn first_mentions(event: &Event) -> Vec<String> {
    event.mentions.iter().take(MAX_MENTIONS).cloned().collect()
}

pub struct Connection {
    user: String,
    decoder: Decoder,
    /// The features the handshake agreed on: attachments are pushed only with `FEATURE_FILES` (task T330c).
    features: u32,
    /// The second set of features, once the client asked for it (task T443; `crewcraft_proto::more`).
    more: u64,
    /// The signed-in device, when the transport knows it: media credentials name it (task T360b2).
    device: Option<u64>,
    /// A `CallOffer` checked and waiting to be relayed to the media server (task T360b6).
    offer: Option<PendingOffer>,
    /// A `RenewCertificate` waiting for the caller, which knows the device and holds the issuer (task T242).
    renewal: Option<PendingRenewal>,
    /// An `AppUpdate`, `AppPackage` or `ServerLook` waiting for the caller, which has the files (tasks T413a, T598, T653).
    app: Option<PendingApp>,
    /// A `ListDevices`, `EndDevice` or `DeviceCode` waiting for the caller, which holds the accounts (tasks T469, T630).
    devices: Option<PendingDevices>,
    /// An `Administer` waiting for the caller, which holds the accounts (task T572).
    administer: Option<PendingAdminister>,
    /// Whether the person was an administrator when they signed in: only then is the feature granted (task T572).
    administrator: bool,
    /// A `LinkPreviews` waiting for the caller, which looks behind links (task T579).
    links: Option<PendingLinks>,
    /// Whether the caller looks behind links: only then is the feature granted (task T579).
    looks_at_links: bool,
    /// A `Feedback` waiting for the caller, which knows where to send it (task T506).
    feedback: Option<PendingFeedback>,
    /// Whether the caller has somewhere to send feedback: only then is the feature granted (task T506).
    takes_feedback: bool,
    /// Whether a service may read rooms it is not in: only then is the feature that says so granted (task T554).
    a_service_looks: bool,
    /// Guests can reach this server (task T370r).
    guests_enter: bool,
    /// A service account's connection (task T620e): only the requests on its allow-list are answered.
    service: bool,
    /// The codes of the refusals a service's connection was answered and the caller has not taken yet (task T620j).
    refusals: Vec<u16>,
}

/// A device's request for a new certificate (task T242). The connection only checked that the session agreed to
/// renewal; the caller checks the device and its key, issues, and answers request `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRenewal {
    pub id: u32,
    /// The DER PKCS#10 request.
    pub csr: Vec<u8>,
}

/// An app's question about a newer version of it (task T413a); the caller answers request `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApp {
    pub id: u32,
    pub ask: AppAsk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAsk {
    /// Whether there is one than `version`, on `platform`.
    Newer { platform: String, version: String },
    /// Some bytes of it (task T598).
    Part(crewcraft_proto::app_update::PackagePart),
    /// How the organization wants the app to look, unless it is the look with this hash (task T653).
    Look { have: crewcraft_proto::server_look::LookHash },
}

/// A person's question about their own devices (task T469); the caller answers request `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingDevices {
    pub id: u32,
    pub ask: DevicesAsk,
}

/// What an administrator asks about the server's people (task T572); the caller answers request `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAdminister {
    pub id: u32,
    pub act: crewcraft_proto::administration::AdminAct,
}

/// The links a person's messages hold (task T579); the caller looks behind them and answers request `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingLinks {
    pub id: u32,
    pub addresses: Vec<String>,
}

/// What a person says about the app (task T506); the caller passes it on and answers request `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFeedback {
    pub id: u32,
    pub feedback: crewcraft_proto::feedback::Feedback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicesAsk {
    List,
    End(EndDevice),
    /// An invitation for another one, with what their authenticator shows (task T630).
    Code(Option<AuthenticatorCode>),
}

/// A participant's WebRTC offer the chat server must relay to the media server, then answer request `id` with what
/// comes back (task T360b6). The connection checked that the person is in the call; the media server checks the
/// credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOffer {
    pub id: u32,
    pub call: u64,
    pub credential: Vec<u8>,
    pub offer: String,
}

impl Connection {
    /// A connection for `user` (already signed in), with nothing buffered.
    pub fn new(user: &str) -> Self {
        Self::with_features(user, 0)
    }

    /// As `new`, for a session whose handshake agreed on `features` (task T330c).
    pub fn with_features(user: &str, features: u32) -> Self {
        Self {
            user: user.to_string(),
            decoder: Decoder::new(),
            features,
            more: 0,
            device: None,
            offer: None,
            renewal: None,
            app: None,
            devices: None,
            administer: None,
            administrator: false,
            links: None,
            looks_at_links: false,
            feedback: None,
            takes_feedback: false,
            a_service_looks: false,
            guests_enter: false,
            service: false,
            refusals: Vec::new(),
        }
    }

    /// The same connection, for a service account's device (task T620e). It has an allow-list, `Ping`,
    /// `ServicePost` (task T620f) and the others for services, the uploads for `ServicePostFiles` (task T635) and
    /// `RenewCertificate` (task T620h): every other request, of today or added later,
    /// is refused with `E_NOT_ALLOWED` before anything looks at it. The list does not depend on the features of the
    /// handshake, which the client chooses. A person's connection is refused `ServicePost`.
    pub fn for_service(mut self) -> Self {
        self.service = true;
        self
    }

    /// The code of every refusal this service's connection was answered since the last call (task T620j), so the
    /// caller can count them. Always empty for a person's connection: a person sees a refusal on their screen, a
    /// program does not.
    pub fn take_refusals(&mut self) -> Vec<u16> {
        std::mem::take(&mut self.refusals)
    }

    /// The `CallOffer` the last `receive_durable` stopped at, if any (task T360b6). Its answer has not been written:
    /// the caller relays it to the media server (with no lock held), writes the answer for its id, and only then feeds
    /// the connection again, which goes on with any frames buffered after it.
    pub fn take_offer(&mut self) -> Option<PendingOffer> {
        self.offer.take()
    }

    /// The `RenewCertificate` the last `receive_durable` stopped at, if any (task T242). As with `take_offer`, its
    /// answer has not been written: the caller writes it, and only then feeds the connection again.
    pub fn take_renewal(&mut self) -> Option<PendingRenewal> {
        self.renewal.take()
    }

    /// The `AppUpdate`, `AppPackage` or `ServerLook` the last `receive_durable` stopped at, if any (tasks T413a, T598, T653), to answer as
    /// `take_renewal`'s is.
    pub fn take_app(&mut self) -> Option<PendingApp> {
        self.app.take()
    }

    /// The `ListDevices`, `EndDevice` or `DeviceCode` the last `receive_durable` stopped at, if any (tasks T469, T630), to answer as
    /// `take_renewal`'s is.
    pub fn take_devices(&mut self) -> Option<PendingDevices> {
        self.devices.take()
    }

    /// The `Administer` the last `receive_durable` stopped at, if any (task T572), to answer as `take_renewal`'s is.
    pub fn take_administer(&mut self) -> Option<PendingAdminister> {
        self.administer.take()
    }

    /// The same connection, for somebody who is an administrator, if `is` (task T572).
    pub fn with_administrator(mut self, is: bool) -> Self {
        self.administrator = is;
        self
    }

    /// The `LinkPreviews` the last `receive_durable` stopped at, if any (task T579), to answer as `take_renewal`'s is.
    pub fn take_links(&mut self) -> Option<PendingLinks> {
        self.links.take()
    }

    /// The same connection, on a server that looks behind links, if `looks` (task T579).
    pub fn with_link_previews(mut self, looks: bool) -> Self {
        self.looks_at_links = looks;
        self
    }

    /// The `Feedback` the last `receive_durable` stopped at, if any (task T506), to answer as `take_renewal`'s is.
    pub fn take_feedback(&mut self) -> Option<PendingFeedback> {
        self.feedback.take()
    }

    /// The same connection, on a server that has somewhere to send feedback, if `takes` (task T506).
    pub fn with_feedback(mut self, takes: bool) -> Self {
        self.takes_feedback = takes;
        self
    }

    /// The same connection, for the signed-in `device` (task T360b2): with `FEATURE_MEDIA` and a media server set, a
    /// successful `CallStart` or `CallJoin` is followed by a media credential for this device.
    pub fn with_device(mut self, device: Option<u64>) -> Self {
        self.device = device;
        self
    }

    /// Feed bytes received from the client at `now_ms`. Bytes are buffered until they form whole frames, so a request
    /// may arrive split across calls or several in one call. For each complete frame, in order:
    /// 1. decode the request (`ConnError::Request` on failure);
    /// 2. `dispatch::handle` it as this connection's user, and append the encoded response (`encode_response` with the
    ///    request's id), framed;
    /// 3. if it was a `Sync` and the response is `Ok`: append, framed, one push per event the room still holds after
    ///    the requested cursor (`RoomService::sync`), oldest first, using `to_push`. If the log no longer holds them
    ///    (`Since::Gap`), no timeline pushes follow: the client sees from the response's head that it must resync.
    ///    Negotiated pin, personal read and personal room-settings snapshots still follow a successful sync, including a
    ///    gap or equal head;
    /// 4. if it was a `ListRooms` and the response is `Ok`: append, framed, the room-list frame for this user
    ///    (`dispatch::listed_rooms`, which the response's cursor counts), with the request's id, and to an app that
    ///    knows direct messages, which of them are such rooms (task T318);
    /// 5. if it was a `Search` and the response is `Ok`: append, framed, the hits frame for this user
    ///    (`DurableServer::found`; none without a journal), with the request's id (task T320b).
    ///
    /// Returns everything to send, in that order. On a fatal error, returns only the error: no bytes from this call
    /// are sent and the caller closes the connection.
    pub fn receive(&mut self, server: &mut Server, bytes: &[u8], now_ms: u64) -> Result<Vec<u8>, ConnError> {
        self.receive_with(server, bytes, now_ms, |s, user, _, request, now| Ok((handle(s, user, request, now), None)))
    }

    /// Handle framed requests with the same wire behavior as [Self::receive].
    /// A successful mutation is acknowledged after it is recorded. Any storage
    /// failure is fatal and drops this call's buffered output. Earlier durable
    /// mutations in the same call remain committed.
    pub fn receive_durable(&mut self, server: &mut DurableServer, bytes: &[u8], now_ms: u64) -> Result<Vec<u8>, DurableConnError> {
        self.receive_durable_with(server, &crate::new_room::Nobody, bytes, now_ms)
    }

    /// As `receive_durable`, on a server whose people are `people` (task T317).
    pub fn receive_durable_with(
        &mut self,
        server: &mut DurableServer,
        people: &dyn People,
        bytes: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, DurableConnError> {
        server.check_alive().map_err(DurableConnError::Storage)?;
        server.sweep_guest_links(now_ms).map_err(DurableConnError::Storage)?;
        // Calls whose people stopped sending heartbeats close first (task T360a1).
        server.sweep_calls(now_ms).map_err(DurableConnError::Storage)?;
        self.a_service_looks = people.any_service_looks();
        self.guests_enter = server.has_guest_entrance();
        let media_device = self.device.filter(|_| self.features & crewcraft_proto::request::FEATURE_MEDIA != 0);
        let guests_on = guest_meetings_enabled(self.features);
        let quotes = self.features & crewcraft_proto::request::FEATURE_QUOTES != 0;
        let agreed = crate::current::Agreed {
            quotes,
            origins: self.features & crewcraft_proto::request::FEATURE_FORWARD != 0,
            marks: self.features & crewcraft_proto::request::FEATURE_IMPORTANCE != 0,
            times: self.features & crewcraft_proto::request::FEATURE_MESSAGE_TIMES != 0,
            any_reaction: self.more & crewcraft_proto::more::ANY_REACTION != 0,
        };
        let not_yet = self.more & crewcraft_proto::more::NOT_YET != 0;
        let absences = self.more & crewcraft_proto::more::ABSENCE != 0;
        self.receive_with(server, bytes, now_ms, |s, user, id, request, now| {
            let expected = if not_yet { people.expected() } else { Vec::new() };
            match activity_answer(s, user, request, (quotes, agreed.any_reaction))
                .or_else(|| current_answer(s, user, id, request, agreed))
                .or_else(|| marked(s, user, request, now))
                .or_else(|| shared_download(s, people, user, request, now))
                .or_else(|| upload(s, user, request, now))
                .or_else(|| calls(s, user, request, now, media_device, guests_on))
                .or_else(|| continuation(s, user, request, now))
                .or_else(|| service_post(s, people, user, request, now))
                .or_else(|| service_reads(s, user, request, now))
                .or_else(|| suggestions(s, people, user, request, now))
                .or_else(|| service_room(s, people, user, request, now))
                .or_else(|| new_room(s, people, user, request, now))
                .or_else(|| teams(s, people, user, request, now))
                .or_else(|| members(s, people, user, request, now))
                .or_else(|| describe(s, user, request, now))
                .or_else(|| versions(s, user, request))
                .or_else(|| past_calls(s, user, request))
                .or_else(|| groups(s, user, request))
                .or_else(|| find(s, user, request))
                .or_else(|| find_files(s, user, request))
                .or_else(|| library(s, people, user, request, now))
                .or_else(|| look_into(s, people, user, request))
                .or_else(|| presence(s, &expected, absences, user, request, now))
                .or_else(|| work_hours(s, user, request, now))
                .or_else(|| call_report(s, user, request, now))
                .or_else(|| directory(s, people, user, request, now))
                .or_else(|| picture(s, people, user, request, now))
                .or_else(|| stickers(s, people, user, request, now))
                .or_else(|| tabs(s, user, request, now))
                .or_else(|| venues(s, people, user, request, now))
                .or_else(|| writing(s, user, request, now))
                .or_else(|| receipts(s, user, request, now))
                .or_else(|| reports(s, people, user, request, now))
                .or_else(|| later(s, user, request, now))
                .or_else(|| polls(s, user, request, now))
                .or_else(|| meetings(s, user, request, now, media_device, guests_on))
                .or_else(|| guest_meetings(s, user, request, now))
            {
                Some(answer) => answer,
                None => handle_backend(&mut Backend::Durable(s), user, request, now).map(|r| (r, None)).map_err(DurableConnError::Storage),
            }
        })
    }

    fn receive_with<S: Reads, E: From<ConnError>>(
        &mut self,
        server: &mut S,
        bytes: &[u8],
        now_ms: u64,
        mut dispatch: impl FnMut(&mut S, &str, u32, &Request, u64) -> Result<Answered, E>,
    ) -> Result<Vec<u8>, E> {
        self.decoder.push(bytes);
        let mut out = Vec::new();

        while let Some(payload) = self.decoder.next_frame().map_err(ConnError::Frame)? {
            let (id, request) = decode_request(&payload).map_err(ConnError::Request)?;
            // A service's connection answers only its allow-list (task T620e), and only a service's connection may post
            // as one (task T620f).
            let service_post = matches!(
                request,
                Request::ServicePost { .. }
                    | Request::ServicePostFiles { .. }
                    | Request::ServiceNotify { .. }
                    | Request::ServiceRead { .. }
                    | Request::ServiceReply { .. }
                    | Request::ServiceRoom { .. }
                    | Request::ServiceRooms { .. }
                    | Request::ServiceDirect { .. }
                    | Request::ServiceSuggest(_)
                    | Request::ServiceSuggestions { .. }
            );
            let allowed = if self.service {
                // It uploads what `ServicePostFiles` posts (task T635); `PostFiles` has no key, so it is not for a service.
                let uploads = matches!(request, Request::UploadBegin { .. } | Request::UploadChunk { .. } | Request::UploadFinish { .. });
                service_post || uploads || matches!(request, Request::Ping | Request::RenewCertificate { .. } | Request::LookInto(_))
            } else {
                !service_post
            };
            if !allowed {
                let refused = encode_response(id, &refusal_of(crate::dispatch::E_NOT_ALLOWED)).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&refused).map_err(ConnError::Frame)?);
                if self.service {
                    self.refusals.push(crate::dispatch::E_NOT_ALLOWED);
                }
                continue;
            }
            let pins_saved = self.features & crewcraft_proto::request::FEATURE_PINS_SAVED != 0;
            let reads = self.features & crewcraft_proto::request::FEATURE_READ_STATE != 0;
            let gap_replay = self.features & crewcraft_proto::request::FEATURE_GAP_REPLAY != 0;
            let older_messages = self.features & crewcraft_proto::request::FEATURE_OLDER_MESSAGES != 0;
            let continues = self.features & crewcraft_proto::request::FEATURE_CONTINUE != 0;
            let creates_rooms = self.features & crewcraft_proto::request::FEATURE_CREATE_ROOMS != 0;
            let directs = self.features & crewcraft_proto::request::FEATURE_DIRECT != 0;
            let members_on = self.features & crewcraft_proto::request::FEATURE_MEMBERS != 0;
            let details_on = self.features & crewcraft_proto::request::FEATURE_ROOM_DETAILS != 0;
            let room_settings = self.features & crewcraft_proto::request::FEATURE_ROOM_SETTINGS != 0;
            let mentions_only = self.more & crewcraft_proto::more::MENTIONS_ONLY != 0;
            let call_acts_on = self.more & crewcraft_proto::more::CALL_ACTS != 0;
            let call_roles_on = call_acts_on && self.more & crewcraft_proto::more::CALL_ROLES != 0;
            let call_hold_on = call_roles_on && self.more & crewcraft_proto::more::CALL_HOLD != 0;
            let call_groups_on = call_hold_on && self.more & crewcraft_proto::more::CALL_GROUPS != 0;
            let posting_on = self.more & crewcraft_proto::more::POSTING != 0;
            let keeping_on = details_on && self.more & crewcraft_proto::more::KEEPING != 0;
            let archiving_on = self.more & crewcraft_proto::more::ARCHIVING != 0;
            let sections_on = self.more & crewcraft_proto::more::SECTIONS != 0;
            let versions_on = self.more & crewcraft_proto::more::VERSIONS != 0;
            let presence_on = self.more & crewcraft_proto::more::PRESENCE != 0;
            let groups_on = self.more & crewcraft_proto::more::GROUPS != 0;
            let teams_on = self.more & crewcraft_proto::more::TEAMS != 0;
            let posters_on = self.more & crewcraft_proto::more::POSTERS != 0;
            let shared_on = teams_on && self.more & crewcraft_proto::more::SHARED != 0;
            let like_on = teams_on && self.more & crewcraft_proto::more::LIKE_TEAMS != 0;
            let libraries_on = self.more & crewcraft_proto::more::LIBRARIES != 0;
            let absence_on = self.more & crewcraft_proto::more::ABSENCE != 0;
            let writing_on = self.more & crewcraft_proto::more::WRITING != 0;
            let receipts_on = self.more & crewcraft_proto::more::RECEIPTS != 0;
            let polls_on = self.more & crewcraft_proto::more::POLLS != 0;
            let find_on = self.more & crewcraft_proto::more::FIND != 0;
            let file_pages_on = self.more & crewcraft_proto::more::FILE_PAGES != 0;
            let look_into_on = self.more & crewcraft_proto::more::LOOK_INTO != 0;
            let attendance_on = self.more & crewcraft_proto::more::ATTENDANCE != 0;
            let hours_on = self.more & crewcraft_proto::more::WORK_HOURS != 0;
            let directory_on = self.more & crewcraft_proto::more::DIRECTORY != 0;
            let pictures_on = self.more & crewcraft_proto::more::PICTURES != 0;
            let notes_on = self.more & crewcraft_proto::more::MEETING_NOTES != 0;
            let meeting_roles_on = self.more & crewcraft_proto::more::MEETING_ROLES != 0;
            let series_on = self.more & crewcraft_proto::more::MEETING_SERIES != 0;
            let times_on = self.more & crewcraft_proto::more::FREE_TIMES != 0;
            let answers_on = self.more & crewcraft_proto::more::MEETING_ANSWERS != 0;
            let suggestions_on = self.more & crewcraft_proto::more::SUGGESTIONS != 0;
            let later_on = self.more & crewcraft_proto::more::LATER != 0;
            let repeats_on = later_on && self.more & crewcraft_proto::more::REPEATS != 0;
            let reports_on = self.more & crewcraft_proto::more::REPORTS != 0;
            let call_history_on = self.more & crewcraft_proto::more::CALL_HISTORY != 0;
            let room_stamps = self.features & crewcraft_proto::request::FEATURE_ROOM_STAMPS != 0;
            let meetings_on = self.features & crewcraft_proto::request::FEATURE_MEETINGS != 0;
            let guests_on = guest_meetings_enabled(self.features);
            let activity = self.features & crewcraft_proto::request::FEATURE_ACTIVITY != 0;
            // A certificate request is answered by the caller (task T242). Nothing after it is read yet, so answers
            // stay in request order.
            if self.features & crewcraft_proto::request::FEATURE_RENEWAL != 0
                && let Request::RenewCertificate { csr } = &request
            {
                self.renewal = Some(PendingRenewal { id, csr: csr.clone() });
                break;
            }
            // So are the questions for a newer app (tasks T413a, T598).
            let ask = match &request {
                Request::AppUpdate { platform, version } if self.features & crewcraft_proto::request::FEATURE_APP_UPDATE != 0 => {
                    Some(AppAsk::Newer { platform: platform.clone(), version: version.clone() })
                }
                Request::AppPackage(part) if self.more & crewcraft_proto::more::APP_PACKAGES != 0 => Some(AppAsk::Part(part.clone())),
                Request::ServerLook(have) if self.more & crewcraft_proto::more::SERVER_LOOK != 0 => Some(AppAsk::Look { have: *have }),
                _ => None,
            };
            if let Some(ask) = ask {
                self.app = Some(PendingApp { id, ask });
                break;
            }
            // So are the person's own devices (task T469).
            let ask = match &request {
                Request::ListDevices => Some((DevicesAsk::List, crewcraft_proto::more::DEVICES)),
                Request::EndDevice { end } => Some((DevicesAsk::End(*end), crewcraft_proto::more::DEVICES)),
                Request::DeviceCode(code) => Some((DevicesAsk::Code(*code), crewcraft_proto::more::DEVICE_CODES)),
                _ => None,
            };
            if let Some((ask, _)) = ask.filter(|(_, feature)| self.more & feature != 0) {
                self.devices = Some(PendingDevices { id, ask });
                break;
            }
            // And what an administrator asks (task T572).
            if self.more & crewcraft_proto::more::ADMINISTRATION != 0
                && let Request::Administer(act) = &request
            {
                self.administer = Some(PendingAdminister { id, act: act.clone() });
                break;
            }
            // And what is behind links (task T579).
            if self.more & crewcraft_proto::more::LINK_PREVIEWS != 0
                && let Request::LinkPreviews(addresses) = &request
            {
                self.links = Some(PendingLinks { id, addresses: addresses.clone() });
                break;
            }
            // And what they say about the app (task T506).
            if self.more & crewcraft_proto::more::FEEDBACK != 0
                && let Request::Feedback(feedback) = &request
            {
                self.feedback = Some(PendingFeedback { id, feedback: feedback.clone() });
                break;
            }
            let quotes_on = self.features & crewcraft_proto::request::FEATURE_QUOTES != 0;
            let forwards_on = self.features & crewcraft_proto::request::FEATURE_FORWARD != 0;
            let marks_on = self.features & crewcraft_proto::request::FEATURE_IMPORTANCE != 0;
            let post = if let Request::Marked { post, .. } = &request { post } else { &request };
            let needs_pins_saved = matches!(request, Request::Pin { .. } | Request::SaveMessage { .. } | Request::ListSaved { .. });
            let (response, follow) = if (needs_pins_saved && !pins_saved)
                || (matches!(request, Request::MarkUnread { .. }) && !reads)
                || (matches!(request, Request::Current { .. }) && !gap_replay)
                || (matches!(request, Request::Window { .. }) && !older_messages)
                || (matches!(request, Request::Continue { .. }) && !continues)
                || (matches!(request, Request::FindPeople { .. } | Request::CreateRoom { .. }) && !creates_rooms)
                || (matches!(request, Request::OpenDirect { .. }) && !directs)
                || (matches!(request, Request::ListMembers { .. } | Request::ChangeMember { .. }) && !members_on)
                || (matches!(
                    request,
                    Request::ChangeMember {
                        change: crewcraft_proto::members::MemberChange::AllowPosts | crewcraft_proto::members::MemberChange::StopPosts,
                        ..
                    }
                ) && !posters_on)
                || (matches!(request, Request::DescribeRoom { .. }) && !details_on)
                || (matches!(request, Request::DescribeRoom { what: crewcraft_proto::room_details::Detail::Archived, .. }) && !archiving_on)
                || (matches!(request, Request::DescribeRoom { what: crewcraft_proto::room_details::Detail::Posting, .. }) && !posting_on)
                || (matches!(request, Request::ListVersions { .. }) && !versions_on)
                || (matches!(request, Request::ListCalls { .. }) && !call_history_on)
                || (matches!(request, Request::Attendance { .. }) && !attendance_on)
                || (matches!(request, Request::MeetingNotes(_)) && !notes_on)
                || (matches!(request, Request::MeetingRoles { .. }) && !meeting_roles_on)
                || (matches!(request, Request::MeetingSeries(_)) && !series_on)
                || (matches!(request, Request::MeetingSeries(crewcraft_proto::series::SeriesAct::Plan { .. }))
                    && self.more & crewcraft_proto::more::SERIES_PLANS == 0)
                || (matches!(request, Request::MeetingAnswers(_)) && !answers_on)
                || (matches!(&request, Request::MeetingAnswers(act) if act.proposes()) && self.more & crewcraft_proto::more::PROPOSED_TIMES == 0)
                || (matches!(request, Request::FreeTimes(_)) && !times_on)
                || (matches!(request, Request::CallReport { .. }) && self.more & crewcraft_proto::more::CALL_REPORTS == 0)
                || (matches!(request, Request::WorkHours(_)) && !hours_on)
                || (matches!(request, Request::Directory(_)) && !directory_on)
                || (matches!(request, Request::Picture(_)) && !pictures_on)
                || (matches!(request, Request::Stickers(_)) && self.more & crewcraft_proto::more::STICKERS == 0)
                || (matches!(request, Request::Tabs { .. }) && self.more & crewcraft_proto::more::TABS == 0)
                || (matches!(request, Request::MayDo) && self.more & crewcraft_proto::more::RULES == 0)
                || (matches!(request, Request::Venues(_)) && self.more & crewcraft_proto::more::VENUES == 0)
                || (matches!(request, Request::React { reaction: Reaction::Emoji(_), .. }) && self.more & crewcraft_proto::more::ANY_REACTION == 0)
                || (matches!(request, Request::CallAct { .. }) && !call_acts_on)
                || (matches!(&request, Request::CallAct { act, .. } if act.is_about_roles()) && !call_roles_on)
                || (matches!(request, Request::CallAct { act: CallAct::Hold | CallAct::Ring(_), .. }) && !call_hold_on)
                || (matches!(&request, Request::CallAct { act, .. } if act.is_about_groups()) && !call_groups_on)
                || (matches!(request, Request::Find(_)) && !find_on)
                || (matches!(request, Request::FindFiles(_)) && !file_pages_on)
                || (matches!(request, Request::LookInto(_)) && !look_into_on && !self.service)
                || (matches!(request, Request::Here { .. } | Request::SetStatus { .. }) && !presence_on)
                || (matches!(request, Request::SetAbsence { .. }) && !absence_on)
                || (matches!(request, Request::ListGroups { .. }) && !groups_on)
                || (matches!(request, Request::Team(_)) && !teams_on)
                || (matches!(request, Request::Team(crewcraft_proto::teams::TeamAsk::Share { .. })) && !shared_on)
                || (matches!(request, Request::Team(crewcraft_proto::teams::TeamAsk::CreateLike { .. })) && !like_on)
                || (matches!(request, Request::Library(_)) && !libraries_on)
                || (matches!(request, Request::Writing { .. }) && !writing_on)
                || (matches!(request, Request::Receipts { .. }) && !receipts_on)
                || (matches!(request, Request::PostPoll { .. } | Request::Polls { .. } | Request::Vote { .. } | Request::ClosePoll { .. })
                    && !polls_on)
                || (matches!(request, Request::Later { .. } | Request::Waiting { .. }) && !later_on)
                || (matches!(request, Request::Repeat { .. }) && !repeats_on)
                || (matches!(request, Request::Suggestions) && !(suggestions_on && later_on))
                || (matches!(request, Request::Report { .. } | Request::Reports { .. }) && !reports_on)
                || (matches!(post, Request::Quote { .. }) && !quotes_on)
                || (matches!(request, Request::Marked { .. }) && !marks_on)
                || (matches!(request, Request::Forward { .. }) && !forwards_on)
                || (matches!(request, Request::SetRoomSetting { .. } | Request::ListRoomSettings) && !room_settings)
                || (matches!(request, Request::SetRoomSetting { setting: RoomSetting::MentionsOnly, .. }) && !mentions_only)
                || (matches!(request, Request::MoreFeatures { .. }) && self.features & crewcraft_proto::request::FEATURE_MORE == 0)
                || (matches!(request, Request::RoomStamps) && !room_stamps)
                || (matches!(request, Request::SetSections { .. } | Request::ListSections { .. }) && !sections_on)
                || (is_meeting(&request) && !meetings_on)
                || (is_guest_meeting(&request) && !guests_on)
                || (matches!(request, Request::GuestLinkPlace { .. }) && self.more & crewcraft_proto::more::GUEST_LINKS == 0)
                || (matches!(request, Request::ListActivity { .. } | Request::MarkActivitySeen { .. }) && !activity)
                || matches!(request, Request::RenewCertificate { .. } | Request::AppUpdate { .. } | Request::ListDevices | Request::EndDevice { .. })
                || matches!(
                    request,
                    Request::Feedback(_)
                        | Request::Administer(_)
                        | Request::LinkPreviews(_)
                        | Request::AppPackage(_)
                        | Request::DeviceCode(_)
                        | Request::ServerLook(_)
                ) {
                (refusal_of(crate::dispatch::E_NOT_ALLOWED), None)
            } else if !self.service && server.keeps_from(&self.user, &request) {
                (refusal_of(crate::dispatch::E_NOT_BY_RULE), None)
            } else if matches!(request, Request::MayDo) {
                (Response::Ok { cursor: server.barred(&self.user).0 }, None)
            } else if let Request::MoreFeatures { features } = &request {
                let feedback = if self.takes_feedback { 0 } else { crewcraft_proto::more::FEEDBACK };
                let service_looks = if self.a_service_looks { 0 } else { crewcraft_proto::more::SERVICE_LOOKS };
                let administration = if self.administrator { 0 } else { crewcraft_proto::more::ADMINISTRATION };
                let links = if self.looks_at_links { 0 } else { crewcraft_proto::more::LINK_PREVIEWS };
                let entrance = if self.guests_enter { 0 } else { crewcraft_proto::more::GUEST_LINKS };
                self.more = features & crewcraft_proto::more::ALL & !feedback & !service_looks & !administration & !links & !entrance;
                (Response::Ok { cursor: self.more }, None)
            } else {
                dispatch(server, &self.user, id, &request, now_ms)?
            };
            // An offer to relay is answered by the caller, after the media server has answered (task T360b6). Nothing
            // after it is read yet, so answers stay in request order.
            if let Some(Follow::Relay { call, credential, offer }) = follow {
                self.offer = Some(PendingOffer { id, call, credential, offer });
                break;
            }
            let resp_bytes = encode_response(id, &response).map_err(ConnError::Request)?;
            let framed_resp = encode(&resp_bytes).map_err(ConnError::Frame)?;
            out.extend_from_slice(&framed_resp);
            // A service that is told to upload its files first was refused nothing (task T635).
            if self.service
                && let Response::Error { code, .. } = &response
                && *code != crate::dispatch::E_NO_SUCH_FILE
            {
                self.refusals.push(*code);
            }
            // An upload's answer carries the new upload's id or the finished file's (task T330b); a download's, the bytes
            // (task T330d).
            match follow {
                Some(Follow::Activity(snapshot)) => {
                    let payload = crewcraft_proto::activity::encode_snapshot(id, &snapshot).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&payload).map_err(ConnError::Frame)?);
                }
                Some(Follow::Current(frames)) => out.extend_from_slice(&frames),
                Some(Follow::Id(value)) => out.extend_from_slice(&encode(&encode_id(id, &value)).map_err(ConnError::Frame)?),
                Some(Follow::Files(files)) => {
                    let frame = crewcraft_proto::request::encode_files(id, &files).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Bytes(data)) => {
                    out.extend_from_slice(&encode(&encode_bytes(id, &data).map_err(ConnError::Request)?).map_err(ConnError::Frame)?);
                }
                Some(Follow::Saved(page)) => {
                    let frame = crewcraft_proto::request::encode_saved(id, &page).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Media { address, credential }) => {
                    let frame = crewcraft_proto::request::encode_media(id, &address, &credential).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::ServicePosted(found)) => {
                    out.extend_from_slice(&encode(&crewcraft_proto::service_post::encode_posted(id, found)).map_err(ConnError::Frame)?);
                }
                Some(Follow::Linked(linked)) => {
                    let frame = crewcraft_proto::linked_room::encode_linked(id, &linked).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::OwnRooms(page)) => {
                    let frame = crewcraft_proto::service_rooms::encode_rooms_page(id, &page).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Read(page)) => {
                    let frame = crewcraft_proto::service_read::encode_page(id, &page).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Continued(room)) => {
                    let frame = crewcraft_proto::request::encode_continued(id, &room).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::People(found)) => {
                    let frame = crewcraft_proto::new_room::encode_people(id, &found).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Room(room)) => {
                    let frame = crewcraft_proto::new_room::encode_room(id, &room).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Members { members, posters }) => {
                    if posters_on {
                        let frame = crewcraft_proto::posting::encode_posters(id, &posters).map_err(ConnError::Request)?;
                        out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                    }
                    let frame = crewcraft_proto::members::encode_members(id, &members).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Versions(page)) => {
                    let first = if page.versions.is_empty() { 0 } else { page.count };
                    let frame = crewcraft_proto::versions::encode_versions(id, first, &page.versions).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Groups(groups)) => {
                    let frame = crewcraft_proto::people_groups::encode_groups(id, &groups).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Presence(presence)) => {
                    let frame = crewcraft_proto::presence::encode_presence(id, &presence).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Shelf(page)) => {
                    let frame = crewcraft_proto::library::encode_page(id, &page).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::FoundDocuments { found, more }) => {
                    let frame = crewcraft_proto::library::encode_found(id, more, &found).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::DocumentLinks(links)) => {
                    let frame = crewcraft_proto::library_shares::encode_links(id, &links).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::SharedDocument(shared)) => {
                    let frame = crewcraft_proto::library_shares::encode_shared(id, &shared).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::DocumentVersions(versions)) => {
                    let frame = crewcraft_proto::library::encode_versions(id, &versions).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::FilePage { files, more }) => {
                    let frame = crewcraft_proto::file_pages::encode_page(id, more, &files).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Looked { page, more }) => {
                    let frame = crewcraft_proto::look_into::encode_page(id, more, &page).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Found { found, more }) => {
                    let frame = crewcraft_proto::find::encode_found(id, more, &found).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Polls(answer)) => {
                    let frame = crewcraft_proto::polls::encode_polls(id, &answer).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Waiting(waiting)) => {
                    let frame = crewcraft_proto::later::encode_waiting(id, &waiting, repeats_on).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Suggestions(suggestions)) => {
                    let frame = crewcraft_proto::suggestions::encode_suggestions(id, &suggestions).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Fates(told)) => {
                    let frame = crewcraft_proto::suggestions::encode_fates(id, &told).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Reports(reports)) => {
                    let frame = crewcraft_proto::reports::encode_reports(id, &reports).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Receipts(receipts)) => {
                    let frame = crewcraft_proto::receipts::encode_receipts(id, &receipts).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::CallNow(mut now)) => {
                    now.roles.take_if(|_| !call_roles_on);
                    if !call_hold_on {
                        now.held.clear();
                        now.rung.clear();
                    }
                    now.groups.take_if(|_| !call_groups_on);
                    let frame = crewcraft_proto::call_acts::encode_call_now(id, &now).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Writing(people)) => {
                    let frame = crewcraft_proto::writing::encode_writing(id, &people).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Calls { calls, more }) => {
                    let frame = crewcraft_proto::call_history::encode_calls(id, more, &calls).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Meetings(page)) => {
                    let frame = crewcraft_proto::meeting::encode_meetings(id, &page).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::WorkHours(all)) => {
                    let frame = crewcraft_proto::work_hours::encode_work_hours(id, &all).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Directory(answer)) => {
                    let frame = crewcraft_proto::directory::encode_directory(id, &answer).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Picture(answer)) => {
                    let frame = crewcraft_proto::pictures::encode_picture(id, &answer).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Stickers(stickers)) => {
                    let frame = crewcraft_proto::stickers::encode_stickers(id, &stickers).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Venues(answer)) => {
                    let frame = crewcraft_proto::venues::encode_venues(id, &answer).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Tabs(tabs)) => {
                    let frame = crewcraft_proto::tabs::encode_tabs(id, &tabs).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Notes(notes)) => {
                    let frame = crewcraft_proto::meeting_notes::encode_notes(id, &notes).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Series(meetings)) => {
                    let frame = crewcraft_proto::series::encode_series(id, &meetings).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::FreeTimes(all)) => {
                    let frame = crewcraft_proto::free_times::encode_free_times(id, &all).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Answers(answered)) => {
                    let frame = crewcraft_proto::answers::encode_answers(id, &answered).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::MeetingRoles(roles)) => {
                    let frame = crewcraft_proto::call_roles::encode_meeting_roles(id, &roles).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Attendance(attendance)) => {
                    let frame = crewcraft_proto::attendance::encode_attendance(id, &attendance).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Guest(reply)) => {
                    let frame = encode_guest(id, &reply).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                Some(Follow::Relay { .. }) | None => {}
            }

            // After a successful Sync, append the room's events as push frames.
            if let Request::Sync { room, cursor } = &request
                && matches!(response, Response::Ok { .. })
                && let Ok(service) = server.server().room(room)
                && let Ok(Since::Events(events)) = service.sync(&self.user, *cursor)
            {
                let archive = self.features & crewcraft_proto::request::FEATURE_ARCHIVE != 0;
                let calls_on = self.features & crewcraft_proto::request::FEATURE_CALLS != 0;
                let long_addresses = self.features & crewcraft_proto::request::FEATURE_LONG_ADDRESSES != 0;
                // The room's open call, before its events (task T360a1).
                if calls_on {
                    let names = self.more & crewcraft_proto::more::CALL_GUESTS != 0;
                    for mut state in server.call_state(room, &self.user, guests_on) {
                        if (!names && matches!(state, Push::CallGuests { .. })) || (!call_hold_on && matches!(state, Push::CallRung { .. })) {
                            continue;
                        }
                        if !long_addresses {
                            shorten_addresses(&mut state);
                        }
                        out.extend_from_slice(&encode(&encode_push(&state).map_err(ConnError::Request)?).map_err(ConnError::Frame)?);
                    }
                }
                // An archive room says so before its events (task T350d1).
                if archive && service.is_imported() {
                    let archived = encode_push(&Push::Archived { room: room.clone(), cursor: 0 }).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&archived).map_err(ConnError::Frame)?);
                }
                for (ev_cursor, ev) in events {
                    let mut push = to_push(room, ev_cursor, &ev);
                    name_reader(&mut push, &ev, &self.user);
                    // A client that did not agree to reactions only advances past them (task T341a), nor one that knows only
                    // the six past any other emoji (task T643).
                    if let Push::Reacted { reaction, .. } = &push
                        && (self.features & crewcraft_proto::request::FEATURE_REACTIONS == 0
                            || (matches!(reaction, Reaction::Emoji(_)) && self.more & crewcraft_proto::more::ANY_REACTION == 0))
                    {
                        push = Push::Other { room: room.clone(), cursor: ev_cursor };
                    }
                    // Nor to calls, past their history lines (task T360a1).
                    if let Push::CallLine { call, .. } = &push
                        && (!calls_on || (!guests_on && server.is_guest_call(*call)))
                    {
                        push = Push::Other { room: room.clone(), cursor: ev_cursor };
                    }
                    // Nor to continuing archives, past the line that links back to one (task T352).
                    if matches!(push, Push::Continued { .. }) && !continues {
                        push = Push::Other { room: room.clone(), cursor: ev_cursor };
                    }
                    // Nor to who is in a room, past the lines for its changes (task T319a).
                    if matches!(push, Push::RoomLine { .. }) && self.features & crewcraft_proto::request::FEATURE_MEMBERS == 0 {
                        push = Push::Other { room: room.clone(), cursor: ev_cursor };
                    }
                    // Nor to meetings, past their system lines (task T370a).
                    if let Push::MeetingLine { meeting, change, .. } = &push
                        && (!meetings_on || (!guests_on && (*change == MeetingChange::Lobby || server.guest_meeting_for(&self.user, *meeting))))
                    {
                        push = Push::Other { room: room.clone(), cursor: ev_cursor };
                    }
                    let posted = matches!(push, Push::Posted { .. });
                    // A deleted reply's thread is told too, so that the client knows where it was (task T478).
                    let was_posted = matches!(ev.kind, EventKind::Posted);
                    let times_on = self.features & crewcraft_proto::request::FEATURE_MESSAGE_TIMES != 0;
                    if !long_addresses {
                        shorten_addresses(&mut push);
                    }
                    let push_bytes = encode_push(&push).map_err(ConnError::Request)?;
                    let framed_push = encode(&push_bytes).map_err(ConnError::Frame)?;
                    out.extend_from_slice(&framed_push);
                    // When the message was sent follows its push: an imported message's original time (task T350d1), and any
                    // other's for a client that agreed to message times (task T439).
                    if posted
                        && (archive || times_on)
                        && let Some(sent_ms) = server.sent_of(room, ev_cursor, times_on)
                    {
                        let sent = encode_push(&Push::Sent { room: room.clone(), cursor: ev_cursor, sent_ms }).map_err(ConnError::Request)?;
                        out.extend_from_slice(&encode(&sent).map_err(ConnError::Frame)?);
                    }
                    // A reply's thread follows its push, for a client that agreed to threads (task T340a).
                    if was_posted
                        && self.features & crewcraft_proto::request::FEATURE_THREADS != 0
                        && let Some(parent) = server.parent_of(room, ev_cursor)
                    {
                        let threaded = encode_push(&Push::Threaded { room: room.clone(), cursor: ev_cursor, parent }).map_err(ConnError::Request)?;
                        out.extend_from_slice(&encode(&threaded).map_err(ConnError::Frame)?);
                    }
                    // So does what a quote reply quotes, for a client that agreed to quotes (task T342a).
                    if posted
                        && quotes_on
                        && let Some(quote) = server.quote_of(room, ev_cursor)
                    {
                        let quoted = encode_push(&Push::Quoted { room: room.clone(), cursor: ev_cursor, quote }).map_err(ConnError::Request)?;
                        out.extend_from_slice(&encode(&quoted).map_err(ConnError::Frame)?);
                    }
                    // And where a forwarded message comes from (task T440).
                    if posted
                        && forwards_on
                        && let Some(origin) = server.origin_of(room, ev_cursor)
                    {
                        let forwarded =
                            encode_push(&Push::Forwarded { room: room.clone(), cursor: ev_cursor, origin }).map_err(ConnError::Request)?;
                        out.extend_from_slice(&encode(&forwarded).map_err(ConnError::Frame)?);
                    }
                    // And that it is important or urgent (task T441).
                    if posted
                        && marks_on
                        && let Some(importance) = server.importance_of(room, ev_cursor)
                    {
                        let marked = encode_push(&Push::Marked { room: room.clone(), cursor: ev_cursor, importance }).map_err(ConnError::Request)?;
                        out.extend_from_slice(&encode(&marked).map_err(ConnError::Frame)?);
                    }
                    // A message's files follow its push, for a client that agreed to them (task T330c).
                    if posted && self.features & crewcraft_proto::request::FEATURE_FILES != 0 {
                        let files = server.attachments(room, ev_cursor);
                        if !files.is_empty() {
                            let attached =
                                encode_push(&Push::Attached { room: room.clone(), cursor: ev_cursor, files }).map_err(ConnError::Request)?;
                            out.extend_from_slice(&encode(&attached).map_err(ConnError::Frame)?);
                        }
                    }
                }
            }
            if let Request::ListRooms = request
                && matches!(response, Response::Ok { .. })
            {
                let listed = listed_rooms(server.server(), &self.user);
                let rooms = encode_rooms(id, &listed).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&rooms).map_err(ConnError::Frame)?);
                let details = details_on.then(|| crate::room_details::of(server.server(), &listed, teams_on));
                let teams = teams_on.then(|| crate::teams::of(server.server(), &self.user, &listed));
                let shared = shared_on.then(|| crate::teams::shared(server.server(), &listed));
                let archived = (details_on && archiving_on).then(|| crate::room_details::archived(server.server(), &listed));
                let posting = (details_on && posting_on).then(|| crate::room_details::posting(server.server(), &listed, &self.user));
                let kept = keeping_on.then(|| server.kept_rooms(&listed));
                if directs {
                    let among = crate::direct::among(server.server(), &self.user, listed);
                    let frame = crewcraft_proto::direct::encode_directs(id, &among).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                if let Some(details) = details {
                    let frame = crewcraft_proto::room_details::encode_details(id, &details).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                if let Some(archived) = archived {
                    let frame = crewcraft_proto::room_details::encode_archived(id, &archived).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                if let Some(posting) = posting {
                    let frame = crewcraft_proto::posting::encode_posting(id, &posting).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                if let Some(kept) = kept {
                    let frame = crewcraft_proto::keeping::encode_kept_rooms(id, &kept).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                if let Some(shared) = shared {
                    let frame = crewcraft_proto::teams::encode_shared(id, &shared).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
                if let Some(teams) = teams {
                    let frame = crewcraft_proto::teams::encode_teams(id, &teams).map_err(ConnError::Request)?;
                    out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
                }
            }
            // The complete pin projection follows every successful sync, even when the event tail has a gap.
            // Its cursor is a room-head revision, so a client never treats the snapshot as another timeline event.
            if let Request::Sync { room, .. } = &request
                && pins_saved
                && matches!(response, Response::Ok { .. })
                && let Some(pinned) = server.pin_state(room, &self.user)
            {
                let frame = encode_push(&pinned).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
            }
            // Personal read metadata changes independently of the room's event head and follows even an empty sync.
            if let Request::Sync { room, .. } = &request
                && reads
                && matches!(response, Response::Ok { .. })
                && let Some(state) = server.read_state(room, &self.user)
            {
                let frame = encode_push(&state).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
            }
            // The person's own room settings follow every successful sync, before any gap (task T346).
            if let Request::Sync { room, .. } = &request
                && room_settings
                && matches!(response, Response::Ok { .. })
                && let Ok(service) = server.server().room(room)
                && let Ok((settings, revision)) = service.room_settings(&self.user)
            {
                let push = Push::RoomSettings { room: room.clone(), cursor: service.head(), revision, settings: settings.told(mentions_only) };
                out.extend_from_slice(&encode(&encode_push(&push).map_err(ConnError::Request)?).map_err(ConnError::Frame)?);
            }
            // A guest may knock without changing the event head. Send an explicit count after every successful Sync.
            if let Request::Sync { room, .. } = &request
                && guests_on
                && let Response::Ok { cursor } = &response
            {
                let (revision, waiting) = server.guest_lobby_state(room, &self.user);
                let push = Push::GuestLobbyState { room: room.clone(), cursor: *cursor, revision, waiting };
                let frame = encode_push(&push).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
            }
            // After a successful ListRoomSettings, the settings frame its answer counted (task T346).
            if let Request::ListRoomSettings = request
                && matches!(response, Response::Ok { .. })
            {
                let mut rows = crate::dispatch::listed_room_settings(server.server(), &self.user);
                rows.iter_mut().for_each(|row| row.settings = row.settings.told(mentions_only));
                let frame = crewcraft_proto::room_settings::encode_list(id, &rows).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
            }
            // After a ListSections, the sections, when the client has others (task T447).
            if let Request::ListSections { known } = &request
                && let Response::Ok { cursor } = &response
                && cursor != known
            {
                let (revision, sections) = server.server().sections(&self.user);
                let frame = crewcraft_proto::sections::encode_sections(id, revision, sections).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
            }
            // After a successful RoomStamps, the stamps frame its answer counted (task T354).
            if let Request::RoomStamps = request
                && matches!(response, Response::Ok { .. })
            {
                let rows: Vec<_> = crate::dispatch::room_heads(server.server(), &self.user)
                    .into_iter()
                    .map(|(room, head)| {
                        let stamp = room_stamp(server, &room, &self.user, guests_on);
                        crewcraft_proto::room_stamps::RoomStamp { room, head, stamp }
                    })
                    .collect();
                let frame = crewcraft_proto::room_stamps::encode_stamps(id, &rows).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
            }
            // After a successful Search, the hits frame (task T320b), as the response counted them.
            if let Request::Search { query } = &request
                && matches!(response, Response::Ok { .. })
            {
                let hits = encode_hits(id, &server.found(&self.user, query)).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&hits).map_err(ConnError::Frame)?);
            }
            // This is deliberately the last frame of a successful gapped Sync: drain all negotiated metadata
            // before starting Current. Older clients retain their original explicit HistoryGap behavior.
            if let Request::Sync { room, cursor } = &request
                && gap_replay
                && matches!(response, Response::Ok { .. })
                && let Ok(service) = server.server().room(room)
                && let Ok(Since::Gap { oldest }) = service.sync(&self.user, *cursor)
            {
                let gap = Push::Gap { room: room.clone(), cursor: service.head(), after: *cursor, oldest };
                let frame = encode_push(&gap).map_err(ConnError::Request)?;
                out.extend_from_slice(&encode(&frame).map_err(ConnError::Frame)?);
            }
        }

        Ok(out)
    }
}

/// What a connection reads from the server it serves, besides dispatching requests. The in-memory server has rooms and
/// pinned messages and personal read positions; the durable one adds search, files, threads, imported times and calls.
trait Reads {
    fn server(&self) -> &Server;
    fn found(&self, user: &str, query: &str) -> Vec<SearchHit>;
    fn attachments(&self, room: &str, cursor: u64) -> Vec<crewcraft_proto::push::AttachedFile>;
    fn parent_of(&self, room: &str, cursor: u64) -> Option<u64>;
    fn quote_of(&self, _room: &str, _cursor: u64) -> Option<crewcraft_proto::quote::Quote> {
        None
    }
    fn origin_of(&self, _room: &str, _cursor: u64) -> Option<crewcraft_proto::forward::Origin> {
        None
    }
    fn importance_of(&self, _room: &str, _cursor: u64) -> Option<crewcraft_proto::importance::Importance> {
        None
    }
    /// What the person may not do (task T656).
    fn barred(&self, _user: &str) -> crewcraft_proto::rules::Barred {
        crewcraft_proto::rules::Barred::default()
    }
    /// Whether `request` is something the person may not do.
    fn keeps_from(&self, _user: &str, _request: &Request) -> bool {
        false
    }
    /// `DurableServer::kept_rooms`: the rules in memory alone do not have it.
    fn kept_rooms(&self, _listed: &[String]) -> Vec<(String, u32)> {
        Vec::new()
    }
    /// When the message at `cursor` was sent: only an imported message's original time, or, with `every`, any message's.
    fn sent_of(&self, room: &str, cursor: u64, every: bool) -> Option<u64>;
    fn call_state(&self, room: &str, user: &str, guests_on: bool) -> Vec<Push>;
    fn pin_state(&self, room: &str, user: &str) -> Option<Push>;
    fn read_state(&self, room: &str, user: &str) -> Option<Push>;
    fn guest_lobby_state(&self, _room: &str, _user: &str) -> (u64, u32) {
        (0, 0)
    }
    fn guest_meeting_for(&self, _user: &str, _meeting: u64) -> bool {
        false
    }
    fn is_guest_call(&self, _call: u64) -> bool {
        false
    }
}

impl Reads for Server {
    fn server(&self) -> &Server {
        self
    }
    fn found(&self, _: &str, _: &str) -> Vec<SearchHit> {
        Vec::new()
    }
    fn attachments(&self, _: &str, _: u64) -> Vec<crewcraft_proto::push::AttachedFile> {
        Vec::new()
    }
    fn parent_of(&self, _: &str, _: u64) -> Option<u64> {
        None
    }
    fn sent_of(&self, _: &str, _: u64, _: bool) -> Option<u64> {
        None
    }
    fn call_state(&self, _: &str, _: &str, _: bool) -> Vec<Push> {
        Vec::new()
    }
    fn pin_state(&self, room: &str, user: &str) -> Option<Push> {
        memory_pin_state(self, room, user)
    }
    fn read_state(&self, room: &str, user: &str) -> Option<Push> {
        memory_read_state(self, room, user)
    }
}

impl Reads for DurableServer {
    fn barred(&self, user: &str) -> crewcraft_proto::rules::Barred {
        DurableServer::barred(self, user)
    }
    fn keeps_from(&self, user: &str, request: &Request) -> bool {
        DurableServer::keeps_from(self, user, request)
    }
    fn kept_rooms(&self, listed: &[String]) -> Vec<(String, u32)> {
        DurableServer::kept_rooms(self, listed)
    }

    fn server(&self) -> &Server {
        DurableServer::server(self)
    }
    fn found(&self, user: &str, query: &str) -> Vec<SearchHit> {
        DurableServer::found(self, user, query)
    }
    fn attachments(&self, room: &str, cursor: u64) -> Vec<crewcraft_proto::push::AttachedFile> {
        DurableServer::attachments(self, room, cursor)
    }
    fn parent_of(&self, room: &str, cursor: u64) -> Option<u64> {
        DurableServer::parent_of(self, room, cursor)
    }
    fn quote_of(&self, room: &str, cursor: u64) -> Option<crewcraft_proto::quote::Quote> {
        DurableServer::quote_of(self, room, cursor)
    }
    fn origin_of(&self, room: &str, cursor: u64) -> Option<crewcraft_proto::forward::Origin> {
        DurableServer::origin_of(self, room, cursor)
    }
    fn importance_of(&self, room: &str, cursor: u64) -> Option<crewcraft_proto::importance::Importance> {
        DurableServer::importance_of(self, room, cursor)
    }
    fn sent_of(&self, room: &str, cursor: u64, every: bool) -> Option<u64> {
        if every { self.sent_ms(room, cursor) } else { self.imported_sent_ms(room, cursor) }
    }
    fn call_state(&self, room: &str, user: &str, guests_on: bool) -> Vec<Push> {
        call_state(self, room, user, guests_on)
    }
    fn pin_state(&self, room: &str, user: &str) -> Option<Push> {
        DurableServer::pin_state(self, room, user)
    }
    fn read_state(&self, room: &str, user: &str) -> Option<Push> {
        DurableServer::read_state(self, room, user)
    }
    fn guest_lobby_state(&self, room: &str, user: &str) -> (u64, u32) {
        DurableServer::guest_lobby_state(self, room, user).unwrap_or_default()
    }
    fn guest_meeting_for(&self, user: &str, meeting: u64) -> bool {
        DurableServer::guest_meeting_for(self, user, meeting)
    }
    fn is_guest_call(&self, call: u64) -> bool {
        DurableServer::is_guest_call(self, call)
    }
}

/// `user`'s change stamp for `room` (task T354, `crewcraft_proto::room_stamps`): a number that changes whenever what
/// follows a Sync of the room for them changes while the room's head stays the same. It is made from the same reads
/// the frames after a Sync are made from (their read position, their settings, the guest lobby, the open call with
/// its keys), so a kind of state added there is added here too. A change that moves the head needs no stamp.
fn room_stamp<S: Reads>(server: &S, room: &str, user: &str, guests_on: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let service = server.server().room(room).ok();
    service.as_ref().and_then(|service| service.read_position(user).ok()).hash(&mut hasher);
    service.as_ref().map(|service| service.is_read_only()).hash(&mut hasher);
    let settings = service.as_ref().and_then(|service| service.room_settings(user).ok());
    settings.map(|(settings, revision)| (settings.flags(), revision)).hash(&mut hasher);
    if guests_on {
        server.guest_lobby_state(room, user).hash(&mut hasher);
    }
    for state in server.call_state(room, user, guests_on) {
        encode_push(&state).ok().hash(&mut hasher);
    }
    hasher.finish()
}

fn memory_pin_state(server: &Server, slug: &str, user: &str) -> Option<Push> {
    let room = server.room(slug).ok()?;
    room.role(user)?;
    let (target, author, html, edited) = room.pinned_content().unwrap_or_default();
    Some(Push::Pinned { room: slug.to_owned(), cursor: room.head(), target, author, html, edited })
}

fn memory_read_state(server: &Server, slug: &str, user: &str) -> Option<Push> {
    let room = server.room(slug).ok()?;
    let (position, revision) = room.read_position(user).ok()?;
    let unread = room.unread(user).ok()? as u64;
    Some(Push::ReadState { room: slug.to_owned(), cursor: room.head(), position, revision, unread })
}

/// Build the complete bounded reply before returning its acknowledgement; storage failures remain fatal.
fn current_answer(
    server: &DurableServer,
    user: &str,
    id: u32,
    request: &Request,
    agreed: crate::current::Agreed,
) -> Option<Result<Answered, DurableConnError>> {
    use crate::current::CurrentError;
    let captured = match request {
        Request::Current { room } => server.current_for(room, user, id, agreed),
        // The window's own head is in its pages; its answer says whether the range holds newer messages (T353).
        Request::Window { room, after, before, from } => {
            server.window_for(room, user, id, (*after, *before), *from, agreed).map(|(newer, frames)| (u64::from(newer), frames))
        }
        _ => return None,
    };
    Some(match captured {
        Ok((cursor, frames)) => Ok((Response::Ok { cursor }, Some(Follow::Current(frames)))),
        Err(CurrentError::NoSuchRoom) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_ROOM), None)),
        Err(CurrentError::Unavailable) => Ok((refusal_of(crate::dispatch::E_NO_STORAGE), None)),
        Err(CurrentError::TooLarge) => Ok((refusal_of(crate::dispatch::E_OTHER), None)),
        Err(CurrentError::Storage(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Activity identity comes only from the authenticated connection; no request can name another person.
fn activity_answer(server: &mut DurableServer, user: &str, request: &Request, rows: (bool, bool)) -> Option<Result<Answered, DurableConnError>> {
    use crate::activity::ActivityError;
    Some(match request {
        Request::ListActivity { filter } => {
            let snapshot = server.activity_for(user, *filter, rows);
            Ok((Response::Ok { cursor: snapshot.head }, Some(Follow::Activity(snapshot))))
        }
        Request::MarkActivitySeen { through } => match server.mark_activity_seen(user, *through) {
            Ok(seen) => Ok((Response::Ok { cursor: seen }, None)),
            Err(ActivityError::PastHead) => Ok((refusal_of(crate::dispatch::E_ACTIVITY_POSITION), None)),
            Err(ActivityError::Storage(error)) => Err(DurableConnError::Storage(error)),
        },
        _ => return None,
    })
}

/// Answer a call request over a durable server (task T360a1): `None` for any other request. `Ok { cursor }` carries
/// the call's id; a refusal is an `Error`; a storage failure is fatal. With `media_device` (the client agreed to
/// `FEATURE_MEDIA` and its device is known), a started or joined call is followed by that device's media credential
/// (task T360b2).
fn calls(
    server: &mut DurableServer,
    user: &str,
    request: &Request,
    now_ms: u64,
    media_device: Option<u64>,
    guests_on: bool,
) -> Option<Result<Answered, DurableConnError>> {
    use crate::calls::{CallError, SealedKey};
    if !guests_on {
        let target = match request {
            Request::CallJoin { room, call }
            | Request::CallHeartbeat { room, call }
            | Request::CallKey { room, call, .. }
            | Request::CallSeal { room, call, .. }
            | Request::CallOffer { room, call, .. }
            | Request::CallAct { room, call, .. } => Some((room, *call)),
            _ => None,
        };
        // Another device signed in as the same person must still negotiate guest calls before using them.
        if let Some((room, call)) = target
            && server.server().room(room).is_ok_and(|service| service.role(user).is_some())
            && server.open_call(room).is_some_and(|open| open.id == call)
            && server.is_guest_call(call)
        {
            return Some(Ok((refusal_of(crate::dispatch::E_NO_SUCH_CALL), None)));
        }
    }
    let mut now = None;
    let answer = match request {
        Request::CallAct { room, call, act } => server.call_act(room, user, *call, act, now_ms).map(|is| {
            now = Some(Follow::CallNow(is));
            *call
        }),
        Request::CallStart { room, video } => server.call_start(room, user, *video, now_ms),
        Request::CallJoin { room, call } => server.call_join(room, user, *call, now_ms).map(|()| *call),
        Request::CallHeartbeat { room, call } => server.call_heartbeat(room, user, *call, now_ms).map(|()| *call),
        Request::CallLeave { room, call } => server.call_leave(room, user, *call, now_ms).map(|()| *call),
        Request::CallKey { room, call, public } => server.call_key(room, user, *call, *public, now_ms).map(|()| *call),
        Request::CallSeal { room, call, to, kid, sealed } => {
            server.call_seal(room, user, *call, SealedKey { to, kid: *kid, sealed: sealed.clone() }, now_ms).map(|()| *call)
        }
        // An offer needs media agreed and the device known; then only someone in the call may send one (task T360b6).
        Request::CallOffer { .. } if media_device.is_none() => Err(CallError::NotAllowed),
        Request::CallOffer { room, call, .. } => server.may_offer(room, user, *call).map(|()| *call),
        _ => return None,
    };
    Some(match answer {
        Ok(call) => {
            let follow = match (media_device, request) {
                (Some(device), Request::CallStart { room, .. } | Request::CallJoin { room, .. }) => {
                    media_follow(server, room, user, call, device, now_ms)
                }
                (_, Request::CallOffer { credential, offer, .. }) => {
                    Some(Follow::Relay { call, credential: credential.clone(), offer: offer.clone() })
                }
                _ => now,
            };
            Ok((Response::Ok { cursor: call }, follow))
        }
        Err(CallError::NotMember) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_ROOM), None)),
        Err(CallError::NotAllowed) => Ok((refusal_of(crate::dispatch::E_NOT_ALLOWED), None)),
        Err(CallError::NoSuchCall) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_CALL), None)),
        Err(CallError::NoSuchPerson) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_PERSON), None)),
        Err(CallError::MediaUnusable) => Ok((refusal_of(crate::dispatch::E_NOT_ALLOWED), None)),
        Err(CallError::Durable(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `Continue` over a durable server (task T352): `None` for any other request. A person who cannot read the
/// room is answered as for a room that does not exist; a room that is not an archive is not allowed; a storage failure
/// is fatal.
fn continuation(server: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::continuation::ContinueError;
    let Request::Continue { archive } = request else { return None };
    Some(match server.continue_archive(archive, user, now_ms) {
        // A room no request could name is never answered as the continuation.
        Ok(room) if room.is_empty() || room.len() > crewcraft_proto::message::MAX_NAME => Ok((refusal_of(crate::dispatch::E_OTHER), None)),
        Ok(room) => Ok((Response::Ok { cursor: 0 }, Some(Follow::Continued(room)))),
        Err(ContinueError::NotReadable) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_ROOM), None)),
        Err(ContinueError::NotArchive | ContinueError::TakenOut) => Ok((refusal_of(crate::dispatch::E_NOT_ALLOWED), None)),
        Err(ContinueError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
        Err(ContinueError::Durable(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer a service account's `ServicePost` (task T620f), `ServicePostFiles` (task T635), `ServiceNotify` (task T621) and `ServiceDirect` (task T552) over
/// a durable server: `None` for any other request. The connection has already checked that it is a service's. A storage failure is fatal.
fn service_post(
    server: &mut DurableServer,
    people: &dyn People,
    user: &str,
    request: &Request,
    now_ms: u64,
) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch::{E_BAD_KEY, E_BAD_NAME, E_CONFLICT, E_NO_SUCH_FILE, E_NO_SUCH_PERSON, E_NOT_ALLOWED, E_TOO_MANY_ROOMS, error_code};
    use crate::service_notice::{Notice, NoticeError};
    use crate::service_post::ServicePostError;
    let posted = match request {
        Request::ServicePost { room, key, text } => server.service_post(room, user, key, text, now_ms).map_err(NoticeError::Post),
        Request::ServicePostFiles { room, key, text, files } => {
            server.service_post_files(room, user, key, text, files, now_ms).map_err(NoticeError::Post)
        }
        Request::ServiceNotify { person, room_name, key, text } => {
            server.service_notify(user, Notice { person, room_name, key, text }, people, now_ms)
        }
        Request::ServiceDirect { person, key, text } => server.service_direct(user, person, key, text, people, now_ms),
        _ => return None,
    };
    let code = match posted {
        Ok(posted) => return Some(Ok((Response::Ok { cursor: posted.cursor }, Some(Follow::ServicePosted(posted.found))))),
        Err(NoticeError::BadName(_)) => E_BAD_NAME,
        Err(NoticeError::NoSuchPerson) => E_NO_SUCH_PERSON,
        Err(NoticeError::TooManyRooms) => E_TOO_MANY_ROOMS,
        Err(NoticeError::TakenOut) => E_NOT_ALLOWED,
        Err(NoticeError::Post(ServicePostError::BadKey)) => E_BAD_KEY,
        Err(NoticeError::Post(ServicePostError::Conflict)) => E_CONFLICT,
        Err(NoticeError::Post(ServicePostError::NoSuchFile)) => E_NO_SUCH_FILE,
        Err(NoticeError::Post(ServicePostError::Durable(DurableError::Server(error)))) => error_code(error),
        Err(NoticeError::Post(ServicePostError::Durable(error))) => return Some(Err(DurableConnError::Storage(error))),
    };
    Some(Ok((refusal_of(code), None)))
}

/// Answer a service account's `ServiceRead` and `ServiceReply` (task T622a) and `ServiceRooms` (task T551), as `service_post` does.
fn service_reads(server: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch::{E_ACTIVITY_POSITION, E_BAD_KEY, E_CONFLICT, E_NO_SUCH_FILE, E_NO_SUCH_MESSAGE, E_NO_SUCH_ROOM, E_NOT_ALLOWED, error_code};
    use crate::service_post::ServicePostError;
    use crate::service_reads::ReadError;
    let answered = match request {
        Request::ServiceRead { room, after } => {
            server.service_read(room, user, *after).map(|(next, page)| (Response::Ok { cursor: next }, Some(Follow::Read(page))))
        }
        Request::ServiceRooms { after } => {
            server.service_rooms_page(user, after).map(|page| (Response::Ok { cursor: 0 }, Some(Follow::OwnRooms(page))))
        }
        Request::ServiceReply { room, quoted, key, text } => server
            .service_reply(room, user, *quoted, key, text, now_ms)
            .map(|posted| (Response::Ok { cursor: posted.cursor }, Some(Follow::ServicePosted(posted.found)))),
        _ => return None,
    };
    let code = match answered {
        Ok(answer) => return Some(Ok(answer)),
        Err(ReadError::NoSuchRoom) => E_NO_SUCH_ROOM,
        Err(ReadError::NotAllowed) => E_NOT_ALLOWED,
        Err(ReadError::PastEnd) => E_ACTIVITY_POSITION,
        Err(ReadError::NoSuchMessage) => E_NO_SUCH_MESSAGE,
        Err(ReadError::Post(ServicePostError::BadKey)) => E_BAD_KEY,
        Err(ReadError::Post(ServicePostError::Conflict)) => E_CONFLICT,
        // A reply has no files.
        Err(ReadError::Post(ServicePostError::NoSuchFile)) => E_NO_SUCH_FILE,
        Err(ReadError::Post(ServicePostError::Durable(DurableError::Server(error)))) => error_code(error),
        Err(ReadError::Post(ServicePostError::Durable(error))) => return Some(Err(DurableConnError::Storage(error))),
    };
    Some(Ok((refusal_of(code), None)))
}

/// Answer `ServiceSuggest` and `ServiceSuggestions`, a service account's, and `Suggestions`, a person's (task T553): `None` for
/// any other request. A storage failure is fatal.
fn suggestions(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch::{E_BAD_KEY, E_CONFLICT, E_NO_SUCH_MESSAGE, E_NO_SUCH_PERSON, E_NOT_ALLOWED, E_TOO_MANY_WAITING, error_code};
    use crate::suggestions::SuggestError;
    let list = |follow| (Response::Ok { cursor: 0 }, Some(follow));
    let answered = match request {
        Request::Suggestions => Ok(list(Follow::Suggestions(s.suggestions(user)))),
        Request::ServiceSuggest(suggest) => {
            s.suggest(user, suggest, people, now_ms).map(|posted| (Response::Ok { cursor: posted.cursor }, Some(Follow::ServicePosted(posted.found))))
        }
        Request::ServiceSuggestions { withdraw } => s.suggested_by(user, *withdraw).map(|told| list(Follow::Fates(told))),
        _ => return None,
    };
    let code = match answered {
        Ok(answer) => return Some(Ok(answer)),
        Err(SuggestError::BadKey) => E_BAD_KEY,
        Err(SuggestError::Conflict) => E_CONFLICT,
        Err(SuggestError::NotAllowed) => E_NOT_ALLOWED,
        Err(SuggestError::NoSuchPerson) => E_NO_SUCH_PERSON,
        Err(SuggestError::NoSuchMessage | SuggestError::NotWaiting) => E_NO_SUCH_MESSAGE,
        Err(SuggestError::TooMany) => E_TOO_MANY_WAITING,
        Err(SuggestError::Durable(DurableError::Server(error))) => error_code(error),
        Err(SuggestError::Durable(error)) => return Some(Err(DurableConnError::Storage(error))),
    };
    Some(Ok((refusal_of(code), None)))
}

/// Answer a service account's `ServiceRoom` (task T494), as `service_post` does.
fn service_room(
    server: &mut DurableServer,
    people: &dyn People,
    user: &str,
    request: &Request,
    now_ms: u64,
) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch::{E_BAD_KEY, E_BAD_NAME, E_NO_SUCH_PERSON, E_NOT_ALLOWED, E_RATE_LIMITED, E_ROOM_FULL, E_TOO_MANY_ROOMS, error_code};
    use crate::linked_room::{LinkedError, Wanted};
    let Request::ServiceRoom { record, name, people: named } = request else { return None };
    let code = match server.service_room(user, Wanted { record, name, people: named }, people, now_ms) {
        Ok(linked) => return Some(Ok((Response::Ok { cursor: 0 }, Some(Follow::Linked(linked))))),
        Err(LinkedError::BadRecord) => E_BAD_KEY,
        Err(LinkedError::BadName(_)) => E_BAD_NAME,
        Err(LinkedError::NobodyToOwn) => E_NO_SUCH_PERSON,
        Err(LinkedError::TooMany) => E_TOO_MANY_ROOMS,
        Err(LinkedError::TakenOut) => E_NOT_ALLOWED,
        Err(LinkedError::Full) => E_ROOM_FULL,
        Err(LinkedError::RateLimited) => E_RATE_LIMITED,
        Err(LinkedError::Durable(DurableError::Server(error))) => error_code(error),
        Err(LinkedError::Durable(error)) => return Some(Err(DurableConnError::Storage(error))),
    };
    Some(Ok((refusal_of(code), None)))
}

/// Answer `FindPeople` and `CreateRoom` (task T317) and `OpenDirect` (task T318) over a durable server: `None` for any
/// other request. A storage failure is fatal.
fn new_room(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::new_room::NewRoomError;
    let made = match request {
        Request::FindPeople { query } => {
            let found = people.find(query, user);
            return Some(Ok((Response::Ok { cursor: found.people.len() as u64 }, Some(Follow::People(found)))));
        }
        Request::CreateRoom { name, people: picked } => s.create_group(user, name, picked, people, now_ms),
        Request::OpenDirect { person } => s.open_direct(user, person, people, now_ms),
        _ => return None,
    };
    Some(match made {
        Ok(room) => Ok((Response::Ok { cursor: 0 }, Some(Follow::Room(room)))),
        Err(NewRoomError::BadName(_)) => Ok((refusal_of(crate::dispatch::E_BAD_NAME), None)),
        Err(NewRoomError::NoSuchPerson) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_PERSON), None)),
        Err(NewRoomError::TooMany) => Ok((refusal_of(crate::dispatch::E_TOO_MANY_ROOMS), None)),
        Err(NewRoomError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
        Err(NewRoomError::Durable(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `Team` (task T533) over a durable server: `None` for any other request. A storage failure is fatal.
fn teams(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch as code;
    use crate::teams::{Done, TeamError};
    let Request::Team(ask) = request else { return None };
    let refused = |code: u16| Ok((refusal_of(code), None));
    Some(match s.team(user, ask, people, now_ms) {
        Ok(Done::Made(room)) => Ok((Response::Ok { cursor: 0 }, Some(Follow::Room(room)))),
        Ok(Done::At(cursor)) => Ok((Response::Ok { cursor }, None)),
        Err(TeamError::NoSuchTeam) => refused(code::E_NO_SUCH_ROOM),
        Err(TeamError::NotAllowed) => refused(code::E_NOT_ALLOWED),
        Err(TeamError::BadName(_)) => refused(code::E_BAD_NAME),
        Err(TeamError::NameTaken) => refused(code::E_NAME_TAKEN),
        Err(TeamError::NoSuchPerson) => refused(code::E_NO_SUCH_PERSON),
        Err(TeamError::Archived) => refused(code::E_CONFLICT),
        Err(TeamError::TooMany) => refused(code::E_TOO_MANY_ROOMS),
        Err(TeamError::Fixed) => refused(code::E_FIXED_ROOM),
        Err(TeamError::Full) => refused(code::E_ROOM_FULL),
        Err(TeamError::RateLimited) => refused(code::E_RATE_LIMITED),
        Err(TeamError::Durable(DurableError::Server(error))) => refused(code::error_code(error)),
        Err(TeamError::Durable(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `ListVersions` (task T479): `None` for any other request.
fn versions(s: &mut DurableServer, user: &str, request: &Request) -> Option<Result<Answered, DurableConnError>> {
    let Request::ListVersions { room, target, before } = request else { return None };
    Some(Ok(match s.earlier_versions(user, room, *target, *before) {
        Ok(page) => (Response::Ok { cursor: u64::from(page.count) }, Some(Follow::Versions(page))),
        Err(error) => (refusal_of(crate::dispatch::error_code(error)), None),
    }))
}

/// Answer `ListGroups` (task T520): `None` for any other request.
fn groups(s: &mut DurableServer, user: &str, request: &Request) -> Option<Result<Answered, DurableConnError>> {
    let Request::ListGroups { room } = request else { return None };
    Some(Ok(match s.groups_in(user, room) {
        Ok(groups) => (Response::Ok { cursor: groups.len() as u64 }, Some(Follow::Groups(groups))),
        Err(error) => (refusal_of(crate::dispatch::error_code(error)), None),
    }))
}

/// Answer `Writing` (task T483): `None` for any other request.
fn writing(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    let Request::Writing { room, writing } = request else { return None };
    Some(Ok(match s.writing(room, user, *writing, now_ms) {
        Ok(people) => (Response::Ok { cursor: 0 }, Some(Follow::Writing(people))),
        Err(error) => (refusal_of(crate::dispatch::error_code(error)), None),
    }))
}

/// Answer `PostPoll`, `Polls`, `Vote` and `ClosePoll` (task T488): `None` for any other request. A storage failure is fatal.
fn polls(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::polls::PollError;
    let done = match request {
        Request::PostPoll { room, poll } => s.post_poll(room, user, poll, now_ms).map(|cursor| (Response::Ok { cursor }, None)),
        Request::Polls { room, version, names } => {
            s.polls(room, user, *version, *names).map(|answer| (Response::Ok { cursor: 0 }, Some(Follow::Polls(answer))))
        }
        Request::Vote { room, cursor, choices } => s.vote(room, user, *cursor, *choices, now_ms).map(|()| (Response::Ok { cursor: 0 }, None)),
        Request::ClosePoll { room, cursor } => s.close_poll(room, user, *cursor).map(|()| (Response::Ok { cursor: 0 }, None)),
        _ => return None,
    };
    let refused = |code| Ok((refusal_of(code), None));
    Some(match done {
        Ok(answer) => Ok(answer),
        Err(PollError::TooMany) => refused(crate::dispatch::E_TOO_MANY_POLLS),
        Err(PollError::NoSuchPoll) => refused(crate::dispatch::E_NO_SUCH_MESSAGE),
        Err(PollError::Closed) => refused(crate::dispatch::E_POLL_CLOSED),
        Err(PollError::Durable(DurableError::Server(error))) => refused(crate::dispatch::error_code(error)),
        Err(PollError::Durable(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `Later`, `Repeat` and `Waiting` (tasks T487 and T563): `None` for any other request. A storage failure is fatal.
fn later(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch::{E_BAD_ATTACHMENT, E_NO_SUCH_MESSAGE, E_TOO_MANY_WAITING};
    use crate::later::LaterError;
    use crate::quote::QuoteError;
    let done = match request {
        Request::Later { draft } => s.send_later(user, draft, now_ms).map(|number| (Response::Ok { cursor: number }, None)),
        Request::Repeat { draft, repeat } => s.send_repeatedly(user, draft, repeat, now_ms).map(|number| (Response::Ok { cursor: number }, None)),
        Request::Waiting { act } => s.waiting(user, act.as_ref(), now_ms).map(|waiting| (Response::Ok { cursor: 0 }, Some(Follow::Waiting(waiting)))),
        _ => return None,
    };
    let refused = |code| Ok((refusal_of(code), None));
    Some(match done {
        Ok(answer) => Ok(answer),
        Err(LaterError::TooMany) => refused(E_TOO_MANY_WAITING),
        Err(LaterError::NotWaiting | LaterError::Post(QuoteError::NoSuchMessage)) => refused(E_NO_SUCH_MESSAGE),
        Err(LaterError::Post(QuoteError::BadAttachment)) => refused(E_BAD_ATTACHMENT),
        Err(LaterError::Post(QuoteError::Durable(DurableError::Server(error)))) => refused(crate::dispatch::error_code(error)),
        Err(LaterError::Post(QuoteError::Durable(error))) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `Report` and `Reports` (task T486): `None` for any other request. Nobody reports to a server without moderators,
/// where nobody would read it, and only a moderator reads what was. A storage failure is fatal.
fn reports(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    let done = match request {
        Request::Report { .. } if !people.anyone_moderates() => return Some(Ok((refusal_of(crate::dispatch::E_NO_SUCH_PERSON), None))),
        Request::Report { room, target, reason } => s.report(room, user, *target, reason, now_ms).map(|()| None),
        Request::Reports { .. } if !people.moderates(user) => return Some(Ok((refusal_of(crate::dispatch::E_NOT_ALLOWED), None))),
        Request::Reports { handle } => s.handle_reports(user, *handle).map(|reports| Some(Follow::Reports(reports))),
        _ => return None,
    };
    Some(match done {
        Ok(follow) => Ok((Response::Ok { cursor: 0 }, follow)),
        Err(DurableError::Server(error)) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
        Err(error) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `Receipts` (task T485): `None` for any other request. A storage failure is fatal.
fn receipts(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    let Request::Receipts { room, set } = request else { return None };
    Some(match s.receipts(room, user, *set, now_ms) {
        Ok(receipts) => Ok((Response::Ok { cursor: 0 }, Some(Follow::Receipts(receipts)))),
        Err(DurableError::Server(error)) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
        Err(error) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `Here`, `SetStatus` (task T481) and `SetAbsence` (task T513), where `expected` have not signed in yet (task T497), for
/// an app that knows `absences` or does not: `None` for any other request. A storage failure is fatal.
fn presence(
    s: &mut DurableServer,
    expected: &[&str],
    absences: bool,
    user: &str,
    request: &Request,
    now_ms: u64,
) -> Option<Result<Answered, DurableConnError>> {
    Some(match request {
        Request::Here { idle_s, known } => {
            let mut presence = s.here_with(user, *idle_s, expected, now_ms);
            if !absences {
                (presence.absence, presence.absent) = (None, Vec::new());
            }
            crewcraft_proto::presence::cursor(&presence)
                .map(|cursor| (Response::Ok { cursor }, (cursor != *known).then_some(Follow::Presence(presence))))
                .map_err(|error| DurableConnError::Protocol(ConnError::Request(error)))
        }
        Request::SetAbsence { absence } => match s.set_absence(user, absence.clone(), now_ms) {
            Ok(true) => Ok((Response::Ok { cursor: 0 }, None)),
            Ok(false) => Ok((crate::dispatch::refusal(crate::dispatch::E_BAD_TEXT), None)),
            Err(DurableError::Server(error)) => Ok((crate::dispatch::refusal(crate::dispatch::error_code(error)), None)),
            Err(error) => Err(DurableConnError::Storage(error)),
        },
        Request::SetStatus { choice, text, minutes } => match s.set_status(user, *choice, text, *minutes, now_ms) {
            Ok(()) => Ok((Response::Ok { cursor: 0 }, None)),
            Err(DurableError::Server(error)) => Ok((crate::dispatch::refusal(crate::dispatch::error_code(error)), None)),
            Err(error) => Err(DurableConnError::Storage(error)),
        },
        _ => return None,
    })
}

/// Answer `CallReport` (task T580): `None` for any other request.
fn call_report(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    let Request::CallReport { call, report } = request else { return None };
    Some(match s.call_report(user, *call, report, now_ms) {
        Ok(Some(())) => Ok((Response::Ok { cursor: 0 }, None)),
        Ok(None) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_CALL), None)),
        Err(DurableError::Server(error)) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
        Err(error) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `WorkHours` (task T559): `None` for any other request.
fn work_hours(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crewcraft_proto::work_hours::{HoursAsk, cursor};
    let Request::WorkHours(ask) = request else { return None };
    let known = match ask {
        HoursAsk::Read { known } => *known,
        HoursAsk::Give { hours } => {
            return Some(match s.give_work_hours(user, *hours, now_ms) {
                Ok(true) => Ok((Response::Ok { cursor: 0 }, None)),
                Ok(false) => Ok((crate::dispatch::refusal(crate::dispatch::E_BAD_TEXT), None)),
                Err(DurableError::Server(error)) => Ok((crate::dispatch::refusal(crate::dispatch::error_code(error)), None)),
                Err(error) => Err(DurableConnError::Storage(error)),
            });
        }
    };
    let all = s.work_hours(user);
    let answered = cursor(&all).map(|cursor| (Response::Ok { cursor }, (cursor != known).then_some(Follow::WorkHours(all))));
    Some(answered.map_err(|error| DurableConnError::Protocol(ConnError::Request(error))))
}

/// Answer `Picture` (task T561): `None` for any other request.
fn picture(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::pictures::PictureError;
    use crewcraft_proto::pictures::{PictureAnswer, PictureAsk, cursor};
    let Request::Picture(ask) = request else { return None };
    let done = Response::Ok { cursor: 0 };
    Some(match ask {
        PictureAsk::List { known } => {
            let people = s.pictures(people);
            let answered =
                cursor(&people).map(|cursor| (Response::Ok { cursor }, (cursor != *known).then_some(Follow::Picture(PictureAnswer::List(people)))));
            answered.map_err(|error| DurableConnError::Protocol(ConnError::Request(error)))
        }
        PictureAsk::Of { person } => Ok(match s.picture(person, people) {
            Some(bytes) => (done, Some(Follow::Picture(PictureAnswer::Bytes(bytes)))),
            None => (refusal_of(crate::dispatch::E_NO_SUCH_FILE), None),
        }),
        PictureAsk::Give { bytes } => match s.give_picture(user, bytes, now_ms) {
            Ok(()) => Ok((done, None)),
            Err(PictureError::BadPicture) => Ok((refusal_of(crate::dispatch::E_BAD_FILE), None)),
            Err(PictureError::NoStorage | PictureError::Storage) => Ok((refusal_of(crate::dispatch::E_NO_STORAGE), None)),
            Err(PictureError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
            Err(PictureError::Durable(error)) => Err(DurableConnError::Storage(error)),
        },
    })
}

/// Answer `Stickers` (task T641): `None` for any other request.
fn stickers(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch as code;
    use crate::stickers::StickerError;
    use crewcraft_proto::stickers::StickerAsk;
    let Request::Stickers(ask) = request else { return None };
    let changed = match ask {
        StickerAsk::List => {
            let stickers = s.stickers(user, people);
            return Some(Ok((Response::Ok { cursor: stickers.len() as u64 }, Some(Follow::Stickers(stickers)))));
        }
        StickerAsk::Add { file, name } => s.add_sticker(user, file, name, now_ms),
        StickerAsk::Remove { file } => s.remove_sticker(user, file, people, now_ms),
    };
    let code = match changed {
        Ok(()) => return Some(Ok((Response::Ok { cursor: 0 }, None))),
        Err(StickerError::NotFound) => code::E_NO_SUCH_FILE,
        Err(StickerError::BadPicture) => code::E_BAD_FILE,
        Err(StickerError::BadName) => code::E_BAD_NAME,
        Err(StickerError::NameTaken) => code::E_NAME_TAKEN,
        Err(StickerError::Same) => code::E_CONFLICT,
        Err(StickerError::Full) => code::E_LIBRARY_FULL,
        Err(StickerError::NotAllowed) => code::E_NOT_ALLOWED,
        Err(StickerError::NoStorage) => code::E_NO_STORAGE,
        Err(StickerError::Durable(DurableError::Server(error))) => code::error_code(error),
        Err(StickerError::Durable(error)) => return Some(Err(DurableConnError::Storage(error))),
    };
    Some(Ok((refusal_of(code), None)))
}

/// Answer `Venues` (task T648): `None` for any other request.
fn venues(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch as code;
    use crate::meetings::MeetingError;
    use crate::venues::VenueError;
    use crewcraft_proto::venues::{VenueAnswer, VenueAsk};
    let Request::Venues(ask) = request else { return None };
    let changed = match ask {
        VenueAsk::List => Ok(()),
        VenueAsk::Add { name, seats } => s.add_venue(user, people, name, *seats, now_ms).map(|_| ()),
        VenueAsk::Change { venue, name, seats } => s.change_venue(user, people, *venue, (name, *seats), now_ms),
        VenueAsk::Remove { venue } => s.remove_venue(user, people, *venue, now_ms),
        VenueAsk::Book { .. } | VenueAsk::Between { .. } | VenueAsk::Free { .. } | VenueAsk::Of { .. } => Ok(()),
    };
    let answer = changed.and_then(|()| match ask {
        VenueAsk::Book { venue, meetings } => s.book_venue(user, *venue, meetings, now_ms),
        VenueAsk::Between { from_ms, to_ms } => s.booked_between(user, *from_ms, *to_ms),
        VenueAsk::Free { meetings } => s.free_venues(user, meetings),
        VenueAsk::Of { meetings } => s.venues_of(user, meetings),
        _ => Ok(s.venues(user, people, now_ms)),
    });
    let code = match answer {
        Ok(answer) => {
            let count = match &answer {
                VenueAnswer::All { venues, .. } => venues.len(),
                VenueAnswer::Booked(meetings) => meetings.len(),
                VenueAnswer::Free(venues) => venues.len(),
            };
            return Some(Ok((Response::Ok { cursor: count as u64 }, Some(Follow::Venues(answer)))));
        }
        Err(VenueError::NotFound) => code::E_NO_SUCH_FILE,
        Err(VenueError::BadName) => code::E_BAD_NAME,
        Err(VenueError::NameTaken) => code::E_NAME_TAKEN,
        Err(VenueError::Full) => code::E_LIBRARY_FULL,
        Err(VenueError::NotAllowed) => code::E_NOT_ALLOWED,
        Err(VenueError::Taken) => code::E_CONFLICT,
        Err(VenueError::Meeting(MeetingError::Durable(DurableError::Server(error)))) => code::error_code(error),
        Err(VenueError::Meeting(MeetingError::Durable(error))) => return Some(Err(DurableConnError::Storage(error))),
        Err(VenueError::Meeting(error)) => code::meeting_error_code(error),
    };
    Some(Ok((refusal_of(code), None)))
}

/// Answer `Tabs` (task T645): `None` for any other request.
fn tabs(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch as code;
    use crate::tabs::TabError;
    use crewcraft_proto::tabs::TabAsk;
    let Request::Tabs { room, ask } = request else { return None };
    let answer = match ask {
        TabAsk::List => s.tabs(user, room).map(|tabs| (tabs.tabs.len() as u64, Some(Follow::Tabs(tabs)))),
        TabAsk::Read { tab, known } => s.tab_notes(user, room, *tab).map(|notes| {
            let newer = notes.version != 0 && notes.version != *known;
            (notes.version, newer.then(|| Follow::Notes(notes.clone())))
        }),
        ask => s.change_tabs(user, room, ask, now_ms).map(|cursor| (cursor, None)),
    };
    let code = match answer {
        Ok((cursor, follow)) => return Some(Ok((Response::Ok { cursor }, follow))),
        Err(TabError::NoSuchRoom) => code::E_NO_SUCH_ROOM,
        Err(TabError::NoSuchTab | TabError::NoSuchDocument) => code::E_NO_SUCH_FILE,
        Err(TabError::BadName) => code::E_BAD_NAME,
        Err(TabError::BadAddress | TabError::BadText) => code::E_BAD_TEXT,
        Err(TabError::Full) => code::E_LIBRARY_FULL,
        Err(TabError::NotAllowed) => code::E_NOT_ALLOWED,
        Err(TabError::Conflict) => code::E_CONFLICT,
        Err(TabError::Durable(DurableError::Server(error))) => code::error_code(error),
        Err(TabError::Durable(error)) => return Some(Err(DurableConnError::Storage(error))),
    };
    Some(Ok((refusal_of(code), None)))
}

/// Answer `Directory` (task T560): `None` for any other request.
fn directory(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::directory::CardError;
    use crewcraft_proto::directory::{DirectoryAnswer, DirectoryAsk};
    let Request::Directory(ask) = request else { return None };
    let done = Response::Ok { cursor: 0 };
    Some(match ask {
        DirectoryAsk::Find { query } => {
            let (people, more) = s.find_in_directory(query, people);
            Ok((done, Some(Follow::Directory(DirectoryAnswer::Found { people, more }))))
        }
        DirectoryAsk::Card { address } => match s.card(user, if address.is_empty() { user } else { address }, people) {
            Some(card) => Ok((done, Some(Follow::Directory(DirectoryAnswer::Card(Box::new(card)))))),
            None => Ok((refusal_of(crate::dispatch::E_NO_SUCH_PERSON), None)),
        },
        DirectoryAsk::Give { details } => match s.give_details(user, details, people, now_ms) {
            Ok(()) => Ok((done, None)),
            Err(CardError::BadText) => Ok((refusal_of(crate::dispatch::E_BAD_TEXT), None)),
            Err(CardError::NoSuchPerson) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_PERSON), None)),
            Err(CardError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
            Err(CardError::Durable(error)) => Err(DurableConnError::Storage(error)),
        },
    })
}

/// Answer `ListCalls` (task T480): `None` for any other request.
fn past_calls(s: &DurableServer, user: &str, request: &Request) -> Option<Result<Answered, DurableConnError>> {
    let Request::ListCalls { missed, before } = request else { return None };
    let (calls, more) = s.past_calls(user, *missed, *before);
    Some(Ok((Response::Ok { cursor: calls.len() as u64 }, Some(Follow::Calls { calls, more }))))
}

/// Answer `Find` (task T492): `None` for any other request.
fn find(s: &DurableServer, user: &str, request: &Request) -> Option<Result<Answered, DurableConnError>> {
    let Request::Find(ask) = request else { return None };
    let (found, more) = s.find(user, ask);
    Some(Ok((Response::Ok { cursor: found.len() as u64 }, Some(Follow::Found { found, more }))))
}

/// Answer `LookInto` (task T495), also from a service that may look (task T554): `None` for any other request. Whoever
/// sends the answer writes `take_looked` to the audit log first.
fn look_into(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request) -> Option<Result<Answered, DurableConnError>> {
    let Request::LookInto(ask) = request else { return None };
    let service = people.service_looks(user);
    if !service && !people.moderates(user) {
        return Some(Ok((refusal_of(crate::dispatch::E_NOT_ALLOWED), None)));
    }
    Some(Ok(match if service { s.service_look_into(ask) } else { s.look_into(ask) } {
        Ok((page, more)) => (Response::Ok { cursor: page.len() as u64 }, Some(Follow::Looked { page, more })),
        Err(error) => (refusal_of(crate::dispatch::error_code(error)), None),
    }))
}

/// Answer `FindFiles` (task T493): `None` for any other request.
fn find_files(s: &DurableServer, user: &str, request: &Request) -> Option<Result<Answered, DurableConnError>> {
    let Request::FindFiles(ask) = request else { return None };
    let (files, more) = s.find_files(user, ask);
    Some(Ok((Response::Ok { cursor: files.len() as u64 }, Some(Follow::FilePage { files, more }))))
}

/// Answer `Library` (task T541): `None` for any other request. A storage failure is fatal.
fn library(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch as code;
    use crate::library::LibraryError;
    use crewcraft_proto::library::Ask;
    let Request::Library(ask) = request else { return None };
    let answered = match ask {
        Ask::Folder { room, at, after } => s
            .library_page(user, room, *at, after.as_ref())
            .map(|page| (Response::Ok { cursor: page.entries.len() as u64 }, Some(Follow::Shelf(page)))),
        Ask::Versions { room, entry } => s
            .document_versions(user, room, *entry)
            .map(|versions| (Response::Ok { cursor: versions.len() as u64 }, Some(Follow::DocumentVersions(versions)))),
        Ask::Change { room, change } => s.change_library(user, room, change, now_ms).map(|entry| (Response::Ok { cursor: u64::from(entry) }, None)),
        Ask::Find(ask) => s
            .find_documents(user, ask)
            .map(|(found, more)| (Response::Ok { cursor: found.len() as u64 }, Some(Follow::FoundDocuments { found, more }))),
        Ask::Take { room, file, name } => {
            s.take_file(user, room, file, name, now_ms).map(|file| (Response::Ok { cursor: 0 }, Some(Follow::Id(file))))
        }
        Ask::Share(ask) => share(s, people, user, ask, now_ms),
    };
    let code = match answered {
        Ok(answered) => return Some(Ok(answered)),
        Err(LibraryError::Durable(error)) => return Some(Err(DurableConnError::Storage(error))),
        Err(LibraryError::NoSuchRoom) => code::E_NO_SUCH_ROOM,
        Err(LibraryError::NotAllowed) => code::E_NOT_ALLOWED,
        Err(LibraryError::NoSuchEntry | LibraryError::NoSuchFile) => code::E_NO_SUCH_FILE,
        Err(LibraryError::BadName) => code::E_BAD_NAME,
        Err(LibraryError::NameTaken) => code::E_NAME_TAKEN,
        Err(LibraryError::TooDeep) => code::E_TOO_DEEP,
        Err(LibraryError::Full) => code::E_LIBRARY_FULL,
        Err(LibraryError::Changed) => code::E_CONFLICT,
        Err(LibraryError::OverQuota) => code::E_OVER_QUOTA,
        Err(LibraryError::RateLimited) => code::E_RATE_LIMITED,
        Err(LibraryError::NoStorage) => code::E_NO_STORAGE,
    };
    Some(Ok((refusal_of(code), None)))
}

/// What becomes of a link to a document (task T544).
fn share(
    s: &mut DurableServer,
    people: &dyn People,
    user: &str,
    ask: &crewcraft_proto::library_shares::Ask,
    now_ms: u64,
) -> Result<Answered, crate::library::LibraryError> {
    use crewcraft_proto::library_shares::Ask;
    let done = |cursor| Response::Ok { cursor };
    match ask {
        Ask::Make { room, entry, may_save, days } => {
            s.make_share(user, room, *entry, *may_save, *days, now_ms).map(|share| (done(0), Some(Follow::Id(share))))
        }
        Ask::List { room, entry } => {
            s.shares_of(people, user, room, *entry, now_ms).map(|links| (done(links.len() as u64), Some(Follow::DocumentLinks(links))))
        }
        Ask::End { room, share } => s.end_share(user, room, share, now_ms).map(|()| (done(0), None)),
        Ask::Open { share } => s.open_share(people, user, share, now_ms).map(|shared| (done(0), Some(Follow::SharedDocument(shared)))),
        Ask::Save { share, seen, file } => s.save_share(people, user, share, *seen, file, now_ms).map(|version| (done(u64::from(version)), None)),
    }
}

/// Answer a `Download` of a document that somebody opened a link to (task T544): `None` for any other request.
fn shared_download(s: &DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    let Request::Download { file, offset, length } = request else { return None };
    s.download_shared(people, user, file, *offset, *length as usize, now_ms).map(downloaded)
}

fn downloaded(answer: Result<Vec<u8>, crate::durable::DownloadError>) -> Result<Answered, DurableConnError> {
    use crate::durable::DownloadError;
    Ok(match answer {
        Ok(data) => (Response::Ok { cursor: data.len() as u64 }, Some(Follow::Bytes(data))),
        Err(DownloadError::NotFound) => (refusal_of(crate::dispatch::E_NO_SUCH_FILE), None),
        Err(DownloadError::NoStorage) => (refusal_of(crate::dispatch::E_NO_STORAGE), None),
        Err(DownloadError::Storage) => (refusal_of(crate::dispatch::E_OTHER), None),
    })
}

/// Answer `ListMembers` and `ChangeMember` (task T319a) over a durable server: `None` for any other request. A storage
/// failure is fatal.
fn members(s: &mut DurableServer, people: &dyn People, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch as code;
    use crate::members::MemberError;
    let answered = match request {
        Request::ListMembers { room } => s.members_of(user, room).map(|members| {
            let posters = s.posters_of(room, &members);
            (Response::Ok { cursor: members.people.len() as u64 }, Some(Follow::Members { members, posters }))
        }),
        Request::ChangeMember { room, person, change, seen } => {
            let asked = crate::members::Asked { room, person, change: *change, seen: *seen };
            s.change_member(user, &asked, people, now_ms).map(|cursor| (Response::Ok { cursor }, None))
        }
        _ => return None,
    };
    let refused = |code: u16| Ok((refusal_of(code), None));
    Some(match answered {
        Ok(answered) => Ok(answered),
        Err(MemberError::NoSuchRoom) => refused(code::E_NO_SUCH_ROOM),
        Err(MemberError::Fixed) => refused(code::E_FIXED_ROOM),
        Err(MemberError::NotAllowed) => refused(code::E_NOT_ALLOWED),
        Err(MemberError::NoSuchPerson) => refused(code::E_NO_SUCH_PERSON),
        Err(MemberError::Changed) => refused(code::E_CONFLICT),
        Err(MemberError::LastOwner) => refused(code::E_LAST_OWNER),
        Err(MemberError::Full) => refused(code::E_ROOM_FULL),
        Err(MemberError::RateLimited) => refused(code::E_RATE_LIMITED),
        Err(MemberError::Durable(DurableError::Server(error))) => refused(code::error_code(error)),
        Err(MemberError::Durable(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Answer `DescribeRoom` (task T319c) over a durable server: `None` for any other request. A storage failure is fatal.
fn describe(s: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch as code;
    use crate::room_details::DescribeError;
    let Request::DescribeRoom { room, what, text } = request else { return None };
    let refused = |code: u16| Ok((refusal_of(code), None));
    Some(match s.describe_room(user, room, *what, text, now_ms) {
        Ok(cursor) => Ok((Response::Ok { cursor }, None)),
        Err(DescribeError::NoSuchRoom) => refused(code::E_NO_SUCH_ROOM),
        Err(DescribeError::Fixed) => refused(code::E_FIXED_ROOM),
        Err(DescribeError::NotAllowed) => refused(code::E_NOT_ALLOWED),
        Err(DescribeError::BadText) => refused(code::E_BAD_NAME),
        Err(DescribeError::NameTaken) => refused(code::E_NAME_TAKEN),
        Err(DescribeError::InCall) => refused(code::E_CONFLICT),
        Err(DescribeError::RateLimited) => refused(code::E_RATE_LIMITED),
        Err(DescribeError::Durable(DurableError::Server(error))) => refused(code::error_code(error)),
        Err(DescribeError::Durable(error)) => Err(DurableConnError::Storage(error)),
    })
}

/// Whether `request` is one of the meeting requests, which need `FEATURE_MEETINGS` (task T370a).
fn is_meeting(request: &Request) -> bool {
    matches!(
        request,
        Request::MeetingSave { .. }
            | Request::MeetingCancel { .. }
            | Request::MeetingList { .. }
            | Request::MeetingJoin { .. }
            | Request::Attendance { .. }
            | Request::MeetingNotes(_)
            | Request::MeetingRoles { .. }
            | Request::MeetingSeries(_)
            | Request::MeetingAnswers(_)
            | Request::FreeTimes(_)
    )
}

fn guest_meetings_enabled(features: u32) -> bool {
    use crewcraft_proto::request::{FEATURE_GUEST_MEETINGS, FEATURE_MEETINGS};
    let required = FEATURE_MEETINGS | FEATURE_GUEST_MEETINGS;
    features & required == required
}

fn is_guest_meeting(request: &Request) -> bool {
    matches!(
        request,
        Request::GuestMeetingSave { .. }
            | Request::GuestLinkClose { .. }
            | Request::GuestLobbyList { .. }
            | Request::GuestLobbyDecide { .. }
            | Request::GuestLinkPlace { .. }
    )
}

/// Answer a meeting request over a durable server (task T370a): `None` for any other request. A saved meeting is
/// answered with its id and followed by a meetings frame holding it; a cancel with the new version; a list with the
/// count and a meetings frame; a join as `CallStart` is (the call's id, and with `media_device` the media frame). A
/// refusal is an `Error` (`dispatch::meeting_error_code`); a storage failure is fatal.
fn meetings(
    server: &mut DurableServer,
    user: &str,
    request: &Request,
    now_ms: u64,
    media_device: Option<u64>,
    guests_on: bool,
) -> Option<Result<Answered, DurableConnError>> {
    use crate::meetings::{Draft, MeetingError};
    use crewcraft_proto::answers::{AnswerAct, Answered as Told};
    use crewcraft_proto::meeting::MeetingPage;
    use crewcraft_proto::meeting_notes::NotesAsk;
    use crewcraft_proto::series::SeriesAct;
    let existing = match request {
        Request::MeetingSave { meeting, .. }
        | Request::MeetingCancel { meeting, .. }
        | Request::MeetingJoin { meeting }
        | Request::Attendance { meeting }
        | Request::MeetingRoles { meeting, .. } => *meeting,
        Request::MeetingNotes(ask) => ask.meeting(),
        _ => 0,
    };
    if !guests_on && existing != 0 && server.guest_meeting_for(user, existing) {
        return Some(Ok((refusal_of(crate::dispatch::E_NO_SUCH_MEETING), None)));
    }
    let answer = match request {
        Request::MeetingSave { room, meeting, version, start_ms, duration, title, agenda } => {
            let draft = Draft { title, start_ms: *start_ms, duration: *duration, agenda };
            let saved = if *meeting == 0 {
                server.schedule_meeting(room, user, &draft, now_ms)
            } else {
                server.edit_meeting(room, user, *meeting, *version, &draft, now_ms).map(|_| *meeting)
            };
            saved.map(|id| {
                let page = MeetingPage { meetings: server.meeting_for(user, id).into_iter().collect(), more: false };
                (Response::Ok { cursor: id }, Some(Follow::Meetings(page)))
            })
        }
        Request::MeetingCancel { room, meeting, version } => {
            server.cancel_meeting(room, user, *meeting, *version, now_ms).map(|version| (Response::Ok { cursor: version }, None))
        }
        Request::MeetingList { from_ms, to_ms } => server
            .meetings_between_with_guests(user, *from_ms, *to_ms, guests_on)
            .map(|page| (Response::Ok { cursor: page.meetings.len() as u64 }, Some(Follow::Meetings(page)))),
        Request::Attendance { meeting } => server
            .attendance(user, *meeting, now_ms)
            .map(|attendance| (Response::Ok { cursor: attendance.people.len() as u64 }, Some(Follow::Attendance(attendance)))),
        Request::MeetingNotes(NotesAsk::Read { meeting, known }) => server.meeting_notes(user, *meeting).map(|notes| {
            let follow = notes.filter(|notes| notes.version != *known).cloned().map(Follow::Notes);
            (Response::Ok { cursor: notes.map_or(0, |notes| notes.version) }, follow)
        }),
        Request::MeetingNotes(NotesAsk::Save { meeting, version, text }) => {
            server.save_meeting_notes(user, *meeting, *version, text, now_ms).map(|version| (Response::Ok { cursor: version }, None))
        }
        Request::MeetingRoles { meeting, act } => server
            .change_meeting_roles(user, *meeting, act, now_ms)
            .and_then(|()| server.meeting_roles(user, *meeting))
            .map(|roles| (Response::Ok { cursor: *meeting }, Some(Follow::MeetingRoles(roles)))),
        Request::MeetingSeries(act) => match act {
            SeriesAct::Make { room, every, about, starts } => server.schedule_series(room, user, (*every, about), starts, now_ms),
            SeriesAct::Between { from_ms, to_ms } => server.series_between(user, *from_ms, *to_ms),
            SeriesAct::From { meeting } => server.series_from(user, *meeting),
            SeriesAct::Change { about, meetings } => server.change_series(user, about, meetings, now_ms),
            SeriesAct::Cancel { meetings } => server.cancel_series(user, meetings, now_ms).map(|()| Vec::new()),
            SeriesAct::Plan { every, about, meetings, cancelled, starts } => {
                server.plan_series(user, (*every, about), meetings, cancelled, starts, now_ms)
            }
        }
        .map(|meetings| (Response::Ok { cursor: meetings.len() as u64 }, Some(Follow::Series(meetings)))),
        Request::MeetingAnswers(act) => match act {
            AnswerAct::Give { meetings, answer } => server.give_answer(user, meetings, *answer, now_ms).map(Told::Tallies),
            AnswerAct::Between { from_ms, to_ms } => server.answers_between(user, *from_ms, *to_ms).map(Told::Tallies),
            AnswerAct::Of { meeting } => server.answers_of(user, *meeting),
            AnswerAct::Propose { meeting, start_ms } => server.propose_time(user, *meeting, *start_ms, now_ms),
            AnswerAct::Proposed { meeting } => server.proposed_for(user, *meeting, now_ms),
            AnswerAct::ProposedBetween { from_ms, to_ms } => server.proposed_between(user, *from_ms, *to_ms, now_ms),
        }
        .map(|told| {
            let count = match &told {
                Told::Tallies(tallies) => tallies.len(),
                Told::People { people, .. } => people.len(),
                Told::Proposals { all, .. } => all.len(),
            };
            (Response::Ok { cursor: count as u64 }, Some(Follow::Answers(told)))
        }),
        Request::FreeTimes(ask) => {
            server.free_times(user, ask, now_ms).map(|all| (Response::Ok { cursor: all.people.len() as u64 }, Some(Follow::FreeTimes(all))))
        }
        Request::MeetingJoin { meeting } => server.join_meeting(user, *meeting, now_ms).map(|(room, call)| {
            let follow = media_device.and_then(|device| media_follow(server, &room, user, call, device, now_ms));
            (Response::Ok { cursor: call }, follow)
        }),
        _ => return None,
    };
    Some(match answer {
        Ok(answered) => Ok(answered),
        Err(MeetingError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
        Err(MeetingError::Durable(error)) => Err(DurableConnError::Storage(error)),
        Err(error) => Ok((refusal_of(crate::dispatch::meeting_error_code(error)), None)),
    })
}

fn guest_meetings(server: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::dispatch::{E_BAD_TEXT, E_CONFLICT, E_GUEST_LINK_CLOSED, E_NO_SUCH_GUEST, E_NOT_ALLOWED, E_RATE_LIMITED};
    let reply = match request {
        Request::GuestMeetingSave { change } => server.guest_meeting_save(user, change, now_ms),
        Request::GuestLinkClose { meeting, revision } => server.guest_link_close(user, *meeting, *revision, now_ms).map(GuestReply::Lobby),
        Request::GuestLobbyList { meeting } => server.guest_lobby(user, *meeting, now_ms).map(GuestReply::Lobby),
        Request::GuestLinkPlace { meeting } => server.guest_link_place(user, *meeting, now_ms).map(GuestReply::Place),
        Request::GuestLobbyDecide { meeting, guest, revision, decision } => {
            server.guest_lobby_decide(user, *meeting, *guest, *revision, *decision, now_ms).map(GuestReply::Lobby)
        }
        _ => return None,
    };
    Some(match reply {
        Ok(reply) => {
            let cursor = match &reply {
                GuestReply::Created { lobby, .. } => lobby.meeting,
                GuestReply::Lobby(lobby) => lobby.revision,
                GuestReply::Place(place) => place.meeting,
            };
            Ok((Response::Ok { cursor }, Some(Follow::Guest(reply))))
        }
        Err(error) => {
            let code = match error {
                GuestError::NoSuchGuest => E_NO_SUCH_GUEST,
                GuestError::LinkClosed => E_GUEST_LINK_CLOSED,
                GuestError::NotAllowed | GuestError::MediaUnavailable => E_NOT_ALLOWED,
                GuestError::BadText => E_BAD_TEXT,
                GuestError::Conflict => E_CONFLICT,
                GuestError::RateLimited | GuestError::Full => E_RATE_LIMITED,
                GuestError::Durable(error) => return Some(Err(DurableConnError::Storage(error))),
            };
            Ok((refusal_of(code), None))
        }
    })
}

/// The media credential frame for `device` of `user`, just admitted to `call` of `room` (task T360b2). None when
/// issuing failed (`CallError::MediaUnusable`): the person is in the call, without media. A server announces
/// `FEATURE_MEDIA` only with a media server set, so a client that agreed to it and gets no frame knows issuing failed.
fn media_follow(server: &DurableServer, room: &str, user: &str, call: u64, device: u64, now_ms: u64) -> Option<Follow> {
    let credential = server.media_credential(room, user, call, device, now_ms).ok().flatten()?;
    let address = server.media_address()?.to_owned();
    Some(Follow::Media { address, credential })
}

/// The open call of `room` for `user`: its `CallState`, the guests in it, the participants' call keys, and the sender keys sealed to
/// `user` (tasks T360a1, T360d2).
fn call_state(server: &DurableServer, room: &str, user: &str, guests_on: bool) -> Vec<Push> {
    let Some(call) = server.open_call(room).filter(|call| guests_on || !server.is_guest_call(call.id)) else { return Vec::new() };
    let mut pushes = vec![Push::CallState {
        room: room.to_owned(),
        cursor: 0,
        call: call.id,
        video: call.video,
        started_by: call.started_by.clone(),
        started_ms: call.started_ms,
        participants: call.present.keys().take(crewcraft_proto::push::MAX_PARTICIPANTS).cloned().collect(),
    }];
    if let Some(guests) = server.guests_in(call) {
        pushes.push(Push::CallGuests { room: room.to_owned(), cursor: 0, call: call.id, guests });
    }
    if let Some((number, by)) = call.acts.rings(user) {
        pushes.push(Push::CallRung { room: room.to_owned(), cursor: 0, call: call.id, number, by: by.to_owned() });
    }
    if !call.keys.is_empty() {
        let keys = call.keys.iter().take(crewcraft_proto::push::MAX_PARTICIPANTS).map(|(person, key)| (person.clone(), *key)).collect();
        pushes.push(Push::CallKeys { room: room.to_owned(), cursor: 0, call: call.id, keys });
    }
    for ((to, from, kid), sealed) in &call.sealed {
        if to == user {
            pushes.push(Push::CallSealed { room: room.to_owned(), cursor: 0, call: call.id, from: from.clone(), kid: *kid, sealed: sealed.clone() });
        }
    }
    pushes
}

/// Answer a post that is marked important or urgent as that post is answered (task T441): `None` for any other request.
fn marked(server: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    let Request::Marked { importance, post } = request else { return None };
    let answer = server.marked(*importance, user, now_ms, |server| match upload(server, user, post, now_ms) {
        Some(answer) => answer,
        None => handle_backend(&mut Backend::Durable(server), user, post, now_ms).map(|response| (response, None)).map_err(DurableConnError::Storage),
    });
    Some(answer.unwrap_or_else(|| Ok((refusal_of(crate::dispatch::E_TOO_MANY_URGENT), None))))
}

/// Answer an upload request over a durable server (task T330b): `None` for any other request. A refusal is an `Error`
/// with `dispatch::upload_error_code`; a storage failure (the journal, or a poisoned server) is fatal.
fn upload(server: &mut DurableServer, user: &str, request: &Request, now_ms: u64) -> Option<Result<Answered, DurableConnError>> {
    use crate::durable::UploadError;
    let answer = match request {
        Request::UploadBegin { room, name, size, sha256 } => {
            server.begin_upload(user, room, name, *size, *sha256, now_ms).map(|id| (0, Some(Follow::Id(id))))
        }
        Request::UploadChunk { upload, offset, bytes } => server.upload_chunk(user, upload, *offset, bytes, now_ms).map(|received| (received, None)),
        Request::UploadFinish { upload } => server.finish_upload(user, upload, now_ms).map(|file| (0, Some(Follow::Id(file)))),
        Request::PostFiles { room, text, files } => {
            return Some(match server.post_files(room, user, text, files, now_ms) {
                Ok(cursor) => Ok((Response::Ok { cursor }, None)),
                Err(crate::durable::AttachError::BadAttachment) => Ok((refusal_of(crate::dispatch::E_BAD_ATTACHMENT), None)),
                Err(crate::durable::AttachError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
                Err(crate::durable::AttachError::Durable(error)) => Err(DurableConnError::Storage(error)),
            });
        }
        Request::Quote { room, quoted, text, files } => {
            use crate::quote::QuoteError;
            return Some(match server.quote(room, user, *quoted, text, files, now_ms) {
                Ok(cursor) => Ok((Response::Ok { cursor }, None)),
                Err(QuoteError::NoSuchMessage) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_MESSAGE), None)),
                Err(QuoteError::BadAttachment) => Ok((refusal_of(crate::dispatch::E_BAD_ATTACHMENT), None)),
                Err(QuoteError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
                Err(QuoteError::Durable(error)) => Err(DurableConnError::Storage(error)),
            });
        }
        Request::Forward { from, cursor, to } => {
            use crate::forward::ForwardError;
            return Some(match server.forward(from, *cursor, to, user, now_ms) {
                Ok(cursor) => Ok((Response::Ok { cursor }, None)),
                Err(ForwardError::NoSuchMessage) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_MESSAGE), None)),
                Err(ForwardError::OverQuota) => Ok((refusal_of(crate::dispatch::E_OVER_QUOTA), None)),
                Err(ForwardError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
                Err(ForwardError::Durable(error)) => Err(DurableConnError::Storage(error)),
            });
        }
        Request::Reply { room, parent, text } => {
            return Some(match server.reply(room, user, *parent, text, now_ms) {
                Ok(cursor) => Ok((Response::Ok { cursor }, None)),
                Err(crate::durable::ReplyError::NoParent) => Ok((refusal_of(crate::dispatch::E_NO_SUCH_MESSAGE), None)),
                Err(crate::durable::ReplyError::Durable(DurableError::Server(error))) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
                Err(crate::durable::ReplyError::Durable(error)) => Err(DurableConnError::Storage(error)),
            });
        }
        Request::StorageUse => {
            let used = server.storage_used(user);
            let frame = crewcraft_proto::request::storage_frame(used, server.quota());
            return Some(Ok((Response::Ok { cursor: used }, Some(Follow::Id(frame)))));
        }
        Request::ListFiles => {
            let files = server.listed_files(user);
            return Some(Ok((Response::Ok { cursor: files.len() as u64 }, Some(Follow::Files(files)))));
        }
        Request::SaveMessage { room, target, on } => {
            return Some(match server.save_message(room, user, *target, *on) {
                Ok(()) => Ok((Response::Ok { cursor: 0 }, None)),
                Err(DurableError::Server(error)) => Ok((refusal_of(crate::dispatch::error_code(error)), None)),
                Err(error) => Err(DurableConnError::Storage(error)),
            });
        }
        Request::ListSaved { after_room, after_cursor } => {
            let page = server.saved(user, after_room, *after_cursor);
            return Some(Ok((Response::Ok { cursor: page.messages.len() as u64 }, Some(Follow::Saved(page)))));
        }
        Request::Download { file, offset, length } => {
            return Some(downloaded(server.download(user, file, *offset, *length as usize)));
        }
        _ => return None,
    };
    Some(match answer {
        Ok((cursor, follow)) => Ok((Response::Ok { cursor }, follow)),
        Err(UploadError::Durable(error)) => Err(DurableConnError::Storage(error)),
        Err(error) => Ok((Response::Error { code: crate::dispatch::upload_error_code(error), detail: String::new() }, None)),
    })
}

/// What follows a request's answer, when anything does: an id frame (an upload's id or a file's, task T330b) or a
/// bytes frame (a download, task T330d).
enum Follow {
    Activity(crewcraft_proto::activity::ActivitySnapshot),
    /// Already bounded, encoded follow pages captured at one room head (T345).
    Current(Vec<u8>),
    Id([u8; 16]),
    Bytes(Vec<u8>),
    /// The files frame answering `ListFiles` (task T331a).
    Files(Vec<crewcraft_proto::request::ListedFile>),
    Saved(crewcraft_proto::request::SavedPage),
    /// The media frame after a started or joined call (task T360b2).
    Media {
        address: String,
        credential: Vec<u8>,
    },
    /// The continued frame: the room an archive continues in (task T352).
    Continued(String),
    /// The posted frame: whether a service's message was there already (task T620f).
    ServicePosted(bool),
    /// The linked room frame answering `ServiceRoom` (task T494).
    Linked(crewcraft_proto::linked_room::LinkedRoom),
    /// The rooms page answering `ServiceRooms` (task T551).
    OwnRooms(crewcraft_proto::service_rooms::RoomsPage),
    /// The read page answering `ServiceRead` (task T622a).
    Read(crewcraft_proto::service_read::ReadPage),
    /// The people frame answering `FindPeople` and the room frame answering `CreateRoom` (task T317).
    People(crewcraft_proto::new_room::FoundPeople),
    Room(String),
    /// The members frame answering `ListMembers` (task T319a).
    Members {
        members: crewcraft_proto::members::Members,
        /// Whom of them the room lets post though only admins may (task T540).
        posters: Vec<String>,
    },
    /// The versions frame answering `ListVersions` (task T479).
    Versions(crate::versions::VersionsPage),
    /// The groups frame answering `ListGroups` (task T520).
    Groups(Vec<crewcraft_proto::people_groups::Group>),
    /// The presence frame answering `Here` (task T481).
    Presence(crewcraft_proto::presence::Presence),
    /// The frame answering `Polls` (task T488).
    Polls(crewcraft_proto::polls::Answer),
    /// The frame answering `Waiting` (task T487).
    Waiting(Vec<crewcraft_proto::later::Waiting>),
    /// The frames answering `Suggestions` and `ServiceSuggestions` (task T553).
    Suggestions(Vec<crewcraft_proto::suggestions::Suggested>),
    Fates(Vec<crewcraft_proto::suggestions::Told>),
    /// The frame answering `Reports` (task T486).
    Reports(crewcraft_proto::reports::Reports),
    /// The frame answering `Receipts` (task T485).
    Receipts(crewcraft_proto::receipts::Receipts),
    /// The frame answering `CallAct` (task T510).
    CallNow(crewcraft_proto::call_acts::CallNow),
    /// The frame answering `Writing` (task T483).
    Writing(Vec<String>),
    /// The frame answering `LookInto` (task T495).
    Looked {
        page: crewcraft_proto::look_into::Page,
        more: bool,
    },
    /// The found frame answering `Library` (task T546).
    FoundDocuments {
        found: Vec<crewcraft_proto::library::FoundDocument>,
        more: bool,
    },
    /// The page and versions frames answering `Library` (task T541).
    Shelf(crewcraft_proto::library::Page),
    DocumentVersions(Vec<crewcraft_proto::library::Version>),
    /// The links and shared frames answering `Library` with an `Ask::Share` (task T544).
    DocumentLinks(Vec<crewcraft_proto::library_shares::Link>),
    SharedDocument(crewcraft_proto::library_shares::Shared),
    /// The page frame answering `FindFiles` (task T493).
    FilePage {
        files: Vec<crewcraft_proto::file_pages::PagedFile>,
        more: bool,
    },
    /// The found frame answering `Find` (task T492).
    Found {
        found: Vec<crewcraft_proto::find::Found>,
        more: bool,
    },
    /// The calls frame answering `ListCalls` (task T480).
    Calls {
        calls: Vec<crewcraft_proto::call_history::PastCall>,
        more: bool,
    },
    /// The meetings frame after a saved meeting or a list (task T370a).
    Meetings(crewcraft_proto::meeting::MeetingPage),
    /// The frame after `WorkHours` (task T559).
    WorkHours(crewcraft_proto::work_hours::AllHours),
    /// The frame after `Directory` (task T560).
    Directory(crewcraft_proto::directory::DirectoryAnswer),
    /// The frame after `Picture` (task T561).
    Picture(crewcraft_proto::pictures::PictureAnswer),
    /// The server's stickers (task T641).
    Stickers(Vec<crewcraft_proto::stickers::Sticker>),
    /// The places to meet, or which meetings have one (task T648).
    Venues(crewcraft_proto::venues::VenueAnswer),
    /// The tabs of a room (task T645).
    Tabs(crewcraft_proto::tabs::Tabs),
    /// The notes frame after `MeetingNotes` (task T558).
    Notes(crewcraft_proto::meeting_notes::Notes),
    /// The meeting roles frame answering `MeetingRoles` (task T566).
    MeetingRoles(crewcraft_proto::call_roles::MeetingRoles),
    /// The series frame answering `MeetingSeries` (task T569).
    Series(Vec<crewcraft_proto::series::Occurrence>),
    /// The free times frame answering `FreeTimes` (task T571).
    FreeTimes(crewcraft_proto::free_times::Everybody),
    /// The answers frame answering `MeetingAnswers` (task T570).
    Answers(crewcraft_proto::answers::Answered),
    /// The attendance frame answering `Attendance` (task T557).
    Attendance(crewcraft_proto::attendance::Attendance),
    Guest(GuestReply),
    /// An offer for the media server: the caller relays it and answers (task T360b6).
    Relay {
        call: u64,
        credential: Vec<u8>,
        offer: String,
    },
}

/// A request's answer, and what follows it.
type Answered = (Response, Option<Follow>);

fn refusal_of(code: u16) -> Response {
    Response::Error { code, detail: String::new() }
}
