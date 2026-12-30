//! `export`: everything one person wrote, or a whole room, in a new folder that people and programs can read. Task T576.
//!
//! Owns: the files of an export and the proof in them, its lines in the audit log, and the sentence an operator reads when
//! one is refused. Called by: `main.rs`, and `control` for the lines in the audit log of a running server. Calls:
//! `crewcraft_server_core::export`, which says what belongs in it, on a copy of the rooms' journal; and `backup` for the
//! new folder, which gets its name only when it is whole.
//!
//! The server may go on running, and its data is only read. The folder has `index.html`, one page for each room in
//! `rooms`, the uploaded files in `files`, the same messages for programs in `messages.jsonl` and `documents.jsonl`,
//! `manifest.json` with the counts, and `SHA256SUMS` over all of these.
//!
//! How somebody checks it later: the journal is only ever appended to, but for `erase`, so the length and SHA-256 of what was read, which
//! `manifest.json` has, say which state of the server this is, and the same can be exported from a backup again. The
//! SHA-256 of `SHA256SUMS` is in the audit log, so a changed export shows.
//!
//! Each export leaves two lines in the audit log. Without the first there is no export:
//! - `export.begin person|room <from>..<to>|all <address or room>`
//! - `export.made <SHA-256 of SHA256SUMS> person|room <address or room>`

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Days, NaiveDate, NaiveTime};
use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::export::{Asked, ExportedFile, ExportedMessage, ExportedRoom, ExportedVersion, Span};
use crewcraft_server_core::file_store::hex;
use crewcraft_server_core::html_text::html_text;
use crewcraft_server_core::import::ARCHIVE_OWNER;
use crewcraft_server_core::journal;
use crewcraft_server_core::render::escape_html;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::audit_file::operator_name;
use crate::backup::{CHUNK, create_dir, invalid, named, new_file, new_folder, sync_dir};
use crate::lab_installation::{FILES, ROOMS};
use crate::room_admin::role_word;
use crate::server_install;
use crate::service_admin::Record;

/// What `manifest.json` says it is.
pub const FORMAT: &str = "crewcraft-export/1";
/// The longest name an uploaded file gets in the folder, in bytes: every file system takes that.
const MAX_NAME: usize = 120;

/// What is never in an export. It says so itself.
const NOT_IN_IT: [&str; 6] = [
    "What deleted messages said. Their numbers are listed for each room; whose they were is not known.",
    "Anybody's own notes.",
    "Messages that wait for their time to be sent, and files no message carries.",
    "Reactions, answers to polls, and what somebody saved, pinned or read.",
    "Calls, and meetings with their agendas and notes.",
    "Files an import could not bring here. The messages name them.",
];

/// The days of an export, in UTC; `None` where it goes as far as there is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Range {
    pub from: Option<NaiveDate>,
    /// The last day, itself included.
    pub to: Option<NaiveDate>,
}

impl Range {
    /// `2026-01-31`, and nothing else.
    pub fn day(text: &str) -> Result<NaiveDate, String> {
        let day = text.parse::<NaiveDate>().ok().filter(|day| day.to_string() == text);
        day.ok_or_else(|| format!("{text:?} is not a day such as 2026-01-31"))
    }

    /// The first day cannot come after the last.
    pub fn span(self) -> Result<Span, String> {
        if let (Some(from), Some(to)) = (self.from, self.to)
            && from > to
        {
            return Err(format!("{from} is after {to}"));
        }
        let start = |day: NaiveDate| u64::try_from(day.and_time(NaiveTime::MIN).and_utc().timestamp_millis()).unwrap_or(0);
        let until_ms = self.to.and_then(|day| day.checked_add_days(Days::new(1))).map_or(Span::ALL.until_ms, start);
        Ok(Span { from_ms: self.from.map_or(0, start), until_ms })
    }

    /// As the audit log has it.
    pub fn words(self) -> String {
        let word = |day: Option<NaiveDate>| day.map(|day| day.to_string()).unwrap_or_default();
        if self == Self::default() { "all".to_owned() } else { format!("{}..{}", word(self.from), word(self.to)) }
    }
}

/// `person` or `room`, and which, as the audit log and the control socket have it.
pub fn words(asked: Asked<'_>) -> [&str; 2] {
    match asked {
        Asked::Person(email) => ["person", email],
        Asked::Room(room) => ["room", room],
    }
}

/// `words` the other way round.
pub fn asked_of<'a>(kind: &str, which: &'a str) -> Option<Asked<'a>> {
    match kind {
        "person" => Some(Asked::Person(which)),
        "room" => Some(Asked::Room(which)),
        _ => None,
    }
}

/// Refuse what there is nothing of, and write in the audit log that this is exported. Nothing is exported before that.
pub fn begin<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &DurableServer,
    record: Record<'_>,
    asked: Asked<'_>,
    range: &str,
) -> Result<(), String> {
    match asked {
        Asked::Person(email) if !accounts.knows(email) && !rooms.wrote_something(email) => {
            return Err(format!("nobody with the address {email} is or was here, and nothing they wrote"));
        }
        Asked::Room(room) if rooms.rooms_to_export(asked).is_empty() => {
            return Err(format!("there is no room {room:?}; rooms --direct lists the short names"));
        }
        _ => {}
    }
    let [kind, which] = words(asked);
    let written = record.audit.record(&operator_name(), &["export.begin", kind, range, which], record.now_ms);
    written.map_err(|error| format!("nothing was exported, because the audit entry could not be written: {error}"))
}

/// Write in the audit log that the export was made, with the SHA-256 of its `SHA256SUMS`.
pub fn made(record: Record<'_>, asked: Asked<'_>, sums: &str) -> Result<(), String> {
    if sums.len() != 64 || !sums.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("that is not a SHA-256".to_owned());
    }
    let [kind, which] = words(asked);
    record.operator(&format!("the export is whole, and the SHA-256 of its SHA256SUMS is {sums}"), &["export.made", sums, kind, which])
}

/// What a finished export holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exported {
    pub rooms: usize,
    pub messages: usize,
    pub versions: usize,
    pub files: usize,
    /// The uploaded files that are missing or damaged on the server, by their names. Everything else is in the export.
    pub damaged: Vec<String>,
    /// The SHA-256 of `SHA256SUMS`.
    pub sums: String,
}

/// Write what is `asked` for from the data directory `data` into the new folder `to`. `begin` comes before this.
pub fn write(data: &Path, to: &Path, asked: Asked<'_>, range: Range, now_ms: u64) -> io::Result<Exported> {
    let config = server_install::read_config(data).map_err(|error| named("no server's data in", data, &error))?;
    let span = range.span().map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why))?;
    new_folder(data, to, |part| {
        let path = data.join(ROOMS);
        let bytes = fs::read(&path).map_err(|error| named("cannot read", &path, &error))?;
        let whole = journal::whole_records(&bytes)
            .map_err(|at| invalid(format!("{ROOMS} is damaged at byte {at}; restore a copy (restore --up-to-damage) and export from that")))?;
        let mut folder = Folder { root: part, sums: String::new(), files: HashMap::new(), exported: Exported::default() };
        // The rooms are opened from a copy of their own, which is not part of the export and goes when it was read.
        let copy = part.join(ROOMS);
        let mut file = new_file(&copy)?;
        file.write_all(&bytes[..whole])?;
        drop(file);
        let rooms = DurableServer::open(&copy).map_err(|error| invalid(format!("{ROOMS} does not open: {error:?}")))?;
        let head = json!({
            "format": FORMAT,
            "server": config.name.to_string(),
            "made": time(now_ms),
            "made_by": operator_name(),
            "asked": { words(asked)[0]: words(asked)[1] },
            "from": range.from.map(|day| day.to_string()),
            "to": range.to.map(|day| day.to_string()),
            "journal": { "bytes": whole, "sha256": hex(&Sha256::digest(&bytes[..whole])) },
            "not_in_it": NOT_IN_IT,
        });
        drop(bytes);
        folder.fill(&rooms, &data.join(FILES), asked, span, head)?;
        drop(rooms);
        fs::remove_file(&copy)?;
        Ok(folder.exported)
    })
}

/// The export while it is written.
struct Folder<'a> {
    root: &'a Path,
    /// The lines of `SHA256SUMS` so far.
    sums: String,
    /// Where each stored file is in the folder, so that it is there once however many messages carry it.
    files: HashMap<([u8; 32], String), Option<String>>,
    exported: Exported,
}

impl Folder<'_> {
    fn fill(&mut self, rooms: &DurableServer, store: &Path, asked: Asked<'_>, span: Span, mut manifest: Value) -> io::Result<()> {
        create_dir(&self.root.join("rooms"))?;
        let (mut messages, mut versions) = (Lines::new(self.root, "messages.jsonl")?, Lines::new(self.root, "documents.jsonl")?);
        let (mut about, mut contents) = (Vec::new(), String::new());
        for room in rooms.rooms_to_export(asked) {
            let Some(room) = rooms.export_room(room, asked, span) else { continue };
            self.exported.rooms += 1;
            let page_path = format!("rooms/{:04}.html", self.exported.rooms);
            let mut page = Lines::new(self.root, &page_path)?;
            page.put(&page_head(&room.about.name, &about_room(&room)))?;
            for message in &room.messages {
                let files = self.files_of(&message.files, store)?;
                messages.json(&message_json(&room.about.slug, message, &files))?;
                page.put(&message_html(message, &files))?;
            }
            if !room.versions.is_empty() {
                page.put("<h2>Documents</h2>\n")?;
            }
            for version in &room.versions {
                let files = self.files_of(std::slice::from_ref(&version.file), store)?;
                versions.json(&version_json(&room.about.slug, version, &files))?;
                page.put(&version_html(version, &files))?;
            }
            page.put(PAGE_END)?;
            self.add(page)?;
            self.exported.messages += room.messages.len();
            self.exported.versions += room.versions.len();
            let _ = writeln!(
                contents,
                "<tr><td><a href=\"{page_path}\">{}</a><td>{}<td>{}<td>{}<td>{}",
                escape_html(&room.about.name),
                kind(&room),
                room.messages.len(),
                room.versions.len(),
                room.deleted.len()
            );
            about.push(room_json(&room, &page_path));
        }
        self.add(messages)?;
        self.add(versions)?;
        let mut index = Lines::new(self.root, "index.html")?;
        index.put(&index_html(&manifest, &self.exported, &contents))?;
        self.add(index)?;
        manifest["counts"] = json!({
            "rooms": self.exported.rooms,
            "messages": self.exported.messages,
            "document_versions": self.exported.versions,
            "files": self.exported.files,
        });
        manifest["rooms"] = Value::Array(about);
        manifest["damaged_files"] = json!(self.exported.damaged);
        let mut whole = Lines::new(self.root, "manifest.json")?;
        whole.put(&format!("{manifest:#}\n"))?;
        self.add(whole)?;
        let mut sums = Lines::new(self.root, "SHA256SUMS")?;
        sums.put(&self.sums)?;
        self.exported.sums = hex(&sums.finish()?.1);
        for folder in ["rooms", "files"] {
            if self.root.join(folder).is_dir() {
                sync_dir(&self.root.join(folder))?;
            }
        }
        sync_dir(self.root)
    }

    fn add(&mut self, file: Lines) -> io::Result<()> {
        let (name, sha256) = file.finish()?;
        let _ = writeln!(self.sums, "{}  {name}", hex(&sha256));
        Ok(())
    }

    /// Where each of the files is in the folder. `None` for one whose bytes there are not, or not as they were uploaded.
    fn files_of(&mut self, files: &[ExportedFile], store: &Path) -> io::Result<Vec<Option<String>>> {
        files.iter().map(|file| file.sha256.map_or(Ok(None), |sha256| self.file(&file.name, sha256, store))).collect()
    }

    fn file(&mut self, name: &str, sha256: [u8; 32], store: &Path) -> io::Result<Option<String>> {
        let key = (sha256, name.to_owned());
        if let Some(path) = self.files.get(&key) {
            return Ok(path.clone());
        }
        if self.files.is_empty() {
            create_dir(&self.root.join("files"))?;
        }
        let path = format!("files/{:05}-{}", self.files.len() + 1, safe_name(name));
        let stored = hex(&sha256);
        let source = store.join(&stored[..2]).join(&stored);
        let target = self.root.join(&path);
        let path = if copy_checked(&source, &target, sha256)? {
            self.exported.files += 1;
            let _ = writeln!(self.sums, "{stored}  {path}");
            Some(path)
        } else {
            self.exported.damaged.push(format!("{name} ({FILES}/{}/{stored})", &stored[..2]));
            None
        };
        self.files.insert(key, path.clone());
        Ok(path)
    }
}

/// Copy `from` to the new file `to`. `false`, and no file, when `from` is not there or is not what was uploaded.
fn copy_checked(from: &Path, to: &Path, sha256: [u8; 32]) -> io::Result<bool> {
    let Ok(mut source) = File::open(from) else { return Ok(false) };
    let mut target = new_file(to)?;
    let (mut hasher, mut chunk) = (Sha256::new(), vec![0; CHUNK]);
    let same = loop {
        // What cannot be read any more is as good as damaged. What cannot be written ends the export.
        let Ok(read) = source.read(&mut chunk) else { break false };
        if read == 0 {
            break <[u8; 32]>::from(hasher.finalize()) == sha256;
        }
        hasher.update(&chunk[..read]);
        target.write_all(&chunk[..read]).map_err(|error| named("cannot write", to, &error))?;
    };
    if same {
        target.sync_all()?;
    } else {
        drop(target);
        fs::remove_file(to)?;
    }
    Ok(same)
}

/// A text file of the export, and its SHA-256 so far.
struct Lines {
    name: String,
    path: PathBuf,
    file: io::BufWriter<File>,
    hasher: Sha256,
}

impl Lines {
    fn new(root: &Path, name: &str) -> io::Result<Self> {
        let path = root.join(name);
        Ok(Self { name: name.to_owned(), file: io::BufWriter::new(new_file(&path)?), path, hasher: Sha256::new() })
    }

    fn put(&mut self, text: &str) -> io::Result<()> {
        self.hasher.update(text);
        self.file.write_all(text.as_bytes()).map_err(|error| named("cannot write", &self.path, &error))
    }

    fn json(&mut self, line: &Value) -> io::Result<()> {
        self.put(&format!("{line}\n"))
    }

    fn finish(self) -> io::Result<(String, [u8; 32])> {
        let file = self.file.into_inner().map_err(|error| named("cannot write", &self.path, error.error()))?;
        file.sync_all()?;
        Ok((self.name, self.hasher.finalize().into()))
    }
}

/// A name that every system takes, for a file that comes after a number: no folders, no signs Windows refuses, and not
/// too long. What it ends with stays.
fn safe_name(name: &str) -> String {
    let safe = |c: char| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c };
    let name: String = name.chars().map(safe).collect();
    let name = name.trim_end_matches(['.', ' ']);
    let end = name.rfind('.').filter(|at| *at > 0 && name.len() - at <= 16).unwrap_or(name.len());
    let mut stem = end.min(MAX_NAME - (name.len() - end));
    while !name.is_char_boundary(stem) {
        stem -= 1;
    }
    format!("{}{}", &name[..stem], &name[end..])
}

/// `2026-01-31T12:00:00.250Z`.
pub(crate) fn time(ms: u64) -> Option<String> {
    let time = DateTime::from_timestamp_millis(i64::try_from(ms).ok()?)?.naive_utc();
    Some(format!("{}T{}Z", time.date(), time.time()))
}

/// `2026-01-31 12:00:00`, on a page, which says that times are in UTC.
fn page_time(ms: u64) -> String {
    let whole = time(ms - ms % 1000).unwrap_or_default();
    whole.trim_end_matches('Z').replace('T', " ")
}

fn kind(room: &ExportedRoom) -> &'static str {
    match (room.about.archive, room.about.one_to_one, room.about.put_away) {
        (true, ..) => "imported archive",
        (_, true, _) => "direct message",
        (.., true) => "archived room",
        _ => "room",
    }
}

fn room_json(room: &ExportedRoom, page: &str) -> Value {
    let members = room.about.members.iter().filter(|(member, _)| member != ARCHIVE_OWNER);
    let members: Vec<Value> = members.map(|(member, is)| json!({ "address": member, "role": role_word(*is) })).collect();
    json!({
        "room": room.about.slug,
        "name": room.about.name,
        "kind": kind(room),
        "page": page,
        "members_now": members,
        "messages": room.messages.len(),
        "first": room.messages.first().map(|message| message.number),
        "last": room.messages.last().map(|message| message.number),
        "document_versions": room.versions.len(),
        "deleted_in_room": room.deleted,
    })
}

fn files_json(files: &[ExportedFile], paths: &[Option<String>]) -> Value {
    let one = |(file, path): (&ExportedFile, &Option<String>)| json!({ "name": file.name, "size": file.size, "sha256": file.sha256.map(|sha256| hex(&sha256)), "path": path });
    files.iter().zip(paths).map(one).collect()
}

fn message_json(room: &str, message: &ExportedMessage, files: &[Option<String>]) -> Value {
    let earlier = |version: &crewcraft_proto::versions::EarlierVersion| json!({ "until": version.until_ms.and_then(time), "text": html_text(&version.html), "html": version.html });
    json!({
        "room": room,
        "number": message.number,
        "author": message.author,
        "sent": message.sent_ms.and_then(time),
        "text": html_text(&message.html),
        "html": message.html,
        "earlier": message.earlier.iter().map(earlier).collect::<Vec<_>>(),
        "reply_to": message.reply_to,
        "quotes": message.quotes,
        "forwarded": message.forwarded.as_ref().map(|origin| json!({ "author": origin.author, "sent": origin.sent_ms.and_then(time) })),
        "files": files_json(&message.files, files),
    })
}

fn version_json(room: &str, version: &ExportedVersion, files: &[Option<String>]) -> Value {
    json!({
        "room": room,
        "document": version.document,
        "folders": version.folders,
        "version": version.version,
        "saved_by": version.by,
        "saved": time(version.at_ms),
        "in_bin": version.in_bin,
        "file": files_json(std::slice::from_ref(&version.file), files)[0],
    })
}

/// A path in the folder, as a link in a page writes it.
fn link(path: &str) -> String {
    let mut link = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/._-".contains(&byte) {
            link.push(char::from(byte));
        } else {
            let _ = write!(link, "%{byte:02X}");
        }
    }
    link
}

const PAGE_END: &str = "</body></html>\n";

/// The start of a page. It loads nothing and runs nothing, whatever a message says.
fn page_head(title: &str, about: &str) -> String {
    let title = escape_html(title);
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\"><title>{title}</title>\
         <style>:root{{color-scheme:light dark}}body{{font:1rem/1.5 system-ui,sans-serif;max-width:60rem;margin:2rem auto;padding:0 1rem}}\
         article{{border-top:1px solid GrayText;padding:.5rem 0;overflow-wrap:anywhere}}\
         th,td{{text-align:left;padding:.2rem 1rem .2rem 0;vertical-align:top}}dt{{font-weight:600}}</style></head>\n<body><h1>{title}</h1>\n{about}"
    )
}

fn about_room(room: &ExportedRoom) -> String {
    let people = room.about.members.iter().filter(|(member, _)| member != ARCHIVE_OWNER);
    let people: Vec<String> = people.map(|(member, is)| format!("{} ({})", escape_html(member), role_word(*is))).collect();
    let deleted: Vec<String> = room.deleted.iter().map(u64::to_string).collect();
    let deleted = if deleted.is_empty() { "none".to_owned() } else { deleted.join(", ") };
    format!(
        "<p><a href=\"../index.html\">All of this export</a>. Times are in UTC.</p>\n<dl><dt>Kind<dd>{}<dt>Short name<dd>{}<dt>In it when this was exported<dd>{}\
         <dt>Numbers of the messages deleted in this room, by anybody<dd>{deleted}</dl>\n",
        kind(room),
        escape_html(&room.about.slug),
        if people.is_empty() { "nobody".to_owned() } else { people.join(", ") }
    )
}

fn message_html(message: &ExportedMessage, files: &[Option<String>]) -> String {
    let when = |ms: Option<u64>| ms.map_or_else(|| "at an unknown time".to_owned(), page_time);
    let mut html = format!(
        "<article id=\"m{0}\"><header><b>{1}</b> {2} <a href=\"#m{0}\">#{0}</a>",
        message.number,
        escape_html(&message.author),
        when(message.sent_ms)
    );
    for (says, of) in [("answers", message.reply_to), ("quotes", message.quotes)] {
        if let Some(of) = of {
            let _ = write!(html, " · {says} #{of}");
        }
    }
    if let Some(origin) = &message.forwarded {
        let _ = write!(html, " · forwarded, first written by {} {}", escape_html(&origin.author), when(origin.sent_ms));
    }
    let _ = write!(html, "</header>\n<div>{}</div>\n", message.html);
    push_files(&mut html, &message.files, files);
    for version in &message.earlier {
        let _ = writeln!(html, "<details><summary>Until it was edited {}</summary>{}</details>", when(version.until_ms), version.html);
    }
    html.push_str("</article>\n");
    html
}

fn version_html(version: &ExportedVersion, files: &[Option<String>]) -> String {
    let place: Vec<&str> = version.folders.iter().map(String::as_str).chain([version.file.name.as_str()]).collect();
    let mut html = format!(
        "<article><header><b>{}</b> version {}, saved by {} {}{}</header>\n",
        escape_html(&place.join(" / ")),
        version.version,
        escape_html(&version.by),
        page_time(version.at_ms),
        if version.in_bin { " · in the bin" } else { "" }
    );
    push_files(&mut html, std::slice::from_ref(&version.file), files);
    html.push_str("</article>\n");
    html
}

fn push_files(html: &mut String, files: &[ExportedFile], paths: &[Option<String>]) {
    for (file, path) in files.iter().zip(paths) {
        let name = escape_html(&file.name);
        let _ = match path {
            Some(path) => writeln!(html, "<p>File: <a href=\"../{}\">{name}</a> ({} bytes)</p>", link(path), file.size),
            None => writeln!(html, "<p>File: {name} ({} bytes), which is not here</p>", file.size),
        };
    }
}

fn index_html(manifest: &Value, exported: &Exported, rooms: &str) -> String {
    let text = |at: &Value| escape_html(at.as_str().unwrap_or("as far as there is"));
    let asked = &manifest["asked"];
    let title = match (&asked["person"], &asked["room"]) {
        (Value::String(person), _) => format!("What {person} wrote"),
        (_, room) => format!("The room {}", room.as_str().unwrap_or_default()),
    };
    let left_out: String = NOT_IN_IT.iter().map(|what| format!("<li>{}", escape_html(what))).collect();
    let damaged: String = exported.damaged.iter().map(|name| format!("<li>{}", escape_html(name))).collect();
    let damaged = if damaged.is_empty() { damaged } else { format!("<h2>Missing or damaged on the server</h2><ul>{damaged}</ul>\n") };
    let mut html = page_head(&title, "");
    let _ = write!(
        html,
        "<dl><dt>From the server<dd>{}<dt>Made<dd>{} by {}<dt>First day<dd>{}<dt>Last day<dd>{}\
         <dt>Messages<dd>{}<dt>Versions of documents<dd>{}<dt>Files<dd>{}<dt>Rooms and direct messages<dd>{}</dl>\n\
         <p>Times and days are in UTC. Numbers count everything that happens in a room, so messages do not follow each other without a gap.</p>\n\
         <table><tr><th>Where<th>Kind<th>Messages<th>Documents<th>Deleted in it, by anybody\n{rooms}</table>\n{damaged}\
         <h2>What is not in it</h2><ul>{left_out}</ul>\n\
         <h2>How to check it</h2>\n<p>SHA256SUMS has the SHA-256 of every file here: <code>sha256sum -c SHA256SUMS</code>. The SHA-256 of \
         SHA256SUMS itself is in the audit log of the server, in the line <code>export.made</code>.</p>\n\
         <p>This was read from the first {} bytes of <code>{ROOMS}</code>, whose SHA-256 is <code>{}</code>. That file is only ever added \
         to, so whoever has the server or a later backup can take the same bytes, check them, export again and compare. Only the command \
         <code>erase-removed</code> writes it anew, and then the audit log has <code>erase.journal</code>: a backup from before that has these bytes.</p>\n{PAGE_END}",
        text(&manifest["server"]),
        text(&manifest["made"]),
        text(&manifest["made_by"]),
        text(&manifest["from"]),
        text(&manifest["to"]),
        exported.messages,
        exported.versions,
        exported.files,
        exported.rooms,
        manifest["journal"]["bytes"],
        text(&manifest["journal"]["sha256"]),
    );
    html
}
