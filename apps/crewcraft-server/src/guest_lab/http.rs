//! One bounded HTTP/1.1 exchange on the guest listener's deadline-limited HTTPS stream. `events` holds its answer until there
//! is news (task T370k); every other route answers at once. On the public entrance every address begins with `/m/<gate>`, and
//! nothing is said to who shows no good one (task T370p).

use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crewcraft_proto::guest::GuestState;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guest_calls::{GuestSeal, GuestView, MAX_SEALS};
use crewcraft_server_core::guest_gate::GATE_LEN;
use crewcraft_server_core::guests::{GuestBearer, GuestEntrance, GuestError, GuestKnock, GuestPreview, GuestProof};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

use super::page::{Choice, File, Page};
use super::{DEADLINE, GuestRelay, Stream};
use crate::device_session::RelayRefusal;

const MAX_HEAD: usize = 8 * 1024;
const MAX_FIELDS: usize = 32;
const MAX_BODY: usize = 4 * 1024;
/// A WebRTC offer is the longest thing a guest sends; sender keys for a full call come next.
const MAX_OFFER_BODY: usize = 64 * 1024;
const MAX_SEAL_BODY: usize = 16 * 1024;
const MAX_REPLY: usize = 2 * 1024;
/// The answer to an offer, and what a guest is told of a full call.
const MAX_LONG_REPLY: usize = 256 * 1024;
/// How long `events` waits for news before it answers with none.
const HOLD: Duration = Duration::from_secs(25);
/// How long a request waits for the rooms while others use them.
const ROOMS_WAIT: Duration = Duration::from_secs(1);
const JSON: &str = "application/json";
const PAGE: &str = include_str!("lobby.html");
const CSP: &str = "default-src 'none'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'";
const PAGE_CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; connect-src 'self'; style-src 'self'; \
                        form-action 'none'; frame-ancestors 'none'; base-uri 'none'";
/// How long the page's program may take to arrive.
const PAGE_DEADLINE: Duration = Duration::from_secs(30);
const _: () = assert!(PAGE.len() <= 8 * 1024);

pub(super) enum Problem {
    Malformed,
    Refused,
    LargeBody,
    LargeHead,
    CallFull,
    RateLimited,
    Unavailable,
}

impl From<GuestError> for Problem {
    fn from(error: GuestError) -> Self {
        match error {
            GuestError::BadText => Self::Malformed,
            GuestError::RateLimited => Self::RateLimited,
            GuestError::MediaUnavailable | GuestError::Durable(_) => Self::Unavailable,
            _ => Self::Refused,
        }
    }
}

impl From<RelayRefusal> for Problem {
    fn from(refusal: RelayRefusal) -> Self {
        use crewcraft_proto::media_control::{REFUSED_CALL_FULL, REFUSED_CREDENTIAL, REFUSED_OFFER, REFUSED_WRONG_CALL};
        match refusal {
            RelayRefusal::Refused(REFUSED_OFFER) => Self::Malformed,
            RelayRefusal::Refused(REFUSED_CALL_FULL) => Self::CallFull,
            RelayRefusal::Refused(REFUSED_CREDENTIAL | REFUSED_WRONG_CALL) => Self::Refused,
            RelayRefusal::Refused(_) | RelayRefusal::Unavailable => Self::Unavailable,
        }
    }
}

enum Route {
    /// With the colours the visitor chose.
    Page(Option<Choice>),
    /// Something the page loads, by its path.
    File(String),
    Api(ApiRoute),
}

enum ApiRoute {
    Lookup,
    Knock,
    Status(Option<GuestProof>),
    Leave(Option<GuestProof>),
    Offer(Option<GuestProof>),
    Key(Option<GuestProof>),
    Seal(Option<GuestProof>),
    Events(Option<GuestProof>),
}

impl Route {
    fn body_limit(&self) -> usize {
        match self {
            Self::Api(ApiRoute::Offer(_)) => MAX_OFFER_BODY,
            Self::Api(ApiRoute::Seal(_)) => MAX_SEAL_BODY,
            _ => MAX_BODY,
        }
    }
}

struct Head {
    route: Route,
    body_len: usize,
}

fn header<'a>(headers: &[httparse::Header<'a>], name: &str) -> Result<Option<&'a [u8]>, Problem> {
    let mut values = headers.iter().filter(|field| field.name.eq_ignore_ascii_case(name)).map(|field| field.value);
    let value = values.next();
    if values.next().is_some() { Err(Problem::Malformed) } else { Ok(value) }
}

fn content_length(value: &[u8]) -> Result<usize, Problem> {
    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
        return Err(Problem::Malformed);
    }
    let value = std::str::from_utf8(value).map_err(|_| Problem::Malformed)?;
    value.parse::<usize>().map_err(|_| Problem::LargeBody)
}

fn decode_proof(authorization: Option<&[u8]>) -> Option<GuestProof> {
    let (scheme, encoded) = authorization?.split_at_checked(7)?;
    if !scheme.eq_ignore_ascii_case(b"Bearer ") || encoded.len() != 64 {
        return None;
    }
    let mut raw = Zeroizing::new([0; 48]);
    if URL_SAFE_NO_PAD.decode_slice(encoded, &mut raw[..]).ok()? != raw.len() {
        return None;
    }
    let (meeting, rest) = raw.split_first_chunk::<8>()?;
    let (guest, bearer) = rest.split_first_chunk::<8>()?;
    Some(GuestProof { meeting: u64::from_be_bytes(*meeting), guest: u64::from_be_bytes(*guest), bearer: GuestBearer(bearer.try_into().ok()?) })
}

/// Where the listener stands.
pub(super) struct Front<'a> {
    pub authority: &'a str,
    pub origin: &'a str,
    /// Its addresses begin with a gate.
    pub public: bool,
}

const GATE_PATH: &str = "/m/";

/// The gate in a request's first line, once that has come whole; `Some(None)` when there is none in it.
fn gate_in(bytes: &[u8]) -> Option<Option<&str>> {
    let end = bytes.iter().position(|byte| *byte == b'\n')?;
    let gate = std::str::from_utf8(&bytes[..end]).ok().and_then(|line| {
        let (gate, rest) = line.split(' ').nth(1)?.strip_prefix(GATE_PATH)?.split_at_checked(GATE_LEN)?;
        (rest.is_empty() || rest.starts_with(['/', '?'])).then_some(gate)
    });
    Some(gate)
}

/// `path` as the lab has it, without the gate. A mail program may add a query to a link; the page takes none.
fn behind_gate(path: &str) -> Option<String> {
    let rest = path.strip_prefix(GATE_PATH)?.get(GATE_LEN..)?;
    match rest {
        "" => Some("/guest/".to_owned()),
        "/" => None,
        _ if rest.starts_with('?') => Some("/guest/".to_owned()),
        _ if rest.starts_with("/v1/") => Some(rest.to_owned()),
        _ => Some(format!("/guest{rest}")),
    }
}

fn parse_head(bytes: &[u8], &Front { authority, origin, public }: &Front<'_>) -> Result<Option<(Head, usize)>, Problem> {
    let mut fields = [httparse::EMPTY_HEADER; MAX_FIELDS];
    let mut request = httparse::Request::new(&mut fields);
    let head_len = match request.parse(bytes) {
        Ok(httparse::Status::Complete(len)) => len,
        Ok(httparse::Status::Partial) if bytes.len() < MAX_HEAD => return Ok(None),
        Ok(httparse::Status::Partial) | Err(httparse::Error::TooManyHeaders) => return Err(Problem::LargeHead),
        Err(_) => return Err(Problem::Malformed),
    };
    let head = &bytes[..head_len];
    if request.version != Some(1)
        || head.starts_with(b"\r\n")
        || head.split_inclusive(|byte| *byte == b'\n').any(|line| line.strip_suffix(b"\r\n").is_none_or(|text| text.contains(&b'\r')))
    {
        return Err(Problem::Malformed);
    }
    let fields = request.headers;
    if fields.iter().any(|field| {
        ["Transfer-Encoding", "Trailer", "Expect", "Upgrade"].iter().any(|name| field.name.eq_ignore_ascii_case(name))
            || (field.name.eq_ignore_ascii_case("Connection")
                && field.value.split(|byte| *byte == b',').any(|token| token.trim_ascii().eq_ignore_ascii_case(b"upgrade")))
    }) {
        return Err(Problem::Malformed);
    }
    let host = header(fields, "Host")?;
    let request_origin = header(fields, "Origin")?;
    let authorization = header(fields, "Authorization")?;
    let content_type = header(fields, "Content-Type")?;
    let length = header(fields, "Content-Length")?.map(content_length).transpose()?;
    if !host.is_some_and(|host| host.eq_ignore_ascii_case(authority.as_bytes())) {
        return Err(Problem::Malformed);
    }
    let path = if public { request.path.and_then(behind_gate) } else { request.path.map(str::to_owned) };
    let path = path.as_deref();
    let route = match request.method {
        Some("GET") => {
            if length.unwrap_or_default() != 0 {
                return Err(Problem::Malformed);
            }
            match path {
                Some("/guest/") => Route::Page(header(fields, "Cookie")?.and_then(Choice::of)),
                Some(path) if path.starts_with("/guest/") => Route::File(path.to_owned()),
                _ => return Err(Problem::Refused),
            }
        }
        Some("POST") => {
            if request_origin != Some(origin.as_bytes()) || content_type != Some(JSON.as_bytes()) || length.is_none() {
                return Err(Problem::Malformed);
            }
            Route::Api(match path {
                Some("/v1/guest/lookup") => ApiRoute::Lookup,
                Some("/v1/guest/knock") => ApiRoute::Knock,
                Some("/v1/guest/status") => ApiRoute::Status(decode_proof(authorization)),
                Some("/v1/guest/leave") => ApiRoute::Leave(decode_proof(authorization)),
                Some("/v1/guest/offer") => ApiRoute::Offer(decode_proof(authorization)),
                Some("/v1/guest/key") => ApiRoute::Key(decode_proof(authorization)),
                Some("/v1/guest/seal") => ApiRoute::Seal(decode_proof(authorization)),
                Some("/v1/guest/events") => ApiRoute::Events(decode_proof(authorization)),
                _ => return Err(Problem::Refused),
            })
        }
        _ => return Err(Problem::Refused),
    };
    let body_len = length.unwrap_or_default();
    if body_len > route.body_limit() {
        return Err(Problem::LargeBody);
    }
    Ok(Some((Head { route, body_len }, head_len)))
}

#[derive(Deserialize)]
#[serde(transparent)]
struct Invite(String);

impl Drop for Invite {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    code: Invite,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Knock {
    code: Invite,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    offer: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seals {
    keys: Vec<Sealed>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    to: String,
    kid: u64,
    sealed: String,
}

/// `cursor` is the one of the last answer, or empty at first.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Events {
    cursor: String,
}

enum Request {
    Lookup(Lookup),
    Knock(Knock),
    Status(GuestProof),
    Leave(GuestProof),
    Offer(GuestProof, String),
    Key(GuestProof, [u8; 32]),
    Seal(GuestProof, Vec<GuestSeal>),
    Events(GuestProof, String),
}

fn json<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, Problem> {
    // Struct deserializers also accept positional arrays. The HTTP contract accepts JSON objects alone.
    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err(Problem::Malformed);
    }
    serde_json::from_slice(body).map_err(|_| Problem::Malformed)
}

impl ApiRoute {
    fn request(self, body: &[u8]) -> Result<Request, Problem> {
        match self {
            Self::Lookup => Ok(Request::Lookup(json(body)?)),
            Self::Knock => Ok(Request::Knock(json(body)?)),
            Self::Status(proof) => {
                let Empty {} = json(body)?;
                Ok(Request::Status(proof.ok_or(Problem::Refused)?))
            }
            Self::Leave(proof) => {
                let Empty {} = json(body)?;
                Ok(Request::Leave(proof.ok_or(Problem::Refused)?))
            }
            Self::Offer(proof) => {
                let Offer { offer } = json(body)?;
                Ok(Request::Offer(proof.ok_or(Problem::Refused)?, offer))
            }
            Self::Key(proof) => {
                let Key { key } = json(body)?;
                let key = URL_SAFE_NO_PAD.decode(key).ok().and_then(|key| key.try_into().ok()).ok_or(Problem::Malformed)?;
                Ok(Request::Key(proof.ok_or(Problem::Refused)?, key))
            }
            Self::Seal(proof) => {
                let Seals { keys } = json(body)?;
                if keys.len() > MAX_SEALS {
                    return Err(Problem::Malformed);
                }
                let seal = |Sealed { to, kid, sealed }| Some(GuestSeal { to, kid, sealed: URL_SAFE_NO_PAD.decode(sealed).ok()? });
                let seals = keys.into_iter().map(seal).collect::<Option<_>>().ok_or(Problem::Malformed)?;
                Ok(Request::Seal(proof.ok_or(Problem::Refused)?, seals))
            }
            Self::Events(proof) => {
                let Events { cursor } = json(body)?;
                Ok(Request::Events(proof.ok_or(Problem::Refused)?, cursor))
            }
        }
    }
}

enum Reply {
    Preview(GuestPreview),
    Knock(GuestKnock),
    Status(GuestState),
    /// Done, with nothing to say.
    Done,
    Answer(String),
    Events(Told),
}

/// The rooms, when they come free soon. A guest never queues behind them for longer.
pub(super) fn soon(rooms: &Mutex<DurableServer>) -> Result<MutexGuard<'_, DurableServer>, Problem> {
    let until = Instant::now() + ROOMS_WAIT;
    loop {
        match rooms.try_lock() {
            Ok(rooms) => return Ok(rooms),
            Err(TryLockError::WouldBlock) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => return Err(Problem::Unavailable),
        }
    }
}

/// What a request is answered from.
pub(super) struct Desk<'a> {
    pub rooms: &'a Mutex<DurableServer>,
    pub relay: Option<&'a dyn GuestRelay>,
    pub now: &'a dyn Fn() -> u64,
    pub page: Option<&'a Page>,
}

/// What the guest is told once it is something else than `cursor` stands for, or after `HOLD`. `None` when nobody waits for
/// it any more: `wait` lets a moment pass and says whether somebody does.
fn events(desk: &Desk<'_>, peer: IpAddr, proof: &GuestProof, cursor: &str, wait: &dyn Fn() -> bool) -> Result<Option<Told>, Problem> {
    let until = Instant::now() + HOLD;
    let mut told = Told::of(soon(desk.rooms)?.guest_entrance(desk.now).view(peer, proof)?);
    while told.cursor == cursor && Instant::now() < until {
        if !wait() {
            return Ok(None);
        }
        // Whoever has the rooms now may be making the news.
        if let Ok(mut rooms) = desk.rooms.try_lock() {
            told = Told::of(rooms.guest_view(proof, (desk.now)())?);
        }
    }
    Ok(Some(told))
}

fn apply(request: Request, desk: &Desk<'_>, peer: IpAddr, wait: &dyn Fn() -> bool) -> Result<Option<Reply>, Problem> {
    let request = match request {
        // The media server answers an offer, and events wait for news: neither while holding the rooms.
        Request::Offer(proof, offer) => {
            let answer = desk.relay.ok_or(Problem::Unavailable)?.join_guest(peer, &proof, &offer)?;
            return Ok(Some(Reply::Answer(answer)));
        }
        Request::Events(proof, cursor) => return Ok(events(desk, peer, &proof, &cursor, wait)?.map(Reply::Events)),
        request => request,
    };
    let mut rooms = soon(desk.rooms)?;
    let mut entrance = rooms.guest_entrance(desk.now);
    Ok(Some(match request {
        Request::Lookup(input) => Reply::Preview(entrance.lookup(peer, &input.code.0)?),
        Request::Knock(input) => Reply::Knock(entrance.knock(peer, &input.code.0, &input.name)?),
        Request::Status(proof) => Reply::Status(entrance.status(peer, &proof)?.state),
        Request::Leave(proof) => {
            entrance.leave(peer, &proof)?;
            Reply::Done
        }
        Request::Key(proof, key) => {
            entrance.publish_key(peer, &proof, key)?;
            Reply::Done
        }
        Request::Seal(proof, seals) => {
            entrance.seal_keys(peer, &proof, seals)?;
            Reply::Done
        }
        Request::Offer(..) | Request::Events(..) => return Err(Problem::Unavailable),
    }))
}

fn state_name(state: GuestState) -> &'static str {
    match state {
        GuestState::Waiting => "waiting",
        GuestState::Admitted => "admitted",
        GuestState::Declined => "declined",
        GuestState::Removed => "removed",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewReply<'a> {
    title: &'a str,
    host_name: &'a str,
    /// Only while the meeting is not open yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    opens: Option<OpensReply>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OpensReply {
    at_ms: u64,
    in_ms: u64,
}

#[derive(Serialize)]
struct KnockReply<'a> {
    proof: &'a str,
    state: &'static str,
}

#[derive(Serialize)]
struct StatusReply {
    state: &'static str,
}

#[derive(Serialize)]
struct AnswerReply<'a> {
    answer: &'a str,
}

/// What `events` answers: everything the guest is to know now, so a lost answer loses nothing.
#[derive(Serialize)]
struct Told {
    /// Stands for the rest. The next request gives it back and is answered when it no longer fits.
    cursor: String,
    state: &'static str,
    me: String,
    call: Option<ToldCall>,
}

#[derive(Serialize)]
struct ToldCall {
    id: u64,
    video: bool,
    key: Option<String>,
    group: u8,
    people: Vec<ToldPerson>,
    keys: Vec<ToldKey>,
}

#[derive(Serialize)]
struct ToldPerson {
    id: String,
    name: String,
    key: String,
    apart: bool,
}

#[derive(Serialize)]
struct ToldKey {
    from: String,
    kid: u64,
    sealed: String,
}

impl Told {
    fn of(view: GuestView) -> Self {
        let call = view.call.map(|call| ToldCall {
            id: call.call,
            video: call.video,
            key: call.mine.map(|key| URL_SAFE_NO_PAD.encode(key)),
            group: call.group,
            people: call
                .people
                .into_iter()
                .map(|of| ToldPerson { id: of.id, name: of.name, key: URL_SAFE_NO_PAD.encode(of.key), apart: of.apart })
                .collect(),
            keys: call.boxes.into_iter().map(|of| ToldKey { from: of.from, kid: of.kid, sealed: URL_SAFE_NO_PAD.encode(of.sealed) }).collect(),
        });
        let mut told = Self { cursor: String::new(), state: state_name(view.state), me: view.me, call };
        // A failure would leave the cursor empty: the guest asks again at once, and is told all the same.
        if let Ok(all) = serde_json::to_vec(&told) {
            told.cursor = URL_SAFE_NO_PAD.encode(Sha256::digest(all));
        }
        told
    }
}

fn write_reply(stream: &mut impl Write, reply: Reply) -> io::Result<()> {
    match reply {
        Reply::Preview(preview) => {
            let opens = preview.opens.map(|opens| OpensReply { at_ms: opens.at_ms, in_ms: opens.in_ms });
            write_json(stream, "200 OK", &PreviewReply { title: &preview.title, host_name: &preview.host_name, opens }, MAX_REPLY)
        }
        Reply::Knock(knock) => {
            let mut raw = Zeroizing::new([0; 48]);
            raw[..8].copy_from_slice(&knock.proof.meeting.to_be_bytes());
            raw[8..16].copy_from_slice(&knock.proof.guest.to_be_bytes());
            raw[16..].copy_from_slice(&knock.proof.bearer.0);
            let proof = Zeroizing::new(URL_SAFE_NO_PAD.encode(&raw[..]));
            write_json(stream, "201 Created", &KnockReply { proof: &proof, state: state_name(knock.state) }, MAX_REPLY)
        }
        Reply::Status(state) => write_json(stream, "200 OK", &StatusReply { state: state_name(state) }, MAX_REPLY),
        Reply::Answer(answer) => write_json(stream, "200 OK", &AnswerReply { answer: &answer }, MAX_LONG_REPLY),
        Reply::Events(told) => write_json(stream, "200 OK", &told, MAX_LONG_REPLY),
        Reply::Done => respond(stream, "204 No Content", None, b"", false),
    }
}

fn write_json(stream: &mut impl Write, status: &str, value: &impl Serialize, limit: usize) -> io::Result<()> {
    if let Ok(bytes) = serde_json::to_vec(value) {
        let bytes = Zeroizing::new(bytes);
        if bytes.len() <= limit {
            return respond(stream, status, Some(JSON), &bytes, false);
        }
    }
    write_problem(stream, Problem::Unavailable)
}

fn write_problem(stream: &mut impl Write, problem: Problem) -> io::Result<()> {
    let (status, body) = match problem {
        Problem::Malformed => ("400 Bad Request", br#"{"error":"invalid request"}"#.as_slice()),
        Problem::Refused => ("404 Not Found", br#"{"error":"unavailable"}"#.as_slice()),
        Problem::LargeBody => ("413 Content Too Large", br#"{"error":"body too large"}"#.as_slice()),
        Problem::LargeHead => ("431 Request Header Fields Too Large", br#"{"error":"headers too large"}"#.as_slice()),
        Problem::CallFull => ("409 Conflict", br#"{"error":"the call is full"}"#.as_slice()),
        Problem::RateLimited => ("429 Too Many Requests", br#"{"error":"try again later"}"#.as_slice()),
        Problem::Unavailable => ("503 Service Unavailable", br#"{"error":"try again later"}"#.as_slice()),
    };
    respond(stream, status, Some(JSON), body, matches!(problem, Problem::RateLimited))
}

/// The page and what it loads. It runs only what is served here, and speaks with nobody else.
fn respond_page(stream: &mut impl Write, content_type: &str, body: &[u8], kept: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nCache-Control: {kept}\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: {PAGE_CSP}\r\nPermissions-Policy: camera=(self), microphone=(self), display-capture=(self)\r\n\
         Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn respond(stream: &mut impl Write, status: &str, content_type: Option<&str>, body: &[u8], retry: bool) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\nContent-Security-Policy: {CSP}\r\n"
    )?;
    if let Some(content_type) = content_type {
        write!(stream, "Content-Type: {content_type}\r\nContent-Length: {}\r\n", body.len())?;
    }
    if retry {
        stream.write_all(b"Retry-After: 5\r\n")?;
    }
    stream.write_all(b"\r\n")?;
    stream.write_all(body)?;
    stream.flush()
}

pub(super) fn serve(
    stream: &mut Stream,
    front: &Front<'_>,
    admit: &mut dyn FnMut(&str) -> bool,
    desk: &Desk<'_>,
    peer: IpAddr,
    wait: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut bytes = Zeroizing::new(vec![0; MAX_HEAD]);
    let mut used = 0;
    // Nothing is said before.
    let mut gate: Option<String> = None;
    let (head, head_len) = loop {
        let count = stream.read(&mut bytes[used..MAX_HEAD])?;
        if front.public && gate.is_none() {
            match gate_in(&bytes[..used + count]) {
                Some(Some(shown)) if admit(shown) => gate = Some(shown.to_owned()),
                None if count > 0 && used + count < MAX_HEAD => {
                    used += count;
                    continue;
                }
                _ => return Err(io::ErrorKind::PermissionDenied.into()),
            }
        }
        if count == 0 {
            return if used == 0 { Ok(()) } else { write_problem(stream, Problem::Malformed) };
        }
        used += count;
        match parse_head(&bytes[..used], front) {
            Ok(Some(parsed)) => break parsed,
            Ok(None) => {}
            Err(problem) => return write_problem(stream, problem),
        }
    };
    let end = head_len + head.body_len;
    // One more than may come, to see that nothing does. A new buffer, so that a longer one leaves no copy behind.
    let mut whole = Zeroizing::new(vec![0; end.max(used) + 1]);
    whole[..used].copy_from_slice(&bytes[..used]);
    let mut bytes = whole;
    while used < end {
        let count = stream.read(&mut bytes[used..=end])?;
        if count == 0 {
            return write_problem(stream, Problem::Malformed);
        }
        used += count;
    }
    if used != end {
        return write_problem(stream, Problem::Malformed);
    }

    match head.route {
        Route::Page(choice) => match desk.page {
            Some(page) => respond_page(stream, "text/html; charset=utf-8", page.index(choice, gate.as_deref()).as_bytes(), "no-store"),
            None => respond(stream, "200 OK", Some("text/html; charset=utf-8"), PAGE.as_bytes(), false),
        },
        Route::File(path) => match desk.page.and_then(|page| page.file(&path)) {
            Some(File { content_type, gzipped }) => {
                stream.sock.set_deadline(Instant::now() + PAGE_DEADLINE);
                // The name of a file changes with what is in it. A public address has the gate in it, and leaves nothing behind.
                let kept = if front.public { "no-store" } else { "max-age=31536000, immutable" };
                respond_page(stream, content_type, gzipped, &format!("{kept}\r\nContent-Encoding: gzip"))
            }
            None => write_problem(stream, Problem::Refused),
        },
        Route::Api(route) => {
            let reply = route.request(&bytes[head_len..end]).and_then(|request| apply(request, desk, peer, wait));
            // The answer has a time of its own: an offer and events take longer than a request may.
            stream.sock.set_deadline(Instant::now() + DEADLINE);
            match reply {
                Ok(Some(reply)) => write_reply(stream, reply),
                Ok(None) => Ok(()),
                Err(problem) => write_problem(stream, problem),
            }
        }
    }
}
