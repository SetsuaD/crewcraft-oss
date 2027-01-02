//! A small, strict HTTPS client for the server's outgoing calls (task T611c, SECURITY-DESIGN.md section 9): an
//! OpenID Connect provider's discovery document and keys, the token exchange, and an external authorizer.
//!
//! Owns: URL checks (https only, no credentials in the URL), connecting with timeouts, TLS through rustls with either
//! the public web roots or a pinned CA bundle (an organization's private CA), an optional client certificate (mutual
//! TLS to an authorizer), one request per connection (`Connection: close`), and reading the answer strictly: a status
//! line, at most `MAX_HEADER_BYTES` of headers, and a body by `Content-Length` or chunked encoding, never larger than
//! the caller's limit. Redirects are not followed; they are an error, so a provider cannot send the server elsewhere.
//! And the start of a web page that somebody else chose (task T579): `page`, which keeps to public addresses and to a time
//! for everything, and says where a redirect leads, for the caller to allow or not.
//! Called by: the server's identity and authorizer code (wiring comes in a later task). Calls: `rustls` (ring), and
//! `webpki-roots` for the public roots.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// The most header bytes read from a response.
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
/// The default body limit.
pub const DEFAULT_MAX_BODY: usize = 256 * 1024;
/// The default time allowed for connecting, and for each read or write.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Only `https://` URLs are used.
    NotHttps,
    /// The URL is not one this client accepts (no host, credentials in it, a bad port, spaces...).
    BadUrl(&'static str),
    /// No address of the host could be reached.
    Connect(io::ErrorKind),
    /// The TLS handshake or connection failed (an untrusted certificate, a refused client certificate...).
    Tls(String),
    Timeout,
    /// The host's name leads only to addresses that are not on the public internet (`Client::page`).
    NotPublic,
    /// The server answered with a redirect; it is not followed.
    Redirect(u16),
    /// The answer is larger than allowed.
    TooLarge,
    /// The answer is not well-formed HTTP; the text names the part.
    Malformed(&'static str),
    /// The certificates or key given to `Client::new` are not usable.
    Config(String),
    /// `Response::ok` on an answer that is not 2xx.
    Status(u16),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotHttps => f.write_str("only https URLs are used"),
            Error::BadUrl(why) => write!(f, "bad URL: {why}"),
            Error::Connect(kind) => write!(f, "could not connect: {kind}"),
            Error::Tls(why) => write!(f, "TLS failed: {why}"),
            Error::Timeout => f.write_str("timed out"),
            Error::NotPublic => f.write_str("the host is not on the public internet"),
            Error::Redirect(status) => write!(f, "redirect ({status}) not followed"),
            Error::TooLarge => f.write_str("the answer is too large"),
            Error::Malformed(what) => write!(f, "malformed answer: {what}"),
            Error::Config(why) => write!(f, "client configuration: {why}"),
            Error::Status(status) => write!(f, "status {status}"),
        }
    }
}

impl std::error::Error for Error {}

/// Which certificate authorities a server's certificate may chain to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Roots {
    /// The public web roots (Mozilla's list, `webpki-roots`).
    Public,
    /// Only the CAs in this PEM bundle (an organization's private CA).
    Pem(Vec<u8>),
}

/// An answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: Option<String>,
    /// A `Retry-After` header given as a number of seconds (a busy or throttling server says when to come back); an
    /// HTTP date or anything else is `None`.
    pub retry_after: Option<Duration>,
    pub body: Vec<u8>,
}

impl Response {
    /// The body of a 2xx answer; any other status is `Error::Status`.
    pub fn ok(self) -> Result<Vec<u8>, Error> {
        if (200..300).contains(&self.status) { Ok(self.body) } else { Err(Error::Status(self.status)) }
    }
}

/// The start of a web page, or where the server says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub status: u16,
    /// A `Location` header, as it was sent.
    pub location: Option<String>,
    pub content_type: Option<String>,
    /// At most as much of the page as the client's body limit.
    pub start: Vec<u8>,
}

/// A client with its TLS settings and limits. Cheap to clone.
#[derive(Clone)]
pub struct Client {
    config: Arc<ClientConfig>,
    timeout: Duration,
    max_body: usize,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").field("timeout", &self.timeout).field("max_body", &self.max_body).finish_non_exhaustive()
    }
}

/// A client certificate chain and its private key, for mutual TLS.
pub type Identity = (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>);

impl Client {
    /// A client trusting `roots`, presenting `identity` when a server asks for a certificate.
    pub fn new(roots: &Roots, identity: Option<Identity>) -> Result<Self, Error> {
        let mut store = RootCertStore::empty();
        match roots {
            Roots::Public => store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
            Roots::Pem(pem) => {
                for cert in CertificateDer::pem_slice_iter(pem) {
                    let cert = cert.map_err(|e| Error::Config(format!("CA bundle: {e}")))?;
                    store.add(cert).map_err(|e| Error::Config(format!("CA bundle: {e}")))?;
                }
                if store.is_empty() {
                    return Err(Error::Config("the CA bundle holds no certificate".into()));
                }
            }
        }
        let builder = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| Error::Config(e.to_string()))?
            .with_root_certificates(store);
        let config = match identity {
            Some((chain, key)) => builder.with_client_auth_cert(chain, key).map_err(|e| Error::Config(e.to_string()))?,
            None => builder.with_no_client_auth(),
        };
        Ok(Self { config: Arc::new(config), timeout: DEFAULT_TIMEOUT, max_body: DEFAULT_MAX_BODY })
    }

    /// The same client with another timeout and body limit.
    pub fn with_limits(mut self, timeout: Duration, max_body: usize) -> Self {
        self.timeout = timeout;
        self.max_body = max_body;
        self
    }

    pub fn get(&self, url: &str) -> Result<Response, Error> {
        self.request("GET", url, &[], None)
    }

    /// GET with extra request headers (for example `Authorization: Bearer ...`). A caller's `Accept` replaces the
    /// default one. Names must be HTTP tokens and values plain text: no line breaks, so a header cannot be smuggled.
    pub fn get_with(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response, Error> {
        self.request("GET", url, headers, None)
    }

    /// POST `body` with `content_type` (for example `application/x-www-form-urlencoded` or `application/json`).
    pub fn post(&self, url: &str, content_type: &str, body: &[u8]) -> Result<Response, Error> {
        self.post_with(url, content_type, &[], body)
    }

    /// POST with extra request headers, under the same rules as `get_with`.
    pub fn post_with(&self, url: &str, content_type: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, Error> {
        if content_type.bytes().any(|b| b == b'\r' || b == b'\n') {
            return Err(Error::BadUrl("content type"));
        }
        self.request("POST", url, headers, Some((content_type, body)))
    }

    /// The start of the web page at `url`, all of it within `total`. Unless `private` hosts are fine too, only addresses on
    /// the public internet are connected to: those the name leads to now, so that no later answer can change it.
    pub fn page(&self, url: &str, private: bool, total: Duration) -> Result<Page, Error> {
        let until = Instant::now() + total;
        let mut stream = self.send("GET", url, &[("Accept", "text/html")], None, Some(Limits { private, until }))?;
        let Answer { status, location, content_type, body, .. } = read_answer(&mut stream, self.max_body, false)?;
        Ok(Page { status, location, content_type, start: body })
    }

    fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: Option<(&str, &[u8])>) -> Result<Response, Error> {
        let mut stream = self.send(method, url, headers, body, None)?;
        let Answer { status, content_type, retry_after, body, .. } = read_answer(&mut stream, self.max_body, true)?;
        Ok(Response { status, content_type, retry_after, body })
    }

    fn send(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, &[u8])>,
        limits: Option<Limits>,
    ) -> Result<StreamOwned<ClientConnection, Until>, Error> {
        let target = Target::parse(url)?;
        for (name, value) in headers {
            let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
            if name.is_empty() || !name.bytes().all(token) {
                return Err(Error::BadUrl("header name"));
            }
            if value.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
                return Err(Error::BadUrl("header value"));
            }
        }
        let tcp = self.connect(&target, limits)?;
        let name = ServerName::try_from(target.host.clone()).map_err(|_| Error::BadUrl("host"))?;
        let connection = ClientConnection::new(Arc::clone(&self.config), name).map_err(|e| Error::Tls(e.to_string()))?;
        let mut stream = StreamOwned::new(connection, Until { tcp, until: limits.map(|limits| limits.until) });

        let mut head = format!("{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: CrewCraft\r\n", target.path, target.authority);
        if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("accept")) {
            head.push_str("Accept: application/json\r\n");
        }
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("Connection: close\r\n");
        if let Some((content_type, bytes)) = body {
            head.push_str(&format!("Content-Type: {content_type}\r\nContent-Length: {}\r\n", bytes.len()));
        }
        head.push_str("\r\n");
        let mut request = head.into_bytes();
        if let Some((_, bytes)) = body {
            request.extend_from_slice(bytes);
        }
        stream.write_all(&request).and_then(|()| stream.flush()).map_err(io_error)?;
        Ok(stream)
    }

    fn connect(&self, target: &Target, limits: Option<Limits>) -> Result<TcpStream, Error> {
        let addrs = (target.host.as_str(), target.port).to_socket_addrs().map_err(|e| Error::Connect(e.kind()))?;
        let mut last = io::ErrorKind::NotFound;
        let mut left_out = false;
        for addr in addrs {
            if let Some(Limits { private, until }) = limits {
                if !private && !is_public(addr.ip()) {
                    left_out = true;
                    continue;
                }
                if Instant::now() >= until {
                    return Err(Error::Timeout);
                }
            }
            match TcpStream::connect_timeout(&addr, self.timeout) {
                Ok(tcp) => {
                    tcp.set_read_timeout(Some(self.timeout)).map_err(|e| Error::Connect(e.kind()))?;
                    tcp.set_write_timeout(Some(self.timeout)).map_err(|e| Error::Connect(e.kind()))?;
                    return Ok(tcp);
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => last = io::ErrorKind::TimedOut,
                Err(e) => last = e.kind(),
            }
        }
        Err(match last {
            io::ErrorKind::TimedOut => Error::Timeout,
            io::ErrorKind::NotFound if left_out => Error::NotPublic,
            kind => Error::Connect(kind),
        })
    }
}

/// The host, in lower case, and the port that `url` names, if this client accepts it.
pub fn site(url: &str) -> Result<(String, u16), Error> {
    Target::parse(url).map(|target| (target.host.to_ascii_lowercase(), target.port))
}

/// Whether `address` is one of the public internet: none of this computer, of a private network, or with another special
/// meaning, also when it is an IPv4 address in an IPv6 one.
pub fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_documentation()
        || a == 0
        || a >= 224
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19)))
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    let [first, second, ..] = address.segments();
    let [.., a, b, c, d] = address.octets();
    // An IPv4 address, as programs and as networks that translate write it.
    if address.to_ipv4_mapped().is_some() || (first == 0x64 && second == 0xff9b && address.octets()[4..12].iter().all(|byte| *byte == 0)) {
        return is_public_v4(Ipv4Addr::new(a, b, c, d));
    }
    // The rest of 2001::/23 and 2002::/16 leads through a tunnel, and 2001:db8::/32 and 3fff::/20 are for documents.
    (0x2000..0x4000).contains(&first) && first != 0x2002 && first != 0x3fff && !(first == 0x2001 && (second < 0x200 || second == 0xdb8))
}

/// What `page` keeps to when it connects.
#[derive(Clone, Copy)]
struct Limits {
    private: bool,
    until: Instant,
}

/// A connection that is read only until a moment, if there is one. It stands below TLS, so that the moment holds for the
/// handshake too, however little comes at a time.
struct Until {
    tcp: TcpStream,
    until: Option<Instant>,
}

impl Read for Until {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.until.is_some_and(|until| Instant::now() >= until) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.tcp.read(buf)
    }
}

impl Write for Until {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

fn io_error(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Error::Timeout,
        io::ErrorKind::InvalidData => Error::Tls(e.to_string()),
        kind => Error::Connect(kind),
    }
}

/// The parts of an https URL this client uses.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    host: String,
    port: u16,
    /// `host` or `host:port` as it goes in the Host header.
    authority: String,
    /// The path and query, starting with `/`.
    path: String,
}

impl Target {
    fn parse(url: &str) -> Result<Self, Error> {
        let rest = url.strip_prefix("https://").ok_or(Error::NotHttps)?;
        if url.bytes().any(|b| !b.is_ascii_graphic()) {
            return Err(Error::BadUrl("characters"));
        }
        let (authority, path) = match rest.find(['/', '?', '#']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let path = path.split('#').next().unwrap_or("/");
        let path = if path.starts_with('?') { format!("/{path}") } else { path.to_owned() };
        if authority.is_empty() {
            return Err(Error::BadUrl("no host"));
        }
        if authority.contains('@') {
            return Err(Error::BadUrl("credentials in the URL"));
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let end = v6.find(']').ok_or(Error::BadUrl("host"))?;
            let port = match &v6[end + 1..] {
                "" => 443,
                p => p.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()).ok_or(Error::BadUrl("port"))?,
            };
            (v6[..end].to_owned(), port)
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_owned(), p.parse::<u16>().map_err(|_| Error::BadUrl("port"))?),
                None => (authority.to_owned(), 443),
            }
        };
        if host.is_empty() || port == 0 {
            return Err(Error::BadUrl("host"));
        }
        Ok(Self { host, port, authority: authority.to_owned(), path })
    }
}

/// What one answer says.
struct Answer {
    status: u16,
    location: Option<String>,
    content_type: Option<String>,
    retry_after: Option<Duration>,
    body: Vec<u8>,
}

/// Read one answer: status line and headers (at most `MAX_HEADER_BYTES`), then the body by `Content-Length` or chunked
/// encoding, at most `max_body` bytes. Without either, the body runs to a clean TLS close. A redirect, or more than
/// `max_body`, is an error when the `whole` answer is wanted; otherwise the redirect is an answer and the rest is left.
fn read_answer(stream: &mut impl Read, max_body: usize, whole: bool) -> Result<Answer, Error> {
    let mut buf = Vec::new();
    let header_end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(Error::Malformed("headers too long"));
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).map_err(io_error)?;
        if n == 0 {
            return Err(Error::Malformed("closed before the headers ended"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    if header_end > MAX_HEADER_BYTES {
        return Err(Error::Malformed("headers too long"));
    }
    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| Error::Malformed("headers are not text"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or(Error::Malformed("status line"))?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(Error::Malformed("status line"));
    }
    let status = parts.next().and_then(|s| (s.len() == 3).then(|| s.parse::<u16>().ok()).flatten()).ok_or(Error::Malformed("status"))?;
    let (mut length, mut chunked, mut content_type, mut retry_after, mut location) = (None::<usize>, false, None, None, None);
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Error::Malformed("header line"))?;
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => {
                let n = value.parse::<usize>().map_err(|_| Error::Malformed("content-length"))?;
                if length.is_some_and(|l| l != n) {
                    return Err(Error::Malformed("conflicting content-length"));
                }
                length = Some(n);
            }
            "transfer-encoding" => {
                if !value.eq_ignore_ascii_case("chunked") {
                    return Err(Error::Malformed("transfer-encoding"));
                }
                chunked = true;
            }
            "content-type" => content_type = Some(value.to_owned()),
            "location" => location = Some(value.to_owned()),
            "retry-after" => {
                retry_after = (!value.is_empty() && value.len() <= 9 && value.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| value.parse::<u64>().ok())
                    .flatten()
                    .map(Duration::from_secs)
            }
            _ => {}
        }
    }
    if (300..400).contains(&status) {
        let answer = Answer { status, location, content_type, retry_after, body: Vec::new() };
        return if whole { Err(Error::Redirect(status)) } else { Ok(answer) };
    }
    if chunked && length.is_some() {
        return Err(Error::Malformed("both content-length and chunked"));
    }
    let mut rest = Rest { pre: buf[header_end + 4..].to_vec(), pos: 0, stream };
    let body = if chunked {
        read_chunked(&mut rest, max_body, whole)?
    } else if let Some(n) = length {
        if whole && n > max_body {
            return Err(Error::TooLarge);
        }
        let mut body = vec![0u8; n.min(max_body)];
        rest.read_exact(&mut body)
            .map_err(|e| if e.kind() == io::ErrorKind::UnexpectedEof { Error::Malformed("body shorter than content-length") } else { io_error(e) })?;
        body
    } else {
        let mut body = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = rest.read(&mut chunk).map_err(io_error)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
            if body.len() > max_body {
                if whole {
                    return Err(Error::TooLarge);
                }
                body.truncate(max_body);
                break;
            }
        }
        body
    };
    Ok(Answer { status, location, content_type, retry_after, body })
}

fn read_chunked(rest: &mut impl Read, max_body: usize, whole: bool) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    loop {
        let line = read_line(rest)?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| Error::Malformed("chunk size"))?;
        if size == 0 {
            // Trailers, if any, end with an empty line.
            while !read_line(rest)?.is_empty() {}
            return Ok(body);
        }
        let last = body.len().saturating_add(size) > max_body;
        if last && whole {
            return Err(Error::TooLarge);
        }
        let start = body.len();
        body.resize(if last { max_body } else { start + size }, 0);
        rest.read_exact(&mut body[start..]).map_err(|_| Error::Malformed("chunk shorter than its size"))?;
        if last {
            return Ok(body);
        }
        if !read_line(rest)?.is_empty() {
            return Err(Error::Malformed("chunk not followed by CRLF"));
        }
    }
}

fn read_line(rest: &mut impl Read) -> Result<String, Error> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = rest.read(&mut byte).map_err(io_error)?;
        if n == 0 {
            return Err(Error::Malformed("closed inside a chunked body"));
        }
        if byte[0] == b'\n' {
            if line.last() != Some(&b'\r') {
                return Err(Error::Malformed("bare LF"));
            }
            line.pop();
            return String::from_utf8(line).map_err(|_| Error::Malformed("chunk line"));
        }
        line.push(byte[0]);
        if line.len() > 1024 {
            return Err(Error::Malformed("chunk line too long"));
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The bytes already read past the headers, then the stream.
struct Rest<'a, R: Read> {
    pre: Vec<u8>,
    pos: usize,
    stream: &'a mut R,
}

impl<R: Read> Read for Rest<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.pre.len() {
            let n = out.len().min(self.pre.len() - self.pos);
            out[..n].copy_from_slice(&self.pre[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.stream.read(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{Client, Error, Roots, Target};

    #[test]
    fn extra_headers_are_checked_before_connecting() {
        let client = Client::new(&Roots::Public, None).unwrap_or_else(|e| panic!("{e}"));
        for name in ["X\r\nInjected", "", "Bad Name", "X:Y"] {
            assert_eq!(client.get_with("https://127.0.0.1:9/", &[(name, "v")]).err(), Some(Error::BadUrl("header name")), "{name:?}");
        }
        let smuggled = client.get_with("https://127.0.0.1:9/", &[("Authorization", "Bearer a\r\nInjected: 1")]);
        assert_eq!(smuggled.err(), Some(Error::BadUrl("header value")));
    }

    #[test]
    fn urls_are_checked() {
        let t = Target::parse("https://id.example.org/application/o/chat/.well-known/openid-configuration").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.host.as_str(), t.port, t.authority.as_str()), ("id.example.org", 443, "id.example.org"));
        assert_eq!(t.path, "/application/o/chat/.well-known/openid-configuration");
        let t = Target::parse("https://127.0.0.1:8443?x=1#frag").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.host.as_str(), t.port, t.path.as_str()), ("127.0.0.1", 8443, "/?x=1"));
        let t = Target::parse("https://[::1]:9443/a").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.host.as_str(), t.port), ("::1", 9443));
        assert_eq!(Target::parse("http://id.example.org/"), Err(Error::NotHttps));
        for bad in [
            "https://",
            "https:///path",
            "https://user:pw@example.org/",
            "https://id.example.org:0/",
            "https://id.example.org:x/",
            "https://id.example.org/a b",
        ] {
            assert!(matches!(Target::parse(bad), Err(Error::BadUrl(_))), "{bad}");
        }
    }
}
