//! The WebDAV server for this computer (task T548), over a tree in memory: what file managers and programs send, over real
//! connections to 127.0.0.1.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewcraft_dav::Server;
use crewcraft_dav::tree::{Contents, File, Names, Node, Refused, Tree};

/// What is there, by its path in small letters: its path as written, and for a file the contents of each version.
type There = BTreeMap<Vec<String>, (Vec<String>, Option<Vec<Vec<u8>>>)>;

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<There>>, Arc<Mutex<Option<Refused>>>);

fn key(path: &Names) -> Vec<String> {
    path.iter().map(|name| name.to_lowercase()).collect()
}

impl Memory {
    fn versions(&self, path: &str) -> Option<Vec<String>> {
        let there = self.0.lock().unwrap();
        let (_, file) = there.get(&key(&split(path)))?;
        Some(file.as_ref()?.iter().map(|version| String::from_utf8(version.clone()).unwrap()).collect())
    }

    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().values().map(|(path, _)| path.join("/")).collect()
    }

    fn folder_of(&self, path: &Names) -> Result<(), Refused> {
        let folder = &path[..path.len() - 1];
        let is_there = folder.is_empty() || matches!(self.0.lock().unwrap().get(&key(folder)), Some((_, None)));
        if is_there { Ok(()) } else { Err(Refused::NoFolder) }
    }

    fn put(&self, path: &Names, contents: Vec<u8>) {
        let mut there = self.0.lock().unwrap();
        let entry = there.entry(key(path)).or_insert_with(|| (path.to_vec(), Some(Vec::new())));
        entry.1.as_mut().unwrap().push(contents);
    }
}

fn split(path: &str) -> Vec<String> {
    path.split('/').filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

fn node(path: &Names, file: Option<&Vec<Vec<u8>>>) -> Node {
    let file = file.map(|versions| File { size: versions.last().unwrap().len() as u64, tag: format!("v{}", versions.len()) });
    Node { name: path.last().cloned().unwrap_or_else(|| "Everything".to_owned()), file, changed_ms: 784_111_777_000 }
}

impl Tree for Memory {
    fn node(&mut self, path: &Names) -> Result<Node, Refused> {
        if path.is_empty() {
            return Ok(node(path, None));
        }
        let there = self.0.lock().unwrap();
        there.get(&key(path)).map(|(path, file)| node(path, file.as_ref())).ok_or(Refused::NotThere)
    }

    fn list(&mut self, path: &Names) -> Result<Vec<Node>, Refused> {
        let (there, path) = (self.0.lock().unwrap(), key(path));
        Ok(there
            .iter()
            .filter(|(at, _)| at.len() == path.len() + 1 && at.starts_with(&path))
            .map(|(_, (path, file))| node(path, file.as_ref()))
            .collect())
    }

    fn read(&mut self, path: &Names) -> Result<Box<dyn Contents>, Refused> {
        let there = self.0.lock().unwrap();
        let (_, file) = there.get(&key(path)).ok_or(Refused::NotThere)?;
        Ok(Box::new(Cursor::new(file.as_ref().unwrap().last().unwrap().clone())))
    }

    fn write(&mut self, path: &Names, from: &Path, size: u64) -> Result<(), Refused> {
        if let Some(why) = *self.1.lock().unwrap() {
            return Err(why);
        }
        self.folder_of(path)?;
        let contents = std::fs::read(from).unwrap();
        assert!(contents.len() as u64 == size && size > 0);
        self.put(path, contents);
        Ok(())
    }

    fn make_folder(&mut self, path: &Names) -> Result<(), Refused> {
        self.folder_of(path)?;
        self.0.lock().unwrap().insert(key(path), (path.to_vec(), None));
        Ok(())
    }

    fn remove(&mut self, path: &Names) -> Result<(), Refused> {
        let mut there = self.0.lock().unwrap();
        let before = there.len();
        there.retain(|at, _| !at.starts_with(&key(path)));
        if there.len() < before { Ok(()) } else { Err(Refused::NotThere) }
    }

    fn move_to(&mut self, from: &Names, to: &Names) -> Result<(), Refused> {
        if key(from) != key(to) && self.node(to).is_ok() {
            let contents = self.0.lock().unwrap().remove(&key(from)).unwrap().1.unwrap().pop().unwrap();
            self.put(to, contents);
            return Ok(());
        }
        let mut there = self.0.lock().unwrap();
        let moved: Vec<_> = there.keys().filter(|at| at.starts_with(&key(from))).cloned().collect();
        for at in moved {
            let (path, file) = there.remove(&at).unwrap();
            let path = [to, &path[from.len()..]].concat();
            there.insert(key(&path), (path, file));
        }
        Ok(())
    }

    fn copy_to(&mut self, from: &Names, to: &Names) -> Result<(), Refused> {
        let there = self.0.lock().unwrap().get(&key(from)).cloned().unwrap();
        match there.1 {
            Some(mut versions) => self.put(to, versions.pop().unwrap()),
            None => drop(self.0.lock().unwrap().insert(key(to), (to.to_vec(), None))),
        }
        Ok(())
    }
}

struct Lab {
    server: Option<Server>,
    memory: Memory,
    folder: PathBuf,
    at: String,
    top: String,
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().filter_map(|line| line.split_once(": ")).find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value)
    }
}

fn read_answer(stream: &mut TcpStream, only_head: bool) -> Option<Answer> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let mut answer = Answer { status: head[9..12].parse().unwrap(), head, body: String::new() };
    let length = answer.header("Content-Length").map_or(0, |length| length.parse().unwrap());
    if !only_head {
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        answer.body = String::from_utf8(body).unwrap();
    }
    Some(answer)
}

impl Lab {
    fn new(there: &[(&str, Option<&str>)]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let folder = std::env::temp_dir().join(format!("crewcraft-t548-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        let memory = Memory::default();
        for (path, contents) in there {
            let path = split(path);
            match contents {
                Some(contents) => memory.put(&path, contents.as_bytes().to_vec()),
                None => drop(memory.0.lock().unwrap().insert(key(&path), (path, None))),
            }
        }
        let server = Server::start(Box::new(memory.clone()), &folder, 100_000).unwrap();
        let address = server.address();
        let (at, top) = address.strip_prefix("http://").unwrap().trim_end_matches('/').split_once('/').unwrap();
        Self { memory, folder, at: at.to_owned(), top: top.to_owned(), server: Some(server) }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(&self.at).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream
    }

    fn send(&self, stream: &mut TcpStream, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut text = format!("{method} /{}{path} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\n", self.top, self.at, body.len());
        for (key, value) in headers {
            text.push_str(&format!("{key}: {value}\r\n"));
        }
        stream.write_all(format!("{text}\r\n{body}").as_bytes()).unwrap();
        read_answer(stream, method == "HEAD").unwrap()
    }

    fn ask(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        self.send(&mut self.connect(), method, path, headers, body)
    }

    fn status(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> u16 {
        self.ask(method, path, headers, body).status
    }

    /// Exactly `text`, and the status of the answer. `None` when there is none.
    fn raw(&self, text: &str) -> Option<u16> {
        let mut stream = self.connect();
        stream.write_all(text.replace("@HOST", &self.at).replace("@TOP", &self.top).as_bytes()).unwrap();
        read_answer(&mut stream, true).map(|answer| answer.status)
    }

    fn go(&self, method: &str, from: &str, to: &str, headers: &[(&str, &str)]) -> u16 {
        let to = format!("http://{}/{}{to}", self.at, self.top);
        self.status(method, from, &[&[("Destination", to.as_str())], headers].concat(), "")
    }

    /// The names in a folder, as a program sees them.
    fn list(&self, path: &str) -> Vec<String> {
        let answer = self.ask("PROPFIND", path, &[("Depth", "1")], "");
        assert_eq!(answer.status, 207);
        let mut names: Vec<_> = answer.body.split("<D:displayname>").skip(2).map(|part| part.split_once('<').unwrap().0.to_owned()).collect();
        names.sort();
        names
    }

    fn lock(&self, path: &str) -> (u16, String) {
        let body = r#"<?xml version="1.0"?><lockinfo xmlns="DAV:"><lockscope><exclusive/></lockscope><locktype><write/></locktype><owner>me</owner></lockinfo>"#;
        let answer = self.ask("LOCK", path, &[("Timeout", "Second-600")], body);
        (answer.status, answer.header("Lock-Token").unwrap_or_default().to_owned())
    }
}

const PLACES: &[(&str, Option<&str>)] = &[("Site", None), ("Site/Plan.txt", Some("first")), ("Site/Old", None), ("Site/Old/a & b.txt", Some("x"))];

#[test]
fn folders_are_listed_and_files_are_read() {
    let lab = Lab::new(PLACES);
    assert_eq!(lab.list("/"), ["Site"]);
    assert_eq!(lab.list("/site/"), ["Old", "Plan.txt"]);
    assert_eq!(lab.list("/Site/Old"), ["a &amp; b.txt"]);
    let one = lab.ask(
        "PROPFIND",
        "/Site/Old/a%20%26%20b.txt",
        &[("Depth", "0")],
        r#"<a:propfind xmlns:a="DAV:"><a:prop><a:getcontentlength/><a:getlastmodified/><b xmlns="urn:x"/></a:prop></a:propfind>"#,
    );
    assert!(one.body.contains(&format!("<D:href>/{}/Site/Old/a%20%26%20b.txt</D:href>", lab.top)));
    assert!(one.body.contains("<D:getcontentlength>1</D:getcontentlength><D:getlastmodified>Sun, 06 Nov 1994 08:49:37 GMT</D:getlastmodified>"));
    assert!(one.body.contains(r#"<b xmlns="urn:x"/></D:prop><D:status>HTTP/1.1 404 Not Found"#) && !one.body.contains("displayname"));
    let folder = lab.ask("PROPFIND", "/Site", &[("Depth", "0")], "");
    assert!(folder.body.contains("<D:resourcetype><D:collection/></D:resourcetype>") && !folder.body.contains("Plan.txt"));

    let whole = lab.ask("GET", "/Site/Plan.txt", &[], "");
    assert_eq!((whole.status, whole.body.as_str()), (200, "first"));
    assert_eq!(whole.header("Content-Disposition"), Some("attachment"));
    let tag = whole.header("ETag").unwrap();
    assert_eq!(lab.status("GET", "/Site/Plan.txt", &[("If-None-Match", tag)], ""), 304);
    for (range, status, body) in [
        ("bytes=1-2", 206, "ir"),
        ("bytes=3-", 206, "st"),
        ("bytes=-2", 206, "st"),
        ("bytes=3-99", 206, "st"),
        ("bytes=9-", 416, ""),
        ("lines=1-2", 200, "first"),
    ] {
        let part = lab.ask("GET", "/Site/Plan.txt", &[("Range", range)], "");
        assert_eq!((part.status, part.body.as_str()), (status, body), "{range}");
    }
    assert_eq!(lab.ask("GET", "/Site/Plan.txt", &[("Range", "bytes=1-2"), ("If-Range", "\"other\"")], "").body, "first");
    let head = lab.ask("HEAD", "/Site/Plan.txt", &[], "");
    assert_eq!((head.status, head.header("Content-Length")), (200, Some("5")));
    assert_eq!([lab.status("GET", "/Site", &[], ""), lab.status("GET", "/Site/None", &[], "")], [405, 404]);
    assert_eq!(lab.status("PROPFIND", "/", &[("Depth", "infinity")], ""), 403);
}

#[test]
fn only_who_has_the_address_gets_an_answer() {
    let lab = Lab::new(PLACES);
    let with = |headers: &str| lab.raw(&format!("GET /@TOP/Site/Plan.txt HTTP/1.1\r\n{headers}\r\n"));
    assert_eq!(with("Host: @HOST\r\n"), Some(200));
    let port = lab.at.split_once(':').unwrap().1;
    // A page in the browser, by its own address or by a name that leads here.
    assert_eq!(with("Host: @HOST\r\nOrigin: http://chat.example.org\r\n"), Some(403));
    assert_eq!(with("Host: @HOST\r\nSec-Fetch-Site: cross-site\r\n"), Some(403));
    assert_eq!(with(&format!("Host: chat.example.org:{port}\r\n")), Some(403));
    assert_eq!(with(&format!("Host: localhost:{port}\r\n")), Some(403));
    assert_eq!([with(""), with("Host: @HOST\r\nHost: @HOST\r\n")], [Some(403); 2]);
    let wrong = "0".repeat(lab.top.len());
    for path in ["/", "/Site/Plan.txt", &format!("/{wrong}/Site/Plan.txt"), &format!("/{}/Site/Plan.txt", &lab.top[..16])] {
        assert_eq!(lab.raw(&format!("GET {path} HTTP/1.1\r\nHost: @HOST\r\n\r\n")), Some(404), "{path}");
        assert_eq!(lab.raw(&format!("PROPFIND {path} HTTP/1.1\r\nHost: @HOST\r\nDepth: 1\r\n\r\n")), Some(404), "{path}");
    }
    // Windows asks at the top what there is.
    assert_eq!(lab.raw("OPTIONS / HTTP/1.1\r\nHost: @HOST\r\n\r\n"), Some(200));
    assert_ne!(Lab::new(PLACES).top, lab.top);
}

#[test]
fn files_are_written_and_folders_made() {
    let lab = Lab::new(PLACES);
    let mut stream = lab.connect();
    // One connection does it all.
    assert_eq!(lab.send(&mut stream, "MKCOL", "/Site/New", &[], "").status, 201);
    assert_eq!(lab.send(&mut stream, "PUT", "/Site/New/Pl%C3%A4ne.txt", &[], "one").status, 201);
    assert_eq!(lab.send(&mut stream, "PUT", "/Site/New/Pl%C3%A4ne.txt", &[], "two").status, 204);
    assert_eq!(lab.memory.versions("Site/New/Pläne.txt").unwrap(), ["one", "two"]);
    let two = lab.send(&mut stream, "GET", "/Site/New/Pl%C3%A4ne.txt", &[], "");
    assert_eq!(two.body, "two");
    // Not over what the program has not seen.
    assert_eq!(lab.send(&mut stream, "PUT", "/Site/New/Pl%C3%A4ne.txt", &[("If-Match", "\"v1\"")], "three").status, 412);
    assert_eq!(lab.send(&mut stream, "PUT", "/Site/New/Pl%C3%A4ne.txt", &[("If-None-Match", "*")], "three").status, 412);
    assert_eq!(lab.send(&mut stream, "PUT", "/Site/New/Pl%C3%A4ne.txt", &[("If-Match", two.header("ETag").unwrap())], "three").status, 204);

    assert_eq!(lab.status("MKCOL", "/Site/New", &[], ""), 405);
    assert_eq!(lab.status("MKCOL", "/Site/None/New", &[], ""), 409);
    assert_eq!(lab.status("PUT", "/Site/None/Plan.txt", &[], "x"), 409);
    assert_eq!(lab.status("PUT", "/Site/Plan.txt/Plan.txt", &[], "x"), 409);
    assert_eq!(lab.status("PUT", "/Site/New", &[], "x"), 405);
    assert_eq!(lab.status("PUT", "/Site/Large.txt", &[], &"x".repeat(100_001)), 413);
    for (why, status) in [(Refused::Conflict, 409), (Refused::NotAllowed, 403), (Refused::Full, 507), (Refused::Offline, 503)] {
        *lab.memory.1.lock().unwrap() = Some(why);
        assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[], "mine"), status);
    }
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap(), ["first"]);

    // In parts, and only after being asked for it, as programs send what they do not know the length of.
    let mut stream = lab.connect();
    let head = format!("PUT /{}/Site/Parts.txt HTTP/1.1\r\nHost: {}\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n", lab.top, lab.at);
    *lab.memory.1.lock().unwrap() = None;
    stream.write_all(head.as_bytes()).unwrap();
    assert_eq!(read_answer(&mut stream, true).unwrap().status, 100);
    stream.write_all(b"3\r\nabc\r\n2;x=y\r\nde\r\n0\r\nAfter: word\r\n\r\n").unwrap();
    assert_eq!(read_answer(&mut stream, false).unwrap().status, 201);
    assert_eq!(lab.memory.versions("Site/Parts.txt").unwrap(), ["abcde"]);
    assert_eq!(lab.send(&mut stream, "GET", "/Site/Parts.txt", &[], "").body, "abcde");

    assert_eq!(lab.status("DELETE", "/Site/New", &[], ""), 204);
    assert_eq!([lab.status("DELETE", "/Site/New", &[], ""), lab.status("DELETE", "/", &[], "")], [404, 403]);
    assert_eq!(lab.list("/Site"), ["Old", "Parts.txt", "Plan.txt"]);
}

#[test]
fn half_a_file_is_never_kept() {
    let lab = Lab::new(PLACES);
    for body in ["Content-Length: 9\r\n\r\nhalf", "Transfer-Encoding: chunked\r\n\r\n9\r\nhalf", "Transfer-Encoding: chunked\r\n\r\n4\r\nhalf\r\n"] {
        let mut stream = lab.connect();
        stream.write_all(format!("PUT /{}/Site/Plan.txt HTTP/1.1\r\nHost: {}\r\n{body}", lab.top, lab.at).as_bytes()).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(read_answer(&mut stream, false).is_none());
    }
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap(), ["first"]);
    assert_eq!(std::fs::read_dir(&lab.folder).unwrap().count(), 0);
}

#[test]
fn things_are_moved_and_copied() {
    let lab = Lab::new(PLACES);
    assert_eq!(lab.go("COPY", "/Site/Plan.txt", "/Site/Old/Plan.txt", &[]), 201);
    assert_eq!(lab.go("MOVE", "/Site/Old", "/Site/Older", &[]), 201);
    assert_eq!(lab.list("/Site/Older"), ["Plan.txt", "a &amp; b.txt"]);
    // Only the capitals change.
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt", "/Site/PLAN.txt", &[("Overwrite", "F")]), 201);
    assert_eq!(lab.list("/Site"), ["Older", "PLAN.txt"]);
    // A file over a file is its next version.
    assert_eq!(lab.go("MOVE", "/Site/Older/a%20%26%20b.txt", "/Site/PLAN.txt", &[("Overwrite", "F")]), 412);
    assert_eq!(lab.go("MOVE", "/Site/Older/a%20%26%20b.txt", "/Site/PLAN.txt", &[]), 204);
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap(), ["first", "x"]);
    // Nothing takes a folder with what is in it away, and no folder goes into itself.
    assert_eq!(lab.go("MOVE", "/Site/PLAN.txt", "/Site/Older", &[]), 403);
    assert_eq!(lab.go("COPY", "/Site/Older", "/Site/PLAN.txt", &[]), 403);
    assert_eq!(lab.go("MOVE", "/Site/Older", "/Site/Older/Oldest", &[]), 403);
    assert_eq!(lab.go("MOVE", "/Site/Older", "/None/Older", &[]), 409);
    assert_eq!(lab.go("MOVE", "/Site/None", "/Site/Other", &[]), 404);
    let elsewhere = |to: &str| lab.status("MOVE", "/Site/PLAN.txt", &[("Destination", to)], "");
    assert_eq!(elsewhere(&format!("http://chat.example.org/{}/Site/b", lab.top)), 502);
    assert_eq!([elsewhere("/Site/b"), elsewhere(&format!("/{}/../b", lab.top)), elsewhere(&format!("/{}/Site/b", lab.top))], [403, 400, 201]);
}

#[test]
fn what_a_program_keeps_for_itself_stays_here() {
    let lab = Lab::new(PLACES);
    let before = lab.memory.all();
    for path in ["/Site/.DS_Store", "/Site/~%24Plan.docx", "/Site/._Plan.txt"] {
        assert_eq!(lab.status("PUT", path, &[], "mine"), 201);
        assert_eq!(lab.ask("GET", path, &[], "").body, "mine");
        assert_eq!(lab.status("PUT", path, &[], "again"), 204);
        assert_eq!(lab.ask("GET", path, &[], "").body, "again");
    }
    assert_eq!(lab.list("/Site"), [".DS_Store", "._Plan.txt", "Old", "Plan.txt", "~$Plan.docx"]);
    // With a folder of its own.
    assert_eq!(lab.status("MKCOL", "/Site/Plan.txt.sb-1-a", &[], ""), 201);
    assert_eq!(lab.status("PUT", "/Site/Plan.txt.sb-1-a/Plan.txt", &[], "second"), 201);
    assert_eq!(lab.list("/Site/Plan.txt.sb-1-a"), ["Plan.txt"]);
    assert_eq!(lab.memory.all(), before);
    // From there it is the document's next version.
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt.sb-1-a/Plan.txt", "/Site/Plan.txt", &[]), 204);
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap(), ["first", "second"]);
    assert_eq!(lab.status("DELETE", "/Site/Plan.txt.sb-1-a", &[], ""), 204);
    // Each goes with its folder, wherever that goes.
    assert_eq!(lab.status("PUT", "/Site/Old/.DS_Store", &[], "mine"), 201);
    assert_eq!(lab.go("MOVE", "/Site/Old", "/Site/Older", &[]), 201);
    assert_eq!(lab.list("/Site/Older"), [".DS_Store", "a &amp; b.txt"]);
    // Neither kind of folder turns into the other.
    assert_eq!(lab.go("MOVE", "/Site/Older", "/Site/Older.tmp", &[]), 403);
    // But one that is in the tree is what it is, whatever its name.
    lab.memory.put(&split("Site/notes.tmp"), b"kept".to_vec());
    assert_eq!(lab.status("PUT", "/Site/notes.tmp", &[], "more"), 204);
    assert_eq!(lab.memory.versions("Site/notes.tmp").unwrap(), ["kept", "more"]);
}

#[test]
fn a_document_keeps_its_versions_however_it_is_saved() {
    let lab = Lab::new(PLACES);
    // Written beside it, the old one put away, the new one in its place, the old one deleted.
    assert_eq!(lab.status("PUT", "/Site/~WRD1.tmp", &[], "second"), 201);
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt", "/Site/~WRL2.tmp", &[]), 201);
    assert_eq!(lab.list("/Site"), ["Old", "~WRD1.tmp", "~WRL2.tmp"]);
    assert_eq!(lab.status("GET", "/Site/Plan.txt", &[], ""), 404);
    assert_eq!(lab.ask("GET", "/Site/~WRL2.tmp", &[], "").body, "first");
    assert_eq!(lab.go("MOVE", "/Site/~WRD1.tmp", "/Site/Plan.txt", &[]), 201);
    assert_eq!(lab.status("DELETE", "/Site/~WRL2.tmp", &[], ""), 204);
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap(), ["first", "second"]);
    assert_eq!(lab.list("/Site"), ["Old", "Plan.txt"]);
    // The same, and the new one written in place.
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt", "/Site/Plan.txt~", &[]), 201);
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[], "third"), 201);
    assert_eq!(lab.status("DELETE", "/Site/Plan.txt~", &[], ""), 204);
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap(), ["first", "second", "third"]);
    // Something went wrong: the program puts it back.
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt", "/Site/Plan.txt~", &[]), 201);
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt~", "/Site/Plan.txt", &[]), 201);
    assert_eq!(lab.ask("GET", "/Site/Plan.txt", &[], "").body, "third");
    // Refused: what was written is still beside it.
    assert_eq!(lab.status("PUT", "/Site/~WRD3.tmp", &[], "fourth"), 201);
    *lab.memory.1.lock().unwrap() = Some(Refused::Conflict);
    assert_eq!(lab.go("MOVE", "/Site/~WRD3.tmp", "/Site/Plan.txt", &[]), 409);
    assert_eq!(lab.ask("GET", "/Site/~WRD3.tmp", &[], "").body, "fourth");
    *lab.memory.1.lock().unwrap() = None;
    // Under its other name it can be given a third one, or be deleted.
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt", "/Site/Plan.txt~", &[]), 201);
    assert_eq!(lab.go("MOVE", "/Site/Plan.txt~", "/Site/Notes.txt", &[]), 201);
    assert_eq!(lab.memory.versions("Site/Notes.txt").unwrap(), ["first", "second", "third"]);
    assert_eq!(lab.go("MOVE", "/Site/Notes.txt", "/Site/Notes.txt~", &[]), 201);
    assert_eq!(lab.status("DELETE", "/Site/Notes.txt~", &[], ""), 204);
    assert_eq!(lab.memory.all(), ["Site", "Site/Old", "Site/Old/a & b.txt"]);
}

#[test]
fn an_empty_file_waits_for_its_contents() {
    let lab = Lab::new(PLACES);
    assert_eq!(lab.status("PUT", "/Site/New.txt", &[], ""), 201);
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[], ""), 204);
    assert_eq!(lab.list("/Site"), ["New.txt", "Old", "Plan.txt"]);
    assert_eq!(
        [lab.ask("GET", "/Site/New.txt", &[], ""), lab.ask("GET", "/Site/Plan.txt", &[], "")].map(|answer| (answer.status, answer.body)),
        [(200, String::new()), (200, String::new())]
    );
    assert_eq!((lab.memory.versions("Site/New.txt"), lab.memory.versions("Site/Plan.txt").unwrap().len()), (None, 1));
    // It gets its name before it is written.
    assert_eq!(lab.go("MOVE", "/Site/New.txt", "/Site/Newer.txt", &[]), 201);
    assert_eq!(lab.status("PUT", "/Site/Newer.txt", &[], "new"), 204);
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[], "second"), 204);
    assert_eq!(lab.list("/Site"), ["Newer.txt", "Old", "Plan.txt"]);
    assert_eq!(lab.memory.versions("Site/Newer.txt").unwrap(), ["new"]);
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap(), ["first", "second"]);
    // One that is there is deleted, though it was emptied.
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[], ""), 204);
    assert_eq!(lab.status("DELETE", "/Site/Plan.txt", &[], ""), 204);
    assert_eq!(lab.memory.versions("Site/Plan.txt"), None);
}

#[test]
fn a_program_has_a_file_to_itself() {
    let lab = Lab::new(PLACES);
    let (status, token) = lab.lock("/Site/Plan.txt");
    assert_eq!(status, 200);
    let with = format!("({token})");
    assert_eq!(lab.lock("/Site/plan.txt").0, 423);
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[], "theirs"), 423);
    assert_eq!(lab.go("MOVE", "/Site/Old/a%20%26%20b.txt", "/Site/Plan.txt", &[]), 423);
    // Nor by what it is in.
    assert_eq!([lab.status("DELETE", "/Site", &[], ""), lab.lock("/Site").0], [423, 423]);
    assert_eq!(lab.ask("GET", "/Site/Plan.txt", &[], "").body, "first");
    assert!(lab.ask("PROPFIND", "/Site/Plan.txt", &[("Depth", "0")], "").body.contains(token.trim_matches(['<', '>'])));
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[("If", &with)], "second"), 204);
    // It asks for more time.
    let again = lab.ask("LOCK", "/Site/Plan.txt", &[("If", &with), ("Timeout", "Second-60")], "");
    assert!(again.status == 200 && again.body.contains("<D:timeout>Second-60</D:timeout>"));
    assert_eq!(lab.status("UNLOCK", "/Site/Plan.txt", &[("Lock-Token", &token)], ""), 204);
    assert_eq!(lab.status("UNLOCK", "/Site/Plan.txt", &[("Lock-Token", &token)], ""), 409);
    // One that is over does not count as one.
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[("If", &with)], "third"), 412);
    assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[], "third"), 204);
    // Windows takes the new file, then puts it in the place of the old one.
    assert_eq!(lab.status("PUT", "/Site/new.tmp", &[], "fourth"), 201);
    let (_, token) = lab.lock("/Site/new.tmp");
    assert_eq!(lab.go("MOVE", "/Site/new.tmp", "/Site/Plan.txt", &[]), 423);
    assert_eq!(lab.go("MOVE", "/Site/new.tmp", "/Site/Plan.txt", &[("If", &format!("({token})"))]), 204);
    assert_eq!(lab.memory.versions("Site/Plan.txt").unwrap().last().unwrap(), "fourth");
    // A folder is taken with what is in it, also what comes later.
    let (_, token) = lab.lock("/Site/Old");
    assert_eq!(lab.status("PUT", "/Site/Old/New.txt", &[], "x"), 423);
    assert_eq!(lab.status("PUT", "/Site/Old/New.txt", &[("If", &format!("<http://{}/{}/Site/Old> ({token})", lab.at, lab.top))], "x"), 201);
    // A name is taken before there is a file.
    let (status, token) = lab.lock("/Site/Later.txt");
    assert_eq!((status, lab.memory.versions("Site/Later.txt")), (201, None));
    assert_eq!(lab.status("PUT", "/Site/Later.txt", &[("If", &format!("({token})"))], "x"), 204);
    // What is deleted has no lock.
    assert_eq!(lab.status("DELETE", "/Site/Later.txt", &[("If", &format!("({token})"))], ""), 204);
    assert_eq!(lab.status("PUT", "/Site/Later.txt", &[], "x"), 201);
}

#[test]
fn what_a_program_takes_for_granted_must_be_so() {
    let lab = Lab::new(PLACES);
    let (_, token) = lab.lock("/Site/Plan.txt");
    let old = format!("<http://{}/{}/Site/Old>", lab.at, lab.top);
    for (lists, status) in [
        (format!("({token} [\"v1\"])"), 204),
        (format!("({token} [\"v1\"])"), 412),
        (format!("({token} [\"v1\"]) ({token} [\"v2\"])"), 204),
        (format!("({token} Not [\"v3\"])"), 412),
        (format!("({token}) (Not <DAV:no-lock>)"), 204),
        ("(<DAV:no-lock>)".to_owned(), 412),
        ("(Not <DAV:no-lock>)".to_owned(), 423),
        // About something else, which has no such lock.
        (format!("{old} ({token})"), 412),
        (format!("{old} (Not {token})"), 204),
        (format!("({token}"), 400),
        // No list at all.
        (token.clone(), 412),
        ("(\"v1\")".to_owned(), 400),
    ] {
        assert_eq!(lab.status("PUT", "/Site/Plan.txt", &[("If", &lists)], "next"), status, "{lists}");
    }
}

#[test]
fn connections_that_are_left_open_are_in_nobodys_way() {
    let lab = Lab::new(PLACES);
    let mut open = Vec::new();
    // More than the server keeps, and less than the 256 open files a Mac allows a program.
    for _ in 0..80 {
        let mut stream = lab.connect();
        assert_eq!(lab.send(&mut stream, "GET", "/Site/Plan.txt", &[], "").status, 200);
        open.push(stream);
    }
}

#[test]
fn a_lock_ends_by_itself() {
    let lab = Lab::new(PLACES);
    let body = r#"<D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockinfo>"#;
    assert_eq!(lab.status("LOCK", "/Site/Old", &[("Depth", "0")], body), 200);
    // The folder, and not what is in it.
    assert_eq!([lab.status("PUT", "/Site/Old/New.txt", &[], "x"), lab.status("DELETE", "/Site/Old", &[], "")], [201, 423]);
    assert_eq!(lab.status("LOCK", "/Site/Plan.txt", &[("Timeout", "Second-1")], body), 200);
    let since = Instant::now();
    while lab.status("PUT", "/Site/Plan.txt", &[], "second") == 423 {
        assert!(since.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(lab.status("LOCK", "/Site/Plan.txt", &[], &body.replace("exclusive", "shared")), 403);
}

#[test]
fn windows_is_told_that_times_are_kept_and_others_are_not() {
    let lab = Lab::new(PLACES);
    let body = r#"<D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:"><D:set><D:prop><Z:Win32LastModifiedTime>x</Z:Win32LastModifiedTime></D:prop></D:set><D:set><D:prop><c xmlns="urn:x"/></D:prop></D:set></D:propertyupdate>"#;
    let answer = lab.ask("PROPPATCH", "/Site/Plan.txt", &[], body);
    assert_eq!(answer.status, 207);
    let (kept, not) = answer.body.split_once("HTTP/1.1 200 OK").unwrap();
    assert!(kept.contains("Win32LastModifiedTime") && !kept.contains("urn:x"));
    assert!(not.contains("urn:x") && not.contains("HTTP/1.1 403 Forbidden"));
    assert_eq!(lab.status("PROPPATCH", "/Site/None.txt", &[], body), 404);
}

#[test]
fn what_is_not_a_request_is_refused() {
    let lab = Lab::new(PLACES);
    let long = "x".repeat(crewcraft_dav::MAX_HEAD);
    let many = "a: b\r\n".repeat(crewcraft_dav::MAX_HEAD / 6 + 1);
    let host = "Host: @HOST\r\n";
    for (text, status) in [
        ("hello\r\n\r\n".to_owned(), 400),
        ("GET /@TOP/Site/Plan.txt HTTP/2.0\r\n\r\n".to_owned(), 505),
        (format!("GET /{long} HTTP/1.1\r\n\r\n"), 431),
        (format!("GET /@TOP HTTP/1.1\r\n{many}\r\n"), 431),
        (format!("GET /@TOP/../x HTTP/1.1\r\n{host}\r\n"), 400),
        (format!("GET @TOP HTTP/1.1\r\n{host}\r\n"), 400),
        (format!("GET /@TOP HTTP/1.1\r\n{host}no colon\r\n\r\n"), 400),
        (format!("GET /@TOP HTTP/1.1\r\n{host} folded: x\r\n\r\n"), 400),
        // Two lengths: two servers could see two requests in it.
        (format!("PUT /@TOP/Site/a HTTP/1.1\r\n{host}Content-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"), 400),
        (format!("PUT /@TOP/Site/a HTTP/1.1\r\n{host}Content-Length: 1\r\nContent-Length: 2\r\n\r\nab"), 400),
        (format!("PUT /@TOP/Site/a HTTP/1.1\r\n{host}Content-Length: -1\r\n\r\n"), 400),
        (format!("PUT /@TOP/Site/a HTTP/1.1\r\n{host}Transfer-Encoding: gzip, chunked\r\n\r\n"), 400),
        (format!("PUT /@TOP/Site/a HTTP/1.1\r\n{host}Content-Length: 1\r\nContent-Range: bytes 0-0/9\r\n\r\na"), 400),
        (format!("POST /@TOP/Site/Plan.txt HTTP/1.1\r\n{host}\r\n"), 405),
        (format!("PROPFIND /@TOP/ HTTP/1.1\r\n{host}Depth: 0\r\nContent-Length: 4\r\n\r\n<a>x"), 400),
        (format!("PROPFIND /@TOP/ HTTP/1.1\r\n{host}Depth: 0\r\nContent-Length: 70000\r\n\r\n{}", " ".repeat(70000)), 413),
    ] {
        assert_eq!(lab.raw(&text), Some(status), "{}", &text[..text.len().min(90)]);
    }
    // And it is still there.
    assert_eq!(lab.ask("GET", "/Site/Plan.txt", &[], "").body, "first");
    assert_eq!(lab.memory.all().len(), 4);
}

#[test]
fn nothing_is_left_when_it_stops() {
    let mut lab = Lab::new(PLACES);
    assert_eq!(lab.status("PUT", "/Site/.DS_Store", &[], "mine"), 201);
    assert_eq!(std::fs::read_dir(&lab.folder).unwrap().count(), 1);
    let mut waiting = lab.connect();
    lab.server = None;
    assert!(!lab.folder.exists());
    assert_eq!(waiting.read(&mut [0]).unwrap_or(0), 0);
    // On a Mac a program that is started at that moment, as another test here does, holds on to the port until it ends.
    let since = Instant::now();
    while TcpStream::connect(&lab.at).is_ok() {
        assert!(since.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
}
