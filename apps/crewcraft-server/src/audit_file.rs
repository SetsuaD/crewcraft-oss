//! The server's audit log on disk (task T611l): administrative actions taken with the command line, as the
//! tamper-evident hash chain of `crewcraft_server_core::audit` (T125), one line per entry in `audit.log` in the data
//! directory, appended and synced, never rewritten.
//!
//! Owns: the file format (`seq TAB at_ms TAB prev_hex TAB hash_hex TAB actor TAB action`), reading it back with the
//! chain checked, appending entries (`Writer`), and the one writer a running server shares (`Audit`, task T620k).
//! Does not own: what an action is (the commands in `main.rs`, `service_admin`).
//!
//! `Writer` reads and checks the whole log once, when it is opened, and then keeps the head of the chain, so an entry
//! costs one write however long the log is. Only one process writes at a time: whoever holds the data directory. A
//! file that is not as long as the writer left it was changed by something else, and nothing more is added to it.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crewcraft_server_core::admin::action_text;
use crewcraft_server_core::audit::{Entry, MAX_FIELD, entry_hash, verify};

/// The audit log's file name in the data directory.
pub const AUDIT_FILE: &str = "audit.log";

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// A field fit for the log: 1 to `MAX_FIELD` bytes, no tab, line break or other control character.
fn fit(field: &str) -> bool {
    !field.is_empty() && field.len() <= MAX_FIELD && !field.chars().any(char::is_control)
}

/// Every entry of `dir`'s audit log, in order, with the hash chain checked: a changed, removed or reordered entry is an
/// error that names its line. No log yet is an empty list.
pub fn read(dir: &Path) -> io::Result<Vec<Entry>> {
    parse(&text_of(dir)?)
}

/// The log as it is on disk; empty when there is none yet.
fn text_of(dir: &Path) -> io::Result<String> {
    match fs::read_to_string(dir.join(AUDIT_FILE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

fn parse(text: &str) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let bad = || invalid(format!("{AUDIT_FILE} line {} is not an audit entry", n + 1));
        let parts: Vec<&str> = line.splitn(6, '\t').collect();
        let [seq, at_ms, prev, hash, actor, action] = parts.as_slice() else { return Err(bad()) };
        entries.push(Entry {
            seq: seq.parse().map_err(|_| bad())?,
            at_ms: at_ms.parse().map_err(|_| bad())?,
            prev: unhex(prev).ok_or_else(bad)?,
            hash: unhex(hash).ok_or_else(bad)?,
            actor: (*actor).to_owned(),
            action: (*action).to_owned(),
        });
    }
    verify(&entries).map_err(|error| invalid(format!("{AUDIT_FILE} does not check out: {error:?}")))?;
    Ok(entries)
}

/// Append one entry for `actor` doing `action` at `now_ms` (or at the last entry's time, if the clock went back), after
/// checking the log so far; the line is synced to disk before this returns.
pub fn append(dir: &Path, actor: &str, action: &str, now_ms: u64) -> io::Result<Entry> {
    Writer::open(dir)?.append(actor, action, now_ms)
}

/// The audit log, open for appending: the head of its chain, and how long the file is.
#[derive(Debug)]
pub struct Writer {
    path: PathBuf,
    last: Option<Entry>,
    len: u64,
}

impl Writer {
    /// Open `dir`'s audit log after checking all of it. A log that does not check out is an error: nothing is built on it.
    pub fn open(dir: &Path) -> io::Result<Self> {
        let text = text_of(dir)?;
        let last = parse(&text)?.pop();
        if !text.is_empty() && !text.ends_with('\n') {
            return Err(invalid(format!("{AUDIT_FILE} ends in the middle of a line")));
        }
        Ok(Self { path: dir.join(AUDIT_FILE), last, len: text.len() as u64 })
    }

    /// Whether the file is still as long as this writer left it.
    pub fn intact(&self) -> io::Result<()> {
        let found = match fs::metadata(&self.path) {
            Ok(file) => file.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        if found == self.len { Ok(()) } else { Err(invalid(format!("{AUDIT_FILE} was changed by something else"))) }
    }

    /// Append one entry, at `now_ms` or at the last entry's time if the clock went back, and sync it to disk. When that
    /// fails the file is cut back to what it was; if even that fails, `intact` says so from then on.
    pub fn append(&mut self, actor: &str, action: &str, now_ms: u64) -> io::Result<Entry> {
        if !fit(actor) || !fit(action) {
            return Err(invalid("an audit actor or action is empty, too long, or has a control character".into()));
        }
        self.intact()?;
        let (prev, seq, at_ms) = match &self.last {
            Some(last) => (last.hash, last.seq + 1, now_ms.max(last.at_ms)),
            None => ([0u8; 32], 1, now_ms),
        };
        let hash = entry_hash(&prev, seq, at_ms, actor, action);
        let line = format!("{seq}\t{at_ms}\t{}\t{}\t{actor}\t{action}\n", hex(&prev), hex(&hash));
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        if let Err(error) = file.write_all(line.as_bytes()).and_then(|()| file.sync_all()) {
            let _ = file.set_len(self.len).and_then(|()| file.sync_all());
            return Err(error);
        }
        let entry = Entry { seq, at_ms, actor: actor.to_owned(), action: action.to_owned(), prev, hash };
        self.len += line.len() as u64;
        self.last = Some(entry.clone());
        Ok(entry)
    }
}

/// Who is acting, for the audit log: the operating system's user name, or "operator". A running server answers its
/// control socket only for its own account, so its own name is the command's name too.
pub fn operator_name() -> String {
    let name = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    if name.is_empty() { "operator".to_owned() } else { format!("operator {name}") }
}

/// The audit log as a running server's threads share it (task T620k): one writer, and what it could not write.
///
/// An audit log that cannot be written never stops the action itself: revoking a stolen device matters more than the
/// line about it. The one who asked is told, and `health` keeps saying it until the server is started again.
#[derive(Debug)]
pub struct Audit(Mutex<Shared>);

#[derive(Debug)]
pub struct Shared {
    /// Why the log could not be opened, when it could not.
    writer: Result<Writer, String>,
    /// Actions that were taken and not recorded, and why the last of them was not.
    lost: u64,
    why: String,
}

impl Audit {
    /// Open `dir`'s audit log. One that cannot be used is reported by `record` and `Shared::check`, not here: a server
    /// starts and serves without it.
    pub fn open(dir: &Path) -> Self {
        Self(Mutex::new(Shared { writer: Writer::open(dir).map_err(|error| error.to_string()), lost: 0, why: String::new() }))
    }

    /// Record that `actor` did the action `parts` name (`admin::action_text`) at `now_ms`.
    pub fn record(&self, actor: &str, parts: &[&str], now_ms: u64) -> Result<(), String> {
        let mut shared = self.0.lock().map_err(|_| "the audit log is unavailable; restart the server".to_owned())?;
        let written = match &mut shared.writer {
            Ok(writer) => writer.append(actor, &action_text(parts), now_ms).map(|_| ()).map_err(|error| error.to_string()),
            Err(why) => Err(why.clone()),
        };
        if let Err(why) = &written {
            shared.lost = shared.lost.saturating_add(1);
            shared.why.clone_from(why);
        }
        written
    }

    /// The state itself, for `health`, which waits for the lock only so long.
    pub fn shared(&self) -> &Mutex<Shared> {
        &self.0
    }
}

impl Shared {
    /// Whether every action so far was recorded and the next one can be.
    pub fn check(&self) -> Result<(), String> {
        if self.lost > 0 {
            return Err(format!("{} actions not recorded since the server started: {}", self.lost, self.why));
        }
        match &self.writer {
            Ok(writer) => writer.intact().map_err(|error| error.to_string()),
            Err(why) => Err(why.clone()),
        }
    }
}
