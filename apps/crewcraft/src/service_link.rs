//! A service account's connection to its server (task T620e). A service does not sign in: the device certificate the
//! transport presented is its credential, so the first frame is the `Hello`, and requests follow.
//!
//! Owns: the greeting, one request with its answer, a post with the frame that follows its answer (task T620f), one with
//! files (task T635), a page of
//! a room with its answer (task T622b), a record's room (task T494), a look into any room (task T554), and a certificate request with the certificate that follows its answer (task
//! T620h), and the service's rooms (task T551), over a stream that has already authenticated both ends.
//! Called by `service_cli` and `service_news`. The server decides what a service may ask (`Connection::for_service` in the server's
//! core); nothing here is a gate.
//! Does not own: the transport and its deadline (`connect`), the device record (`device_store`).

use std::io::{self, Read, Seek, SeekFrom, Write};

use crewcraft_proto::frame;
use crewcraft_proto::handshake::{Hello, Reply, decode_reply, encode_hello};
use crewcraft_proto::linked_room::{self, LinkedRoom, decode_linked};
use crewcraft_proto::look_into::{Ask, Page, decode_page as decode_look};
use crewcraft_proto::renewal::{Renewed, decode_renewed};
use crewcraft_proto::request::{FEATURE_RENEWAL, MAX_CHUNK, Request, Response, decode_id, decode_response, encode_request};
use crewcraft_proto::service_post::{FileOf, decode_posted};
use crewcraft_proto::service_read::{MAX_ROW_BYTES, ReadPage, decode_page};
use crewcraft_proto::service_rooms::{self, OwnRoom, decode_rooms_page};
use crewcraft_proto::suggestions::{Suggest, Told, decode_fates};

/// The client name a service's connection gives in its `Hello`.
pub const CLIENT_NAME: &str = "crewcraft-service";
/// The largest answer read: a reply to the `Hello`, or a response.
const MAX_ANSWER: usize = 1024;
/// The largest renewed frame read: two certificates, their lengths, the tag and the request's id.
const MAX_RENEWED: usize = 2 * crewcraft_proto::bootstrap::MAX_CERT + 16;
/// The largest read page read: its rows and what is before them.
const MAX_PAGE: usize = MAX_ROW_BYTES + 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// The stream failed.
    Io(io::ErrorKind),
    /// The server closed the connection without an answer: it does not admit this device.
    Closed,
    /// The server speaks no protocol version this program does.
    Version,
    /// What came back is not an answer to what was sent.
    Protocol,
    /// The server refused the request, with one of its `E_` codes.
    Refused(u16),
    /// The request does not fit the protocol (a name, a key or a text of no length or too much). Nothing was sent.
    Unsendable,
    /// One of the files to send could not be read, or was changed meanwhile. Nothing was posted.
    File(io::ErrorKind),
}

/// The server's code for files it does not have yet (`crewcraft_server_core::dispatch::E_NO_SUCH_FILE`).
const E_NO_SUCH_FILE: u16 = 9;

/// What a file to attach is read from.
pub trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

/// A file to attach (task T635): `of` says what `source` holds, `size` bytes of it.
pub struct Attach<'a> {
    pub of: FileOf,
    pub size: u64,
    pub source: &'a mut dyn Source,
}

/// An open connection of a service account's device.
pub struct ServiceLink<S> {
    stream: S,
    next_id: u32,
    /// The server renews this device's certificate over this connection.
    renewal: bool,
}

impl<S: Read + Write> ServiceLink<S> {
    /// Greet the server over `stream`. The one feature asked for is certificate renewal (task T620h), which a server
    /// may not have; what a service may do does not depend on features.
    pub fn open(mut stream: S) -> Result<Self, LinkError> {
        let hello = Hello { min_version: 1, max_version: 1, features: FEATURE_RENEWAL, client: CLIENT_NAME.to_owned() };
        send(&mut stream, &encode_hello(&hello).map_err(|_| LinkError::Protocol)?)?;
        match decode_reply(&receive(&mut stream, MAX_ANSWER)?).map_err(|_| LinkError::Protocol)? {
            Reply::Welcome { version: 1, features, .. } => Ok(Self { stream, next_id: 1, renewal: features & FEATURE_RENEWAL != 0 }),
            Reply::Welcome { .. } => Err(LinkError::Protocol),
            Reply::Refuse { .. } => Err(LinkError::Version),
        }
    }

    /// Ask the server for nothing but an answer: it gives one only while it still admits this device.
    pub fn ping(&mut self) -> Result<(), LinkError> {
        self.request(&Request::Ping).map(|_| ())
    }

    /// Send `request` and return the cursor of the `Ok` that answers it. A refusal is `Refused` with the server's code.
    pub fn request(&mut self, request: &Request) -> Result<u64, LinkError> {
        self.answered(request).map(|(_, cursor)| cursor)
    }

    /// Post `text` in `room` as this service, once for `key` (task T620f). Returns the message's cursor, and whether
    /// an earlier post with this key and this text had made it already. After an error that is not a refusal the
    /// outcome is unknown: asking again with the same key and text is safe.
    pub fn post(&mut self, room: &str, key: &str, text: &str) -> Result<(u64, bool), LinkError> {
        self.posted(&Request::ServicePost { room: room.to_owned(), key: key.to_owned(), text: text.to_owned() })
    }

    /// As `post`, with `files` (task T635). The server is asked first, and gets the files only when it says it does not have
    /// them: one that asks again after a lost answer sends nothing twice. `before` is called before every request, with the
    /// stream, whose deadline is for one request and not for all of the files.
    pub fn post_files(
        &mut self,
        room: &str,
        key: &str,
        text: &str,
        files: &mut [Attach<'_>],
        before: &mut dyn FnMut(&mut S),
    ) -> Result<(u64, bool), LinkError> {
        let of = files.iter().map(|file| file.of.clone()).collect();
        let post = Request::ServicePostFiles { room: room.to_owned(), key: key.to_owned(), text: text.to_owned(), files: of };
        before(&mut self.stream);
        match self.posted(&post) {
            Err(LinkError::Refused(E_NO_SUCH_FILE)) => {}
            answered => return answered,
        }
        for file in files {
            self.upload(room, file, before)?;
        }
        before(&mut self.stream);
        self.posted(&post)
    }

    fn upload(&mut self, room: &str, file: &mut Attach<'_>, before: &mut dyn FnMut(&mut S)) -> Result<(), LinkError> {
        let unread = |error: io::Error| LinkError::File(error.kind());
        file.source.seek(SeekFrom::Start(0)).map_err(unread)?;
        before(&mut self.stream);
        let (name, sha256) = (file.of.name.clone(), file.of.sha256);
        let upload = self.numbered(&Request::UploadBegin { room: room.to_owned(), name, size: file.size, sha256 })?;
        let mut offset = 0;
        while offset < file.size {
            let mut bytes = Vec::new();
            (&mut *file.source).take((file.size - offset).min(MAX_CHUNK as u64)).read_to_end(&mut bytes).map_err(unread)?;
            if bytes.is_empty() {
                // It is shorter than it was.
                return Err(LinkError::File(io::ErrorKind::UnexpectedEof));
            }
            let sent = bytes.len() as u64;
            before(&mut self.stream);
            self.request(&Request::UploadChunk { upload, offset, bytes })?;
            offset += sent;
        }
        before(&mut self.stream);
        self.numbered(&Request::UploadFinish { upload }).map(|_| ())
    }

    /// Send a request that is answered with an id: an upload's, or a file's.
    fn numbered(&mut self, request: &Request) -> Result<[u8; 16], LinkError> {
        let (id, _) = self.answered(request)?;
        match decode_id(&receive(&mut self.stream, MAX_ANSWER)?).map_err(|_| LinkError::Protocol)? {
            (answered, value) if answered == id => Ok(value),
            _ => Err(LinkError::Protocol),
        }
    }

    /// Post `text` for `person` as this service, in their own room `room_name`, once for `key` (task T621). Answers as
    /// `post` does.
    pub fn notify(&mut self, person: &str, room_name: &str, key: &str, text: &str) -> Result<(u64, bool), LinkError> {
        let (person, room_name) = (person.to_owned(), room_name.to_owned());
        self.posted(&Request::ServiceNotify { person, room_name, key: key.to_owned(), text: text.to_owned() })
    }

    /// Post `text` in the direct message of this service and `person`, once for `key` (task T552). Answers as `post` does.
    pub fn direct(&mut self, person: &str, key: &str, text: &str) -> Result<(u64, bool), LinkError> {
        self.posted(&Request::ServiceDirect { person: person.to_owned(), key: key.to_owned(), text: text.to_owned() })
    }

    /// Post `text` in `room` as this service, quoting the message at `quoted`, once for `key` (task T622b). Answers as
    /// `post` does.
    pub fn reply(&mut self, room: &str, quoted: u64, key: &str, text: &str) -> Result<(u64, bool), LinkError> {
        self.posted(&Request::ServiceReply { room: room.to_owned(), quoted, key: key.to_owned(), text: text.to_owned() })
    }

    /// Suggest a message to a person, once for its key (task T553). Answers as `post` does, with the suggestion's number.
    pub fn suggest(&mut self, suggest: Suggest) -> Result<(u64, bool), LinkError> {
        self.posted(&Request::ServiceSuggest(suggest))
    }

    /// What became of the newest suggestions of this service, after taking `withdraw` back (task T553).
    pub fn suggestions(&mut self, withdraw: Option<u64>) -> Result<Vec<Told>, LinkError> {
        let (id, _) = self.answered(&Request::ServiceSuggestions { withdraw })?;
        match decode_fates(&receive(&mut self.stream, MAX_PAGE)?).map_err(|_| LinkError::Protocol)? {
            (answered, told) if answered == id => Ok(told),
            _ => Err(LinkError::Protocol),
        }
    }

    /// The server's rooms or the messages of one, page after page as `ask` says, and whether there are more (task T554).
    pub fn look(&mut self, ask: Ask) -> Result<(Page, bool), LinkError> {
        let (id, _) = self.answered(&Request::LookInto(ask))?;
        match decode_look(&receive(&mut self.stream, frame::MAX_FRAME)?).map_err(|_| LinkError::Protocol)? {
            (answered, more, page) if answered == id => Ok((page, more)),
            _ => Err(LinkError::Protocol),
        }
    }

    /// The messages of `room` that changed after the position `after`, and the position to ask after next (task T622b).
    pub fn read(&mut self, room: &str, after: u64) -> Result<(u64, ReadPage), LinkError> {
        let (id, next) = self.answered(&Request::ServiceRead { room: room.to_owned(), after })?;
        match decode_page(&receive(&mut self.stream, MAX_PAGE)?).map_err(|_| LinkError::Protocol)? {
            (answered, page) if answered == id => Ok((next, page)),
            _ => Err(LinkError::Protocol),
        }
    }

    /// The rooms this service is in, by short name, page after page (task T551).
    pub fn rooms(&mut self) -> Result<Vec<OwnRoom>, LinkError> {
        let mut rooms: Vec<OwnRoom> = Vec::new();
        loop {
            let after = rooms.last().map(|room| room.room.clone()).unwrap_or_default();
            let (id, _) = self.answered(&Request::ServiceRooms { after: after.clone() })?;
            let page = match decode_rooms_page(&receive(&mut self.stream, service_rooms::MAX_FRAME)?).map_err(|_| LinkError::Protocol)? {
                (answered, page) if answered == id => page,
                _ => return Err(LinkError::Protocol),
            };
            // A page that does not get further would be asked for without end.
            if page.more && page.rooms.last().is_none_or(|last| last.room <= after) {
                return Err(LinkError::Protocol);
            }
            rooms.extend(page.rooms);
            if !page.more {
                return Ok(rooms);
            }
        }
    }

    /// The stream, for its deadline.
    pub(crate) fn stream(&mut self) -> &mut S {
        &mut self.stream
    }

    /// The room of `record`, a record in another system, made with `name` when there is none, and `people` put in it (task
    /// T494). Asking again is safe.
    pub fn room(&mut self, record: &str, name: &str, people: &[String]) -> Result<LinkedRoom, LinkError> {
        let request = Request::ServiceRoom { record: record.to_owned(), name: name.to_owned(), people: people.to_vec() };
        let (id, _) = self.answered(&request)?;
        match decode_linked(&receive(&mut self.stream, linked_room::MAX_FRAME)?).map_err(|_| LinkError::Protocol)? {
            (answered, linked) if answered == id => Ok(linked),
            _ => Err(LinkError::Protocol),
        }
    }

    /// Send a request that posts; its message's cursor, and whether the message was there already.
    fn posted(&mut self, request: &Request) -> Result<(u64, bool), LinkError> {
        let (id, cursor) = self.answered(request)?;
        match decode_posted(&receive(&mut self.stream, MAX_ANSWER)?).map_err(|_| LinkError::Protocol)? {
            (answered, found) if answered == id => Ok((cursor, found)),
            _ => Err(LinkError::Protocol),
        }
    }

    /// Whether the server renews this device's certificate over this connection (task T620h).
    pub fn renewal_offered(&self) -> bool {
        self.renewal
    }

    /// Ask for this device's next certificate with `csr`, a certificate request signed with the device's own key (task
    /// T620h). Returns the certificate with its issuer's, and its end in Unix seconds. The caller checks that it is
    /// for its key before it keeps it. After an error the device still has the certificate it came with, and the
    /// server still admits it.
    pub fn renew(&mut self, csr: &[u8]) -> Result<(Renewed, u64), LinkError> {
        let (id, not_after) = self.answered(&Request::RenewCertificate { csr: csr.to_vec() })?;
        match decode_renewed(&receive(&mut self.stream, MAX_RENEWED)?).map_err(|_| LinkError::Protocol)? {
            (answered, renewed) if answered == id => Ok((renewed, not_after)),
            _ => Err(LinkError::Protocol),
        }
    }

    /// Send `request`; its id and the cursor of the `Ok` that answers it.
    fn answered(&mut self, request: &Request) -> Result<(u32, u64), LinkError> {
        let id = self.next_id;
        let payload = encode_request(id, request).map_err(|_| LinkError::Unsendable)?;
        self.next_id = self.next_id.wrapping_add(1);
        send(&mut self.stream, &payload)?;
        match decode_response(&receive(&mut self.stream, MAX_ANSWER)?).map_err(|_| LinkError::Protocol)? {
            (answered, Response::Ok { cursor }) if answered == id => Ok((id, cursor)),
            (answered, Response::Error { code, .. }) if answered == id => Err(LinkError::Refused(code)),
            _ => Err(LinkError::Protocol),
        }
    }
}

fn send(stream: &mut impl Write, payload: &[u8]) -> Result<(), LinkError> {
    let framed = frame::encode(payload).map_err(|_| LinkError::Protocol)?;
    stream.write_all(&framed).and_then(|()| stream.flush()).map_err(closed_or_io)
}

fn receive(stream: &mut impl Read, longest: usize) -> Result<Vec<u8>, LinkError> {
    match frame::read_frame(stream, longest) {
        Ok(Some(answer)) => Ok(answer.payload().to_vec()),
        Ok(None) => Err(LinkError::Closed),
        Err(error) => Err(closed_or_io(error)),
    }
}

/// A server that does not admit the device drops the connection; how that shows depends on when the drop arrives.
fn closed_or_io(error: io::Error) -> LinkError {
    match error.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe => {
            LinkError::Closed
        }
        // A frame longer than any answer is.
        io::ErrorKind::InvalidData => LinkError::Protocol,
        kind => LinkError::Io(kind),
    }
}
