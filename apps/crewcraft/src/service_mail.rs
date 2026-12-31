//! Emails into a room (task T636): `crewcraft service mail`. A room gets an address of its own, and what its named senders
//! write to it is posted there, with the files.
//!
//! Owns: the addresses a service has (`mail.json` in its store folder), and taking mail from a mail server (RFC 5321).
//! Called by `main`. Calls `mail_text` (what a mail says), `service_desk` (the connections, and what is noted) and
//! `service_cli` (posting over the service's own connection).
//!
//! The chat server has no part in it. This runs where the service is enrolled, behind the mail server that already receives
//! for the domain and turns away forged and unwanted mail: only that server's addresses may connect, and a mail that arrives
//! here is believed to be from who it says. It sends no mail itself, so nothing can be passed on through it.
//!
//! A mail is taken only once it is posted. When that cannot be now, the mail server is told so and sends it again, and a
//! mail that comes twice is there once, by its Message-ID.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::mail_text;
use crate::service_cli::{self, E_BAD_FILE, E_BAD_TEXT, E_CONFLICT, E_NO_STORAGE, E_NO_SUCH_ROOM, E_NOT_ALLOWED, E_OVER_QUOTA, ServiceError};
pub use crate::service_desk::Note;
use crate::service_desk::{self, Desk, Timed};
use crate::service_link::LinkError;
use crate::unsent_file;

/// The file in the store folder.
const FILE: &str = "mail.json";
/// The most addresses of one service, and the most senders of one.
pub const MAX_ADDRESSES: usize = 200;
const MAX_SENDERS: usize = 100;
/// The longest name of an address, and the longest sender.
const MAX_NAME: usize = 64;
const MAX_SENDER: usize = 254;
/// The largest mail: files of 25 MB, as they are written in a mail.
pub const MAX_MAIL: usize = 36 * 1024 * 1024;
/// The longest line of a command (RFC 5321 has 512, and a few more for what comes after an address).
const MAX_LINE: u64 = 2048;
/// How long a connection may take to send all it sends, and to take an answer.
const ARRIVES: Duration = Duration::from_secs(300);
const TAKES: Duration = Duration::from_secs(30);
/// The most connections at one time: each may hold a whole mail.
const MAX_AT_ONCE: usize = 4;
/// The most commands that do not work before the connection is closed.
const MAX_WRONG: usize = 20;

/// An address whose mail is posted into one room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    /// What stands before the `@`, in lower case. What stands after it is the mail server's business.
    pub name: String,
    pub room: String,
    /// Who may write to it, in lower case: `jo@example.org`, or `@example.org` for everybody there.
    pub senders: Vec<String>,
}

/// Why nothing was done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailError {
    Service(ServiceError),
    /// The file is there and could not be read, or is not one.
    File(io::ErrorKind),
    NotKept(io::ErrorKind),
    BadName,
    BadRoom,
    BadSender,
    Taken,
    TooMany,
    NoneOfThatName,
    /// Others could reach that address, and none was named that may.
    NotLocal,
    Listen(io::ErrorKind),
}

impl fmt::Display for MailError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(error) => error.fmt(f),
            Self::File(kind) => write!(f, "{FILE} in the store folder could not be read ({kind})"),
            Self::NotKept(kind) => write!(f, "{FILE} in the store folder could not be written ({kind}); nothing changed"),
            Self::BadName => write!(f, "name what stands before the @: 1 to {MAX_NAME} letters, digits, -, _ and ."),
            Self::BadRoom => f.write_str("name the room by its short name, as crewcraft service rooms prints it"),
            Self::BadSender => {
                write!(f, "say who may write to it, 1 to {MAX_SENDERS} times: --from jo@example.org, or --from @example.org for everybody there")
            }
            Self::Taken => f.write_str("there is an address of that name; remove it first, or choose another name"),
            Self::TooMany => write!(f, "a service has {MAX_ADDRESSES} addresses at most"),
            Self::NoneOfThatName => f.write_str("there is no address of that name"),
            Self::NotLocal => f.write_str(
                "others could reach that address. Listen on 127.0.0.1, or name each mail server that may connect with --from-server and its number",
            ),
            Self::Listen(kind) => write!(f, "that address could not be listened on ({kind})"),
        }
    }
}

impl std::error::Error for MailError {}

impl Mailbox {
    fn takes_from(&self, address: &str) -> bool {
        let host = address.find('@').map(|at| &address[at..]);
        self.senders.iter().any(|sender| sender == address || Some(sender.as_str()) == host)
    }
}

/// The addresses of the service whose record is in `store_dir`, by name.
pub fn list(store_dir: &Path) -> Result<Vec<Mailbox>, MailError> {
    if !store_dir.is_dir() {
        return Err(MailError::Service(ServiceError::NoStore));
    }
    let Some(kept) = service_desk::kept(store_dir, FILE).map_err(MailError::File)? else { return Ok(Vec::new()) };
    let read = |one: &Value| {
        let text = |field: &str| one.get(field)?.as_str().map(str::to_owned);
        let senders = one.get("from")?.as_array()?.iter().map(|sender| sender.as_str().map(str::to_owned)).collect::<Option<_>>()?;
        Some(Mailbox { name: text("name")?, room: text("room")?, senders })
    };
    let all = kept.get("addresses").and_then(Value::as_array).and_then(|all| all.iter().map(read).collect());
    all.ok_or(MailError::File(io::ErrorKind::InvalidData))
}

fn keep(store_dir: &Path, boxes: &[Mailbox]) -> Result<(), MailError> {
    let one = |mailbox: &Mailbox| json!({ "name": mailbox.name, "room": mailbox.room, "from": mailbox.senders });
    let text = json!({ "addresses": boxes.iter().map(one).collect::<Vec<_>>() }).to_string();
    unsent_file::replace(store_dir, FILE, text.as_bytes()).map_err(|error| MailError::NotKept(error.kind()))
}

/// Make the address `name`, whose mail from `senders` is posted in `room`.
pub fn add(store_dir: &Path, name: &str, room: &str, senders: &[String]) -> Result<(), MailError> {
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.');
    if !(1..=MAX_NAME).contains(&name.len()) || !name.bytes().all(is_name) {
        return Err(MailError::BadName);
    }
    if room.is_empty() || room.len() > crewcraft_proto::message::MAX_NAME || room.chars().any(|c| c.is_control() || c == ' ') {
        return Err(MailError::BadRoom);
    }
    let is_sender = |sender: &String| {
        let host = sender.split_once('@').map(|(_, host)| host).unwrap_or_default();
        sender.len() <= MAX_SENDER && !host.is_empty() && !host.contains('@') && !sender.contains(|c: char| c.is_whitespace() || c.is_control())
    };
    if !(1..=MAX_SENDERS).contains(&senders.len()) || !senders.iter().all(is_sender) {
        return Err(MailError::BadSender);
    }
    let name = name.to_ascii_lowercase();
    let mut boxes = list(store_dir)?;
    if boxes.iter().any(|mailbox| mailbox.name == name) {
        return Err(MailError::Taken);
    }
    if boxes.len() >= MAX_ADDRESSES {
        return Err(MailError::TooMany);
    }
    boxes.push(Mailbox { name, room: room.to_owned(), senders: senders.iter().map(|sender| sender.to_ascii_lowercase()).collect() });
    boxes.sort_by(|one, other| one.name.cmp(&other.name));
    keep(store_dir, &boxes)
}

/// Take back the address called `name`: mail to it is refused from here on, also where it is listened for now.
pub fn remove(store_dir: &Path, name: &str) -> Result<(), MailError> {
    let mut boxes = list(store_dir)?;
    let before = boxes.len();
    boxes.retain(|mailbox| !mailbox.name.eq_ignore_ascii_case(name));
    if boxes.len() == before {
        return Err(MailError::NoneOfThatName);
    }
    keep(store_dir, &boxes)
}

/// Whether `address` may be listened on: only this computer reaches it, or `servers` says who else may connect.
pub fn listen(address: SocketAddr, servers: &[IpAddr]) -> Result<TcpListener, MailError> {
    if !address.ip().is_loopback() && servers.is_empty() {
        return Err(MailError::NotLocal);
    }
    TcpListener::bind(address).map_err(|error| MailError::Listen(error.kind()))
}

/// Post the mail that this computer and `servers` bring to `listener` for the addresses of the service whose record is in
/// `store_dir`, until the program is stopped. `timeout` bounds each step of a post.
pub fn serve(listener: &TcpListener, servers: Vec<IpAddr>, store_dir: &Path, timeout: Duration, note: impl Fn(Note) + Send + Sync + 'static) {
    Desk::new(store_dir, timeout, note).serve(listener, MAX_AT_ONCE, move |desk, stream| {
        let Ok(peer) = stream.peer_addr().map(|peer| peer.ip()) else { return };
        if may_connect(peer, &servers) {
            // It was closed in the middle: what was not answered is sent again.
            let _ = Taking { desk, stream }.talk();
        } else {
            desk.note(Note::Unread(format!("{peer} is not one of the mail servers that may connect")));
        }
    });
}

/// Whether `peer` is this computer or one of `servers`. A listener for both kinds of numbers shows an IPv4 one as IPv6.
fn may_connect(peer: IpAddr, servers: &[IpAddr]) -> bool {
    let peer = peer.to_canonical();
    peer.is_loopback() || servers.iter().any(|server| server.to_canonical() == peer)
}

/// Mail from one connection.
struct Taking<'a> {
    desk: &'a Desk,
    stream: &'a TcpStream,
}

const TAKEN: &str = "250 2.0.0 Posted";
const NOT_NOW: &str = "451 4.3.0 It cannot be posted now, send it again later";

impl Taking<'_> {
    fn say(&self, line: &str) -> io::Result<()> {
        let mut to = self.stream;
        to.write_all(format!("{line}\r\n").as_bytes())
    }

    fn talk(&self) -> io::Result<()> {
        self.stream.set_write_timeout(Some(TAKES))?;
        let mut from = BufReader::new(Timed::new(self.stream, ARRIVES));
        self.say("220 CrewCraft takes mail for its rooms")?;
        // Who the mail being sent is for, once it was begun.
        let (mut begun, mut to): (bool, Option<Mailbox>) = (false, None);
        let mut wrong = 0;
        while let Some(line) = command(&mut from)? {
            let (verb, rest) = line.split_once(' ').unwrap_or((&line, ""));
            match verb.to_ascii_uppercase().as_str() {
                "EHLO" => {
                    (begun, to) = (false, None);
                    self.say(&format!("250-CrewCraft\r\n250-SIZE {MAX_MAIL}\r\n250-8BITMIME\r\n250-ENHANCEDSTATUSCODES\r\n250 PIPELINING"))?;
                }
                "HELO" => {
                    (begun, to) = (false, None);
                    self.say("250 CrewCraft")?;
                }
                "MAIL" if after(rest, "FROM:").is_some() && !begun => {
                    let size = rest.split(' ').filter_map(|word| after(word, "SIZE=")).find_map(|size| size.parse::<u64>().ok());
                    if size.is_some_and(|size| size > MAX_MAIL as u64) {
                        self.say("552 5.3.4 That is too large")?;
                    } else {
                        begun = true;
                        self.say("250 2.1.0 Go on")?;
                    }
                }
                // One address for each mail, so that each has an answer of its own: a mail server sends it again for the others.
                "RCPT" if to.is_some() => self.say("452 4.5.3 One address at a time")?,
                "RCPT" if begun && after(rest, "TO:").is_some() => match self.mailbox(after(rest, "TO:").unwrap_or_default()) {
                    Ok(mailbox) => {
                        to = Some(mailbox);
                        self.say("250 2.1.5 Go on")?;
                    }
                    Err(answer) => self.say(answer)?,
                },
                "DATA" if to.is_some() => {
                    self.say("354 Go on, and end with a dot on a line of its own")?;
                    let mail = mail(&mut from)?;
                    let answer = match (to.take(), mail) {
                        (Some(mailbox), Some(mail)) => self.post(&mailbox, &mail),
                        (Some(mailbox), None) => self.refuse(&mailbox.name, "552 5.3.4 That is too large", "a mail was too large"),
                        (None, _) => NOT_NOW,
                    };
                    begun = false;
                    self.say(answer)?;
                }
                "RSET" => {
                    (begun, to) = (false, None);
                    self.say("250 2.0.0 Forgotten")?;
                }
                "NOOP" => self.say("250 2.0.0 Here")?,
                "QUIT" => return self.say("221 2.0.0 Goodbye"),
                verb => {
                    wrong += 1;
                    if wrong > MAX_WRONG {
                        return self.say("421 4.7.0 Too much of that");
                    }
                    let known = matches!(verb, "MAIL" | "RCPT" | "DATA");
                    self.say(if known { "503 5.5.1 Not now" } else { "502 5.5.1 Not here" })?;
                }
            }
        }
        Ok(())
    }

    /// The mailbox of `path`, such as `<alerts@example.org>`, or what is answered instead.
    fn mailbox(&self, path: &str) -> Result<Mailbox, &'static str> {
        let path = path.trim_start().strip_prefix('<').and_then(|path| path.split_once('>')).map_or(path, |(path, _)| path);
        let name = path.split('@').next().unwrap_or_default();
        match list(&self.desk.store) {
            Ok(boxes) => boxes.into_iter().find(|mailbox| mailbox.name.eq_ignore_ascii_case(name)).ok_or_else(|| {
                let shown: String = name.chars().filter(char::is_ascii_graphic).take(MAX_NAME).collect();
                self.refuse(&shown, "550 5.1.1 There is no such address", "there is no address of that name")
            }),
            Err(error) => {
                self.desk.note(Note::Unread(error.to_string()));
                Err(NOT_NOW)
            }
        }
    }

    fn refuse(&self, name: &str, answer: &'static str, why: &str) -> &'static str {
        self.desk.note(Note::Used(name.to_owned(), Err(why.to_owned())));
        answer
    }

    /// Post `mail` in the room of `mailbox`, and what the mail server is told.
    fn post(&self, mailbox: &Mailbox, mail: &[u8]) -> &'static str {
        let Some(sender) = mail_text::sender(mail).filter(|sender| mailbox.takes_from(&sender.address)) else {
            return self.refuse(&mailbox.name, "550 5.7.1 This address takes no mail from you", "a mail was from somebody who may not write to it");
        };
        // The chat server keeps what was posted by room, so that a mail to the addresses of two rooms is in both.
        let id = mail_text::id(mail).map_or_else(|| Sha256::digest(mail).to_vec(), String::into_bytes);
        let key: String = Sha256::new_with_prefix(b"mail ").chain_update(id).finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        let send = |with_files: bool| {
            let (text, files) = mail_text::message(mail, &sender, with_files);
            service_cli::post_attached_keeping(&self.desk.store, &mailbox.room, &key, &text, &files, self.desk.timeout)
        };
        let posted = {
            let _one = self.desk.alone();
            match send(true) {
                Err(ServiceError::NotPosted(E_OVER_QUOTA | E_NO_STORAGE | E_BAD_FILE)) => send(false),
                posted => posted,
            }
        };
        match posted {
            Ok((posted, certificate)) => {
                self.desk.note(Note::Used(mailbox.name.clone(), Ok(posted)));
                self.desk.note_certificate(certificate);
                TAKEN
            }
            // This mail is there, by its Message-ID, with other words: such as without the files that had no room then.
            Err(ServiceError::NotPosted(E_CONFLICT)) => {
                self.refuse(&mailbox.name, TAKEN, "a mail with that Message-ID was there, so this one was dropped")
            }
            Err(error) => {
                let answer = match error {
                    ServiceError::NotPosted(E_NO_SUCH_ROOM | E_NOT_ALLOWED) => "550 5.2.1 The room takes no messages from here",
                    ServiceError::NotPosted(E_BAD_TEXT) | ServiceError::Link(LinkError::Unsendable) => "554 5.6.0 It is no message for a room",
                    // What the chat server is, and why it does not answer, is for the log and not for the sender.
                    _ => NOT_NOW,
                };
                self.refuse(&mailbox.name, answer, &error.to_string())
            }
        }
    }
}

/// What comes after `start` in `text`, in any case.
fn after<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    text.get(..start.len()).filter(|there| there.eq_ignore_ascii_case(start)).map(|_| &text[start.len()..])
}

/// The next command. None when there is no other, or it is longer than one is.
fn command(from: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    from.take(MAX_LINE).read_until(b'\n', &mut line)?;
    Ok(line.strip_suffix(b"\n").map(|line| String::from_utf8_lossy(line.trim_ascii_end()).into_owned()))
}

/// A mail, up to the dot that ends it. None when it was too large, once all of it came.
///
/// The end is only what RFC 5321 says it is, a dot between two CR LF: were less taken for it, a mail could hold the
/// commands of another one, which the mail server in front never looked at.
fn mail(from: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let (mut mail, mut came, mut starts, mut too_large) = (Vec::new(), 0, true, false);
    loop {
        let start = mail.len();
        came += from.take(64 * 1024).read_until(b'\n', &mut mail)?;
        let line = &mail[start..];
        if line.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if starts && line == b".\r\n" {
            mail.truncate(start);
            return Ok((!too_large).then_some(mail));
        }
        if starts && line[0] == b'.' {
            mail.remove(start);
        }
        starts = mail.ends_with(b"\r\n");
        if came > MAX_MAIL {
            too_large = true;
            // No more than is needed to see its end.
            mail = mail.split_off(mail.len().saturating_sub(1));
        }
        if came > MAX_MAIL * 4 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computer_and_the_named_servers_connect() {
        let servers = ["192.0.2.25".parse().unwrap(), "2001:db8::25".parse().unwrap()];
        let may = |peer: &str| may_connect(peer.parse().unwrap(), &servers);
        assert!(["127.0.0.1", "::1", "::ffff:127.0.0.1", "192.0.2.25", "::ffff:192.0.2.25", "2001:db8::25"].into_iter().all(may));
        assert!(!["192.0.2.26", "::ffff:192.0.2.26", "2001:db8::26"].into_iter().any(may));
    }

    #[test]
    fn a_mail_ends_at_its_dot_and_nowhere_else() {
        let read = |bytes: &[u8]| {
            let mut from = BufReader::with_capacity(3, bytes);
            let taken = mail(&mut from).map_err(|error| error.kind());
            let mut rest = String::new();
            from.read_to_string(&mut rest).unwrap();
            (taken, rest)
        };
        assert_eq!(read(b"a\r\n..b\r\n.c\r\n.\r\nQUIT\r\n"), (Ok(Some(b"a\r\n.b\r\nc\r\n".to_vec())), "QUIT\r\n".to_owned()));
        assert_eq!(read(b".\r\nQUIT"), (Ok(Some(Vec::new())), "QUIT".to_owned()));
        let smuggled = b"a\n.\nMAIL\r\n.\nRCPT\n.\r\nDATA\r.\r\nx\r\n";
        assert_eq!(
            read(&[smuggled.as_slice(), b".\r\n"].concat()),
            (Ok(Some([b"a\n.\nMAIL\r\n\nRCPT\n.\r\nDATA\r.\r\nx\r\n".as_slice()].concat())), String::new())
        );
        assert_eq!(read(b"a\r\n.").0, Err(io::ErrorKind::UnexpectedEof));
        let large = [vec![b'x'; MAX_MAIL], b"\r\n.\r\nQUIT".to_vec()].concat();
        assert_eq!(read(&large), (Ok(None), "QUIT".to_owned()));
    }
}
