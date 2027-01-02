//! A service account's commands: `crewcraft service enroll` (task T620d), `crewcraft service check` (task T620e),
//! `crewcraft service post` (task T620f), `crewcraft service notify` (task T621), and `crewcraft service read` and
//! `crewcraft service reply` (task T622b), and `crewcraft service room` (task T494). All but `enroll` also get the device's next certificate when the one it has is
//! in the last third of its life (task T620h, `keep_certificate`).
//! A service is another program's identity on a CrewCraft server; the server's owner makes it and hands over a
//! one-time invitation (`crewcraft-server service`).
//!
//! Owns: reading the invitation link out of the file the server wrote, the order of the steps (below), opening the
//! service's connection from its store folder (`connect`), and the sentence the operator reads when one fails. Called
//! by `main`. Calls `server_endpoint` (the server's root, pinned by the link's fingerprint), `device` (the key and
//! the enrollment), `device_store` (the record) and `service_link` (the connection).
//!
//! The store is a NEW folder that holds one plain record, `service.device`: the server's address, name and root, the
//! device certificate and its issuer, and the private key, protected by file permissions (owner-only on Unix). A
//! service host has no person to unlock a key store.
//!
//! Order: the folder must not exist; the server's root is fetched and pinned; the key is made; the folder is made
//! (so a place that cannot be written fails before the one-time invitation is used); the device enrolls; the record
//! is saved. If enrollment fails the folder is removed again, so the command can be repeated as typed.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft_enroll::InvitationLink;
use crewcraft_enroll::place_link::PlaceLink;
use crewcraft_proto::linked_room::LinkedRoom;
use crewcraft_proto::look_into::{Ask, Page, SomeMessage, SomeRoom};
use crewcraft_proto::service_post::FileOf;
use crewcraft_proto::service_read::ReadPage;
use crewcraft_proto::service_rooms::OwnRoom;
use crewcraft_proto::suggestions::{Suggest, Told};
use sha2::{Digest, Sha256};
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::connect::Transport;
use crate::device::{DeviceError, NewDevice, StoredDevice};
use crate::device_store::{DeviceStore, StoreError};
use crate::enroll_client::{EnrollmentError, ExchangeProblem};
use crate::lab_client::LabError;
use crate::mail_text::Attached;
use crate::renewal::SavedCertificate;
use crate::server_endpoint::ServerEndpoint;
use crate::service_link::{Attach, LinkError, ServiceLink};
use crate::worker::CertificateKeeper;

/// The one record's name in a service's store folder.
pub const PROFILE: &str = "service";
/// The most bytes read from an invitation file.
pub const MAX_INVITATION_BYTES: u64 = 8 * 1024;
/// The most bytes of text `read_text` takes: what one message holds and its line end, so a longer text is refused and
/// never cut.
const MAX_TEXT_BYTES: u64 = crewcraft_proto::message::MAX_BODY as u64 + 2;
const LINK_PREFIX: &str = "crewcraft://";
/// `crewcraft_bootstrap::ERR_BAD_REQUEST`: the server refused the device name or the certificate request.
const ERR_BAD_REQUEST: u16 = 1;
/// The server's refusal codes a post can get (`crewcraft_server_core::dispatch`): no such room, or the service is not
/// in it; too many posts in a short time; the room takes no posts; the text is empty or too long; the key was used
/// for another text; the key is not 1 to 64 printable characters without a space. And a notice: nobody with that
/// address has an account; a room cannot have that name; the service has no more rooms to make for that person. And a
/// reply: no such message, or not one the service may read. And a read: the position is past the room's last change.
pub(crate) const E_NO_SUCH_ROOM: u16 = 1;
pub(crate) const E_RATE_LIMITED: u16 = 2;
pub(crate) const E_NOT_ALLOWED: u16 = 3;
pub(crate) const E_BAD_TEXT: u16 = 4;
const E_NO_SUCH_MESSAGE: u16 = 5;
/// And a file of a post (task T635): its name or its size is not one a file can have; the server keeps no files; the
/// service's files take all the space they may.
pub(crate) const E_BAD_FILE: u16 = 6;
pub(crate) const E_NO_STORAGE: u16 = 7;
pub(crate) const E_OVER_QUOTA: u16 = 12;
pub(crate) const E_CONFLICT: u16 = 13;
const E_PAST_END: u16 = 17;
const E_BAD_KEY: u16 = 26;
const E_NO_SUCH_PERSON: u16 = 20;
const E_BAD_NAME: u16 = 21;
const E_TOO_MANY_ROOMS: u16 = 22;
/// And a record's room: it has no space for the people named.
const E_ROOM_FULL: u16 = 25;
/// And a suggestion: that person has as many as can wait.
const E_TOO_MANY_WAITING: u16 = 29;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceError {
    /// The invitation could not be read.
    Read(io::ErrorKind),
    /// The invitation has no `crewcraft://` line, or more than `MAX_INVITATION_BYTES`.
    NoLink,
    /// There is no link to a room of that name (`link`).
    NoPlace,
    /// The `crewcraft://` line is not an invitation link.
    BadLink,
    /// The store folder exists already. Nothing was sent.
    StoreExists,
    /// The store folder could not be made. Nothing was sent.
    Store(StoreError),
    /// The server's root could not be fetched and pinned. The invitation was not used.
    Server(LabError),
    /// The enrollment failed; see `Display` for what that means for the invitation.
    Enroll(DeviceError),
    /// The device is enrolled on the server, but its record could not be written, so the key is lost.
    NotSaved(StoreError),
    /// There is no folder at the store's path.
    NoStore,
    /// The store folder's device record could not be read.
    Record(StoreError),
    /// The record's key and certificate cannot be used.
    Device(DeviceError),
    /// No connection to the server.
    Connect(LabError),
    /// The server did not answer the service's connection as expected.
    Link(LinkError),
    /// The text to post could not be read, or is not UTF-8.
    ReadText(io::ErrorKind),
    /// The text to post is longer than one message holds.
    TextTooLong,
    /// The file to attach that was named here in the list, from 1, could not be read. Nothing was posted.
    ReadFile(usize, io::ErrorKind),
    /// The server refused to show the room, with its code.
    NotRead(u16),
    /// The server refused to show a room the service need not be in, or their list, with its code (task T554).
    NotLooked(u16),
    /// The server refused a record's room, with its code. Nothing changed.
    NoRoom(u16),
    /// The answer to a record's room was lost, so it may or may not be made: ask again.
    RoomUnknown(LinkError),
    /// The server refused the post, with its code. Nothing was posted.
    NotPosted(u16),
    /// The server refused a suggestion, or taking one back, with its code (task T553). Nothing changed.
    NotSuggested(u16),
    /// The post's answer was lost, so it may or may not be in the room: post again with the same key and text.
    PostUnknown(LinkError),
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(kind) => write!(f, "the invitation could not be read ({kind})"),
            Self::NoPlace => f.write_str("that is no room's short name or no message's number"),
            Self::NoLink => f.write_str("the invitation has no crewcraft:// link in it"),
            Self::BadLink => f.write_str("the crewcraft:// link in the invitation is not an invitation link"),
            Self::StoreExists => f.write_str("the store folder exists already; name a new folder (nothing was sent to the server)"),
            Self::Store(error) => write!(f, "the store folder could not be made ({error:?}); nothing was sent to the server"),
            Self::Server(error) => {
                write!(f, "the server could not be reached and checked against the invitation ({error:?}); the invitation was not used")
            }
            Self::Enroll(DeviceError::Bootstrap(error)) => {
                write!(f, "the enrollment connection could not be opened ({error:?}); the invitation was not used")
            }
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmRefused(ERR_BAD_REQUEST))) => {
                f.write_str("the server refused the device name; the invitation was not used, so try again with another name")
            }
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmRefused(code))) => {
                write!(f, "the server could not enroll this device now (code {code}); nothing is enrolled here")
            }
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmationUnknown(ExchangeProblem::Io(io::ErrorKind::UnexpectedEof)))) => f
                .write_str(
                    "the server closed the connection without an answer. It does that when the invitation is used, replaced by a newer one, expired \
                 or withdrawn, and when it was made for a person: a service enrolls only with an invitation from crewcraft-server service or \
                 service-code. If it is none of these, the answer was lost: ask the server's owner whether service-devices lists a new device, \
                 and to revoke it, before trying again",
                ),
            Self::Enroll(DeviceError::Enrollment(EnrollmentError::ConfirmationUnknown(problem))) => write!(
                f,
                "the server's answer was lost ({problem:?}), so the device may be enrolled without a record here: ask the server's owner whether \
                 service-devices lists a new device, and to revoke it, before trying again"
            ),
            Self::Enroll(error) => write!(f, "the enrollment failed ({error:?}); nothing is enrolled here"),
            Self::NotSaved(error) => write!(
                f,
                "the device is enrolled, but its record could not be saved ({error:?}), so its key is lost: ask the server's owner to revoke the \
                 new device and give out another invitation"
            ),
            Self::NoStore => f.write_str("there is no store folder at that path; crewcraft service enroll makes one"),
            Self::Record(error) => write!(f, "the device record in the store folder could not be read ({error:?})"),
            Self::Device(error) => write!(f, "the key and certificate in the device record cannot be used ({error:?})"),
            Self::Connect(error) => write!(f, "the server could not be reached ({error:?})"),
            Self::Link(LinkError::Closed) => f.write_str(
                "the server closed the connection without an answer: it does not admit this device. Its certificate has run out, the device \
                 was revoked, or the service was removed; ask the server's owner (crewcraft-server service-devices)",
            ),
            Self::Link(LinkError::Version) => f.write_str("the server speaks another version of the protocol; update this program"),
            Self::Link(LinkError::Refused(code)) => write!(f, "the server refused the request (code {code})"),
            Self::Link(LinkError::Unsendable) => {
                f.write_str("a person, the room name, the key or the text is empty or longer than the protocol allows; nothing was sent")
            }
            Self::ReadText(kind) => write!(f, "the text to post could not be read ({kind}); nothing was sent"),
            Self::TextTooLong => f.write_str("the text is too long for one message; nothing was sent"),
            Self::NotRead(E_NO_SUCH_ROOM) => f.write_str(
                "there is no such room, or the service is not in it (the server's owner puts it in one with crewcraft-server service-join)",
            ),
            Self::NotRead(E_NOT_ALLOWED) => f.write_str(
                "the service may not read this room: being in it is not enough. An owner of the room lets it, through the server's owner \
                 (crewcraft-server service-read)",
            ),
            Self::NotRead(E_PAST_END) => f.write_str(
                "the position is past the room's last change, so it is not from this room, or the server was restored from an older copy: \
                 read from 0 and compare with what you have",
            ),
            Self::NotRead(code) => write!(f, "the server refused to show the room (code {code})"),
            Self::NotLooked(E_NOT_ALLOWED) => {
                f.write_str("the service may not read rooms it is not in; the server's owner lets it with crewcraft-server service-look")
            }
            Self::NotLooked(E_NO_SUCH_ROOM) => f.write_str("there is no such room, or it is a direct message"),
            Self::NotLooked(code) => write!(f, "the server refused to show it (code {code})"),
            Self::NoRoom(E_RATE_LIMITED) => f.write_str("nothing changed: the service asked for too much in a short time; try again in a moment"),
            Self::NoRoom(E_NOT_ALLOWED) => f.write_str("nothing changed: the people in that record's room took the service out of it"),
            Self::NoRoom(E_NO_SUCH_PERSON) => {
                f.write_str("no room was made: nobody named has an account they can use on this server, so it would have no owner")
            }
            Self::NoRoom(E_BAD_NAME) => f.write_str("no room was made: a room cannot have that name"),
            Self::NoRoom(E_TOO_MANY_ROOMS) => f.write_str("no room was made: the service made as many in the last day as it may"),
            Self::NoRoom(E_ROOM_FULL) => f.write_str("nothing changed: the room has no space for everyone named"),
            Self::NoRoom(E_BAD_KEY) => f.write_str("nothing changed: a record is 1 to 64 printable characters, with no space"),
            Self::NoRoom(code) => write!(f, "nothing changed: the server refused (code {code})"),
            Self::RoomUnknown(error) => {
                write!(f, "the server's answer was lost ({error:?}), so the room may or may not be made: run the same command again")
            }
            Self::NotPosted(E_NO_SUCH_MESSAGE) => {
                f.write_str("nothing was posted: the message to reply to is deleted, or is not one the service may read")
            }
            Self::NotPosted(E_NO_SUCH_ROOM) => f.write_str(
                "nothing was posted: there is no such room, or the service is not in it (the server's owner puts it in one with \
                 crewcraft-server service-join)",
            ),
            Self::NotPosted(E_RATE_LIMITED) => f.write_str("nothing was posted: the service posted too much in a short time; try again in a moment"),
            Self::NotPosted(E_NOT_ALLOWED) => f.write_str(
                "nothing was posted: the room takes no posts from this service, or lets it only suggest messages (crewcraft-server service-post). \
                 For a notice: the person took the service out of that room. \
                 For a direct message: so did they, or people may not write to this service (crewcraft-server service-direct). \
                 For a reply: the service may not read the room",
            ),
            Self::NotPosted(E_NO_SUCH_PERSON) => {
                f.write_str("nothing was posted: nobody with that address has an account they can use on this server")
            }
            Self::NotPosted(E_BAD_NAME) => f.write_str("nothing was posted: a room cannot have that name"),
            Self::NotPosted(E_TOO_MANY_ROOMS) => {
                f.write_str("nothing was posted: the service has as many rooms for that person as it may make. Use a room name it has used before")
            }
            Self::NotPosted(E_BAD_TEXT) => f.write_str("nothing was posted: the text is empty or too long for one message"),
            Self::NotPosted(E_CONFLICT) => f.write_str(
                "nothing was posted: that key was already used for another message. A key names one message; use a new key for a \
                 new message",
            ),
            Self::NotPosted(E_BAD_FILE) => f.write_str(
                "nothing was posted: the server does not take one of the files. It must not be empty nor larger than 100 MB, and its name must \
                 not be longer than 255 bytes",
            ),
            Self::NotPosted(E_NO_STORAGE) => f.write_str("nothing was posted: the server could not store the files"),
            Self::NotPosted(E_OVER_QUOTA) => f.write_str("nothing was posted: the service's files take all the space one account may use"),
            Self::ReadFile(number, kind) => write!(f, "nothing was posted: file {number} of those named could not be read ({kind})"),
            Self::Link(LinkError::File(kind)) => write!(f, "nothing was posted: a file could not be read, or was changed while it was sent ({kind})"),
            Self::NotPosted(E_BAD_KEY) => f.write_str("nothing was posted: a key is 1 to 64 printable characters, with no space"),
            Self::NotPosted(code) => write!(f, "nothing was posted: the server refused (code {code})"),
            Self::NotSuggested(E_NOT_ALLOWED) => f.write_str(
                "nothing was suggested: the service and that person have no direct message. One of them writes to the other first \
                 (crewcraft service direct), and it ends when the person takes the service out",
            ),
            Self::NotSuggested(E_NO_SUCH_ROOM) => f.write_str("nothing was suggested: there is no such room, or the service is not in it"),
            Self::NotSuggested(E_NO_SUCH_PERSON) => f.write_str("nothing was suggested: that person cannot write in that room"),
            Self::NotSuggested(E_NO_SUCH_MESSAGE) => f.write_str(
                "nothing changed: there is no such message to answer, or not one the service may read; or no such suggestion waits any more",
            ),
            Self::NotSuggested(E_TOO_MANY_WAITING) => f.write_str("nothing was suggested: as many suggestions as can already wait for that person"),
            Self::NotSuggested(E_CONFLICT) => {
                f.write_str("nothing was suggested: that key was already used for another suggestion. A key names one; use a new key for a new one")
            }
            Self::NotSuggested(E_BAD_TEXT) => f.write_str("nothing was suggested: the text is empty or too long for one message"),
            Self::NotSuggested(E_BAD_KEY) => f.write_str("nothing was suggested: a key is 1 to 64 printable characters, with no space"),
            Self::NotSuggested(E_RATE_LIMITED) => {
                f.write_str("nothing was suggested: the service did too much in a short time; try again in a moment")
            }
            Self::NotSuggested(code) => write!(f, "nothing changed: the server refused (code {code})"),
            Self::PostUnknown(error) => write!(
                f,
                "the server's answer was lost ({error:?}), so the message may or may not be in the room: run the same command again, with the \
                 same key and text. It cannot post twice"
            ),
            Self::Link(error) => write!(f, "the server's answer could not be read ({error:?})"),
        }
    }
}

impl std::error::Error for ServiceError {}

/// What `enroll` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    /// The name in the certificate the server issued (`service:<name>`), control characters left out.
    pub subject: String,
    /// The record file in the store folder.
    pub record: PathBuf,
}

/// The invitation link in what the server's `service` command wrote: the first line that starts with `crewcraft://`.
pub fn read_invitation(source: &mut dyn Read) -> Result<InvitationLink, ServiceError> {
    let mut text = String::new();
    let read = source.take(MAX_INVITATION_BYTES + 1).read_to_string(&mut text).map_err(|error| ServiceError::Read(error.kind()))?;
    if read as u64 > MAX_INVITATION_BYTES {
        return Err(ServiceError::NoLink);
    }
    let line = text.lines().map(str::trim).find(|line| line.starts_with(LINK_PREFIX)).ok_or(ServiceError::NoLink)?;
    InvitationLink::parse(line).map_err(|_| ServiceError::BadLink)
}

/// Enroll this host as a device of the service the invitation `link` was made for, and save its record in the new
/// folder `store_dir`. `timeout` bounds fetching the server's root, and then the enrollment exchange.
pub fn enroll(link: &InvitationLink, store_dir: &Path, device_name: &str, timeout: Duration) -> Result<Enrolled, ServiceError> {
    if fs::symlink_metadata(store_dir).is_ok() {
        return Err(ServiceError::StoreExists);
    }
    let endpoint = ServerEndpoint::from_invitation(link, timeout).map_err(ServiceError::Server)?;
    let device = NewDevice::generate().map_err(ServiceError::Enroll)?;
    let store = DeviceStore::open(store_dir).map_err(ServiceError::Store)?;
    let device = match device.enroll_service(&endpoint, link.code(), timeout, device_name) {
        Ok(device) => device,
        Err(error) => {
            // Still empty: take it away, so the same command can be run again.
            let _ = fs::remove_dir(store_dir);
            return Err(ServiceError::Enroll(error));
        }
    };
    store.save(PROFILE, &device).map_err(ServiceError::NotSaved)?;
    let record = store.path(PROFILE).map_err(ServiceError::NotSaved)?;
    Ok(Enrolled { subject: subject_name(device.certificate()), record })
}

/// Open the connection of the service whose record `enroll` saved in `store_dir`. `timeout` bounds everything done
/// over it afterwards. The server answers only while it admits the device.
pub fn connect(store_dir: &Path, timeout: Duration) -> Result<ServiceLink<impl Read + Write + use<>>, ServiceError> {
    open(store_dir, timeout)
}

/// As `connect`, for a caller that goes on with the connection and sets its deadline anew (`service_news`).
pub(crate) fn open(store_dir: &Path, timeout: Duration) -> Result<ServiceLink<Transport>, ServiceError> {
    let device = load(store_dir)?;
    let identity = device.identity().map_err(ServiceError::Device)?;
    let mut transport = device.endpoint().connect(identity).map_err(ServiceError::Connect)?.transport;
    transport.get_mut().set_deadline(Instant::now() + timeout);
    ServiceLink::open(transport).map_err(ServiceError::Link)
}

/// Ask the server whether it still admits this host as its service: connect, and wait for an answer to a ping.
/// Returns the name in the device's certificate (`service:<name>`).
pub fn check(store_dir: &Path, timeout: Duration) -> Result<String, ServiceError> {
    check_keeping(store_dir, timeout).map(|(subject, _)| subject)
}

/// As `check`, and then `keep_certificate`: the name, and what became of the certificate.
pub fn check_keeping(store_dir: &Path, timeout: Duration) -> Result<(String, Certificate), ServiceError> {
    let subject = subject_name(load(store_dir)?.certificate());
    let mut link = connect(store_dir, timeout)?;
    link.ping().map_err(ServiceError::Link)?;
    Ok((subject, keep_certificate(store_dir, &mut link, unix_now())))
}

/// What became of the service's certificate after a command (task T620h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Certificate {
    /// It is not in the last third of its life yet: the server was asked for nothing.
    NotDue,
    /// The server issued the next one, good until `until` (Unix seconds), and it is saved in place of the old one.
    Renewed { until: u64 },
    /// It is due and was not renewed. The one in the store stays, the server still admits it, and the next command
    /// asks again.
    NotRenewed(NotRenewed),
}

/// Why a certificate that is due was not renewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRenewed {
    /// This server does not renew certificates.
    NotOffered,
    /// The server issued none: it refused, with its code (a device is renewed at most once a day), or its answer was
    /// lost.
    Link(LinkError),
    /// What the server sent is not a certificate for this device's key from this server, or it could not be saved.
    NotKept,
}

impl fmt::Display for NotRenewed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOffered => f.write_str("this server does not renew certificates"),
            Self::Link(LinkError::Refused(_)) => f.write_str("the server refused (it renews a device at most once a day)"),
            Self::Link(error) => write!(f, "the server's answer was lost ({error:?})"),
            Self::NotKept => {
                f.write_str("what the server sent is not a certificate for this host's key, or it could not be saved in the store folder")
            }
        }
    }
}

/// Get the next certificate for the service's device in `store_dir` over `link`, when the one it has is in the last
/// third of its life at `now_secs` (Unix seconds), and save it in place of the old one (task T620h). A certificate
/// lasts 90 days, so a service that runs a command at least once in its last 30 days never runs out.
///
/// It is the app's own renewal (`renewal::SavedCertificate`): the record is replaced only by a certificate for the
/// device's own key that comes from its server's root. The new certificate is first used by the next connection; the
/// server stops admitting the old one then, which is why nothing here uses a certificate that is not saved.
pub fn keep_certificate<S: Read + Write>(store_dir: &Path, link: &mut ServiceLink<S>, now_secs: i64) -> Certificate {
    let Ok(store) = DeviceStore::open(store_dir) else {
        return Certificate::NotDue;
    };
    let mut saved = SavedCertificate::new(store, PROFILE);
    let Some(request) = saved.request(now_secs) else {
        return Certificate::NotDue;
    };
    if !link.renewal_offered() {
        return Certificate::NotRenewed(NotRenewed::NotOffered);
    }
    match link.renew(&request) {
        Ok((renewed, until)) => match saved.renewed(renewed.certificate, renewed.issuer_certificate) {
            Some(_) => Certificate::Renewed { until },
            None => Certificate::NotRenewed(NotRenewed::NotKept),
        },
        Err(error) => Certificate::NotRenewed(NotRenewed::Link(error)),
    }
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|now| i64::try_from(now.as_secs()).ok()).unwrap_or(0)
}

/// A message a service posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Posted {
    /// Where the message is in its room.
    pub cursor: u64,
    /// An earlier post with this key and this text had made it; this one changed nothing.
    pub found: bool,
}

/// The text `crewcraft service post` posts, from what it was given on standard input: all of it but the line ends at
/// its end, which a shell adds and a message does not need.
pub fn read_text(source: &mut dyn Read) -> Result<String, ServiceError> {
    let mut text = String::new();
    let read = source.take(MAX_TEXT_BYTES + 1).read_to_string(&mut text).map_err(|error| ServiceError::ReadText(error.kind()))?;
    if read as u64 > MAX_TEXT_BYTES {
        return Err(ServiceError::TextTooLong);
    }
    text.truncate(text.trim_end_matches(['\n', '\r']).len());
    Ok(text)
}

/// Post `text` in `room` as the service whose record is in `store_dir`, once for `key`: posting again with the same
/// key and the same text finds the first message and makes no second one.
pub fn post(store_dir: &Path, room: &str, key: &str, text: &str, timeout: Duration) -> Result<Posted, ServiceError> {
    post_keeping(store_dir, room, key, text, timeout).map(|(posted, _)| posted)
}

/// As `post`, and then, when the post is made or found, `keep_certificate`: what became of the certificate. A
/// certificate that could not be renewed never undoes or hides the post.
pub fn post_keeping(store_dir: &Path, room: &str, key: &str, text: &str, timeout: Duration) -> Result<(Posted, Certificate), ServiceError> {
    posted_keeping(store_dir, connect(store_dir, timeout)?, |link| link.post(room, key, text))
}

/// As `post_keeping`, with the files at `paths` (task T635), each under its own name. The key then stands for the text and
/// the files. `timeout` is for each step, not for all of a large file. Without files it is `post_keeping`.
pub fn post_files_keeping(
    store_dir: &Path,
    room: &str,
    key: &str,
    text: &str,
    paths: &[PathBuf],
    timeout: Duration,
) -> Result<(Posted, Certificate), ServiceError> {
    if paths.is_empty() {
        return post_keeping(store_dir, room, key, text, timeout);
    }
    let mut files = Vec::with_capacity(paths.len());
    for (path, number) in paths.iter().zip(1..) {
        files.push(read_file(path).map_err(|error| ServiceError::ReadFile(number, error.kind()))?);
    }
    let mut files: Vec<_> = files.iter_mut().map(|(of, size, file)| Attach { of: of.clone(), size: *size, source: file }).collect();
    post_all_keeping(store_dir, room, key, text, &mut files, timeout)
}

/// As `post_files_keeping`, with files that are in memory.
pub(crate) fn post_attached_keeping(
    store_dir: &Path,
    room: &str,
    key: &str,
    text: &str,
    files: &[Attached],
    timeout: Duration,
) -> Result<(Posted, Certificate), ServiceError> {
    if files.is_empty() {
        return post_keeping(store_dir, room, key, text, timeout);
    }
    let of = |file: &Attached| FileOf { name: file.name.clone(), sha256: Sha256::digest(&file.bytes).into() };
    let mut sources: Vec<_> = files.iter().map(|file| io::Cursor::new(&file.bytes)).collect();
    let mut files: Vec<_> =
        files.iter().zip(&mut sources).map(|(file, source)| Attach { of: of(file), size: file.bytes.len() as u64, source }).collect();
    post_all_keeping(store_dir, room, key, text, &mut files, timeout)
}

fn post_all_keeping(
    store_dir: &Path,
    room: &str,
    key: &str,
    text: &str,
    files: &mut [Attach<'_>],
    timeout: Duration,
) -> Result<(Posted, Certificate), ServiceError> {
    posted_keeping(store_dir, open(store_dir, timeout)?, |link| {
        link.post_files(room, key, text, files, &mut |stream| stream.sock.set_deadline(Instant::now() + timeout))
    })
}

/// The file at `path`: what it is, its size, and the file itself.
fn read_file(path: &Path) -> io::Result<(FileOf, u64, File)> {
    let name = path.file_name().and_then(|name| name.to_str()).ok_or(io::ErrorKind::InvalidInput)?.to_owned();
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let size = io::copy(&mut file, &mut hasher)?;
    Ok((FileOf { name, sha256: hasher.finalize().into() }, size, file))
}

/// Post `text` for `person` as the service whose record is in `store_dir`, in their own room `room_name`, once for
/// `key`. The server makes the room if the service has none of that name for them.
pub fn notify(store_dir: &Path, person: &str, room_name: &str, key: &str, text: &str, timeout: Duration) -> Result<Posted, ServiceError> {
    notify_keeping(store_dir, person, room_name, key, text, timeout).map(|(posted, _)| posted)
}

/// As `notify`, and then `keep_certificate`, as `post_keeping`.
pub fn notify_keeping(
    store_dir: &Path,
    person: &str,
    room_name: &str,
    key: &str,
    text: &str,
    timeout: Duration,
) -> Result<(Posted, Certificate), ServiceError> {
    posted_keeping(store_dir, connect(store_dir, timeout)?, |link| link.notify(person, room_name, key, text))
}

/// Post `text` in the direct message of the service whose record is in `store_dir` and `person`, once for `key` (task
/// T552). Then `keep_certificate`, as `post_keeping`.
pub fn direct_keeping(store_dir: &Path, person: &str, key: &str, text: &str, timeout: Duration) -> Result<(Posted, Certificate), ServiceError> {
    posted_keeping(store_dir, connect(store_dir, timeout)?, |link| link.direct(person, key, text))
}

/// Post `text` in `room` as the service whose record is in `store_dir`, quoting the message at `quoted`, once for `key`
/// (task T622b). The service must be allowed to read the room. Then `keep_certificate`, as `post_keeping`.
pub fn reply_keeping(
    store_dir: &Path,
    room: &str,
    quoted: u64,
    key: &str,
    text: &str,
    timeout: Duration,
) -> Result<(Posted, Certificate), ServiceError> {
    posted_keeping(store_dir, connect(store_dir, timeout)?, |link| link.reply(room, quoted, key, text))
}

/// Suggest a message to a person as the service whose record is in `store_dir`, once for its key (task T553): only the
/// person sends it. Then `keep_certificate`, as `post_keeping`.
pub fn suggest_keeping(store_dir: &Path, suggest: Suggest, timeout: Duration) -> Result<(Posted, Certificate), ServiceError> {
    posted_keeping(store_dir, connect(store_dir, timeout)?, |link| link.suggest(suggest)).map_err(|error| match error {
        ServiceError::NotPosted(code) => ServiceError::NotSuggested(code),
        other => other,
    })
}

/// What became of the suggestions of the service whose record is in `store_dir`, the newest first, after taking `withdraw`
/// back (task T553). Then `keep_certificate`.
pub fn suggestions_keeping(store_dir: &Path, withdraw: Option<u64>, timeout: Duration) -> Result<(Vec<Told>, Certificate), ServiceError> {
    let mut link = connect(store_dir, timeout)?;
    let told = link.suggestions(withdraw).map_err(|error| match error {
        LinkError::Refused(code) => ServiceError::NotSuggested(code),
        other => ServiceError::Link(other),
    })?;
    Ok((told, keep_certificate(store_dir, &mut link, unix_now())))
}

/// The room of `record`, a record in another system, for the service whose record is in `store_dir`: made with `name`
/// when there is none, and `people` put in it (task T494). Then `keep_certificate`, as `post_keeping`.
pub fn room_keeping(
    store_dir: &Path,
    record: &str,
    name: &str,
    people: &[String],
    timeout: Duration,
) -> Result<(LinkedRoom, Certificate), ServiceError> {
    let mut link = connect(store_dir, timeout)?;
    let linked = link.room(record, name, people).map_err(|error| match error {
        LinkError::Refused(code) => ServiceError::NoRoom(code),
        LinkError::Unsendable => ServiceError::Link(LinkError::Unsendable),
        other => ServiceError::RoomUnknown(other),
    })?;
    Ok((linked, keep_certificate(store_dir, &mut link, unix_now())))
}

/// What `crewcraft service room` prints: the room's short name and whether it was made or found, then those named who
/// are not in it, one a line.
pub fn room_lines(linked: &LinkedRoom) -> String {
    let mut lines = format!("{} {}\n", linked.room, if linked.found { "found" } else { "made" });
    for person in &linked.absent {
        lines.push_str(&format!("absent {person}\n"));
    }
    lines
}

/// What a service read of a room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomChanges {
    /// The position to read after next time.
    pub next: u64,
    pub page: ReadPage,
}

/// Read, as the service whose record is in `store_dir`, what changed in `room` after the position `after` (0: from the
/// start of what it may read), and then `keep_certificate` (task T622b). One page: when `page.more` is set, the rest
/// comes after `next`.
pub fn read_keeping(store_dir: &Path, room: &str, after: u64, timeout: Duration) -> Result<(RoomChanges, Certificate), ServiceError> {
    let mut link = connect(store_dir, timeout)?;
    let (next, page) = link.read(room, after).map_err(|error| match error {
        LinkError::Refused(code) => ServiceError::NotRead(code),
        other => ServiceError::Link(other),
    })?;
    Ok((RoomChanges { next, page }, keep_certificate(store_dir, &mut link, unix_now())))
}

fn posted_keeping<S: Read + Write>(
    store_dir: &Path,
    mut link: ServiceLink<S>,
    post: impl FnOnce(&mut ServiceLink<S>) -> Result<(u64, bool), LinkError>,
) -> Result<(Posted, Certificate), ServiceError> {
    match post(&mut link) {
        Ok((cursor, found)) => Ok((Posted { cursor, found }, keep_certificate(store_dir, &mut link, unix_now()))),
        Err(LinkError::Refused(code)) => Err(ServiceError::NotPosted(code)),
        Err(error @ (LinkError::Unsendable | LinkError::File(_))) => Err(ServiceError::Link(error)),
        Err(error) => Err(ServiceError::PostUnknown(error)),
    }
}

/// The name in the certificate of the service whose record is in `store_dir` (`service:<name>`), and its server's address.
pub(crate) fn who(store_dir: &Path) -> Result<(String, String), ServiceError> {
    let device = load(store_dir)?;
    Ok((subject_name(device.certificate()), device.endpoint().address().to_string()))
}

/// The rooms the service whose record is in `store_dir` is in, by short name, and then `keep_certificate` (task T551).
pub fn rooms_keeping(store_dir: &Path, timeout: Duration) -> Result<(Vec<OwnRoom>, Certificate), ServiceError> {
    let mut link = connect(store_dir, timeout)?;
    let rooms = link.rooms().map_err(ServiceError::Link)?;
    Ok((rooms, keep_certificate(store_dir, &mut link, unix_now())))
}

/// The rooms of the server that have `words` in their name or in the address of somebody in them, the one with the newest
/// message first, for the service whose record is in `store_dir` (task T554). Then `keep_certificate`.
pub fn every_room_keeping(store_dir: &Path, words: &str, timeout: Duration) -> Result<(Vec<SomeRoom>, Certificate), ServiceError> {
    let mut link = connect(store_dir, timeout)?;
    let (mut rooms, mut after) = (Vec::new(), None);
    loop {
        let (Page::Rooms(page), more) = link.look(Ask::Rooms { words: words.to_owned(), after }).map_err(not_looked)? else {
            return Err(ServiceError::Link(LinkError::Protocol));
        };
        after = page.last().map(|room| room.place.clone());
        rooms.extend(page);
        if !more || after.is_none() {
            return Ok((rooms, keep_certificate(store_dir, &mut link, unix_now())));
        }
    }
}

/// What a service saw of a room it need not be in (task T554).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    /// The oldest first.
    pub messages: Vec<SomeMessage>,
    /// There are older ones that were not asked for.
    pub older: bool,
}

/// The messages of `room` after the one at `after`, or without it the newest ones (task T554). Then `keep_certificate`.
pub fn look_keeping(store_dir: &Path, room: &str, after: Option<u64>, timeout: Duration) -> Result<(Looked, Certificate), ServiceError> {
    let mut link = connect(store_dir, timeout)?;
    let (mut messages, mut before) = (Vec::new(), 0);
    let older = loop {
        let (Page::Messages(page), more) = link.look(Ask::Messages { room: room.to_owned(), before }).map_err(not_looked)? else {
            return Err(ServiceError::Link(LinkError::Protocol));
        };
        let known = page.iter().any(|message| Some(message.cursor) <= after);
        before = page.last().map_or(0, |oldest| oldest.cursor);
        messages.extend(page.into_iter().filter(|message| Some(message.cursor) > after));
        if known || !more || before == 0 || after.is_none() {
            break known || more;
        }
    };
    messages.reverse();
    Ok((Looked { messages, older }, keep_certificate(store_dir, &mut link, unix_now())))
}

fn not_looked(error: LinkError) -> ServiceError {
    match error {
        LinkError::Refused(code) => ServiceError::NotLooked(code),
        other => ServiceError::Link(other),
    }
}

/// `service link` (task T498): a link to `room`, or to the message at the cursor `message` in it, on the server of
/// `store_dir`. Nothing is asked of the server: whoever opens the link finds out whether the place is there for them.
pub fn link(store_dir: &Path, room: &str, message: Option<u64>) -> Result<String, ServiceError> {
    let device = load(store_dir)?;
    PlaceLink::new(device.endpoint().address(), room, message).map(|link| link.to_string()).map_err(|_| ServiceError::NoPlace)
}

/// The record in `store_dir`. A folder that is not there is not made.
fn load(store_dir: &Path) -> Result<StoredDevice, ServiceError> {
    if !store_dir.is_dir() {
        return Err(ServiceError::NoStore);
    }
    DeviceStore::open(store_dir).and_then(|store| store.load(PROFILE)).map_err(ServiceError::Record)
}

/// Whom a device's certificate names; empty when it cannot be read.
pub(crate) fn subject_name(certificate: &[u8]) -> String {
    let Ok((_, certificate)) = X509Certificate::from_der(certificate) else { return String::new() };
    let name = certificate.subject().iter_common_name().next().and_then(|name| name.as_str().ok()).unwrap_or_default();
    name.chars().filter(|c| !c.is_control()).collect()
}
