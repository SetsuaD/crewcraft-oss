//! Reading a request and writing its answer, as HTTP/1.1 has them. Strict: what is not plainly one request is refused, and
//! everything has a limit. Used by this crate's server, and by the app's listener for webhooks (task T564).

use std::io::{self, BufRead, Read, Write};

use crate::tree::Contents;

/// The most bytes of a request before its body.
pub const MAX_HEAD: usize = 16 * 1024;
/// The most bytes of a line that says how long a chunk is.
const MAX_CHUNK_LINE: usize = 256;

/// What a request says before its body.
pub struct Head {
    pub method: String,
    pub target: String,
    headers: Vec<(String, String)>,
    /// Whether the connection is used again afterwards.
    pub keeps: bool,
}

/// A request that cannot be read: the status to refuse it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bad(pub u16);

impl Head {
    /// The one header called `name`; `None` when there is none, or more than one.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut all = self.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case(name));
        all.next().filter(|_| all.next().is_none()).map(|(_, value)| value.as_str())
    }

    /// Whether there is a header whose name starts with `start`.
    pub fn has(&self, start: &str) -> bool {
        self.headers.iter().any(|(key, _)| key.get(..start.len()).is_some_and(|key| key.eq_ignore_ascii_case(start)))
    }
}

/// The next line without its end, `left` counting down what the whole head may still have. `None` at the end of the stream.
fn line(from: &mut impl BufRead, left: &mut usize) -> io::Result<Result<Option<String>, Bad>> {
    let mut bytes = Vec::new();
    let read = from.by_ref().take(*left as u64).read_until(b'\n', &mut bytes)?;
    if read == 0 && *left > 0 {
        return Ok(Ok(None));
    }
    *left -= read;
    let Some(text) = bytes.strip_suffix(b"\n") else { return Ok(Err(Bad(if *left == 0 { 431 } else { 400 }))) };
    let text = text.strip_suffix(b"\r").unwrap_or(text);
    let plain = |text: &str| !text.chars().any(|letter| letter.is_control() && letter != '\t');
    Ok(String::from_utf8(text.to_vec()).ok().filter(|text| plain(text)).map(Some).ok_or(Bad(400)))
}

/// The head of the next request. `None` when no other one comes.
pub fn read_head(from: &mut impl BufRead) -> io::Result<Result<Option<Head>, Bad>> {
    let mut left = MAX_HEAD;
    let first = match line(from, &mut left)? {
        Ok(Some(first)) => first,
        Ok(None) => return Ok(Ok(None)),
        Err(bad) => return Ok(Err(bad)),
    };
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Ok(Err(Bad(400)));
    };
    let is_word = !method.is_empty() && method.bytes().all(|byte| byte.is_ascii_uppercase());
    if !is_word || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Ok(Err(Bad(if is_word { 505 } else { 400 })));
    }
    let mut headers = Vec::new();
    loop {
        let header = match line(from, &mut left)? {
            Ok(Some(header)) => header,
            Ok(None) => return Ok(Err(Bad(400))),
            Err(bad) => return Ok(Err(bad)),
        };
        if header.is_empty() {
            break;
        }
        match header.split_once(':') {
            Some((key, value)) if !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_graphic()) => {
                headers.push((key.to_owned(), value.trim().to_owned()));
            }
            _ => return Ok(Err(Bad(400))),
        }
    }
    let mut head = Head { method: method.to_owned(), target: target.to_owned(), headers, keeps: false };
    let closes = |head: &Head| head.header("Connection").is_some_and(|value| value.to_ascii_lowercase().contains("close"));
    head.keeps = version == "HTTP/1.1" && !closes(&head);
    Ok(Ok(Some(head)))
}

/// How much of a body is still to come.
enum Left {
    Bytes(u64),
    /// In chunks: of this one so much, and whether one was read before it.
    Chunk(u64, bool),
    Nothing,
}

/// The body of a request, which ends where it ends.
pub struct Body<'a, R> {
    from: &'a mut R,
    left: Left,
}

impl<'a, R: BufRead> Body<'a, R> {
    /// The body that follows `head`; refused when its length is not plainly said.
    pub fn of(head: &Head, from: &'a mut R) -> Result<Self, Bad> {
        let left = match (head.header("Transfer-Encoding"), head.header("Content-Length")) {
            (None, None) if head.has("Transfer-Encoding") || head.has("Content-Length") => return Err(Bad(400)),
            (None, None) => Left::Nothing,
            (None, Some(length)) if !length.is_empty() && length.bytes().all(|byte| byte.is_ascii_digit()) => {
                Left::Bytes(length.parse().map_err(|_| Bad(413))?)
            }
            (Some(encoding), None) if encoding.eq_ignore_ascii_case("chunked") => Left::Chunk(0, false),
            _ => return Err(Bad(400)),
        };
        Ok(Self { from, left })
    }

    /// Whether nothing more comes.
    pub fn is_over(&self) -> bool {
        matches!(self.left, Left::Nothing | Left::Bytes(0))
    }

    /// How long it says it is.
    pub fn length(&self) -> Option<u64> {
        match self.left {
            Left::Bytes(length) => Some(length),
            Left::Nothing => Some(0),
            Left::Chunk(..) => None,
        }
    }

    fn next_chunk(&mut self, after_one: bool) -> io::Result<()> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        let next = |from: &mut R| {
            let mut left = MAX_CHUNK_LINE;
            line(from, &mut left)?.ok().flatten().ok_or_else(bad)
        };
        if after_one && !next(self.from)?.is_empty() {
            return Err(bad());
        }
        let size = next(self.from)?;
        let size = size.split(';').next().unwrap_or_default().trim();
        let is_number = (1..=15).contains(&size.len()) && size.bytes().all(|byte| byte.is_ascii_hexdigit());
        let size = u64::from_str_radix(size, 16).ok().filter(|_| is_number).ok_or_else(bad)?;
        self.left = if size == 0 { Left::Nothing } else { Left::Chunk(size, true) };
        // What may stand after the last one says nothing we use.
        for _ in 0..if size == 0 { 32 } else { 0 } {
            if next(self.from)?.is_empty() {
                return Ok(());
            }
        }
        if size == 0 { Err(bad()) } else { Ok(()) }
    }
}

impl<R: BufRead> Read for Body<'_, R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if let Left::Chunk(0, after_one) = self.left {
            self.next_chunk(after_one)?;
        }
        let (Left::Bytes(left) | Left::Chunk(left, _)) = &mut self.left else { return Ok(0) };
        let most = usize::try_from(*left).unwrap_or(usize::MAX).min(into.len());
        if most == 0 {
            return Ok(0);
        }
        let read = self.from.read(&mut into[..most])?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        *left -= read as u64;
        Ok(read)
    }
}

pub(crate) enum Says {
    Nothing,
    Text(String),
    /// Nothing, though a file of this size would come.
    Size(u64),
    /// So many bytes from where it stands.
    File(Box<dyn Contents>, u64),
}

/// What is answered to a request.
pub struct Answer {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) says: Says,
}

impl Answer {
    /// Nothing but this status.
    pub fn only(status: u16) -> Self {
        Self { status, headers: Vec::new(), says: Says::Nothing }
    }

    /// `text`, which is JSON.
    pub fn json(status: u16, text: String) -> Self {
        Self { status, headers: vec![("Content-Type", "application/json".to_owned())], says: Says::Text(text) }
    }

    pub(crate) fn xml(status: u16, text: String) -> Self {
        let headers = vec![("Content-Type", "application/xml; charset=\"utf-8\"".to_owned())];
        Self { status, headers, says: Says::Text(text) }
    }

    /// With one more header.
    pub fn with(mut self, header: &'static str, value: String) -> Self {
        self.headers.push((header, value));
        self
    }

    /// Write it; `whole` is false when only its head was asked for.
    pub fn write(self, to: &mut impl Write, keeps: bool, whole: bool) -> io::Result<()> {
        let length = match &self.says {
            Says::Nothing => 0,
            Says::Text(text) => text.len() as u64,
            Says::Size(size) | Says::File(_, size) => *size,
        };
        let mut head = format!("HTTP/1.1 {} {}\r\n", self.status, words(self.status));
        for (key, value) in &self.headers {
            head.push_str(&format!("{key}: {value}\r\n"));
        }
        // An answer without a body says so by its number.
        if !matches!(self.status, 204 | 304) {
            head.push_str(&format!("Content-Length: {length}\r\n"));
        }
        head.push_str("Cache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\n");
        head.push_str(if keeps { "\r\n" } else { "Connection: close\r\n\r\n" });
        to.write_all(head.as_bytes())?;
        match self.says {
            _ if !whole => {}
            Says::Nothing | Says::Size(_) => {}
            Says::Text(text) => to.write_all(text.as_bytes())?,
            Says::File(contents, size) => {
                if io::copy(&mut contents.take(size), to)? < size {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
        to.flush()
    }
}

pub(crate) fn words(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        423 => "Locked",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        507 => "Insufficient Storage",
        _ => "Error",
    }
}
