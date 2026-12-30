//! What each method does, one request at a time: to the tree, or to what stays on this computer.

use std::fs;
use std::io::{Cursor, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::asides::{Asides, Spooled, What, is_local_name, new_file};
use crate::http::{Answer, Head, Says};
use crate::locks::{Lock, Locks, asked};
use crate::paths::{address, is_in, names, same};
use crate::props::{Wanted, about, about_changes, asks_exclusive, changed, etag, http_date, locked, many, wanted};
use crate::tree::{Contents, File, Names, Node, Refused, Tree};

pub(crate) const METHODS: &str = "OPTIONS, GET, HEAD, PROPFIND, PROPPATCH, PUT, MKCOL, DELETE, MOVE, COPY, LOCK, UNLOCK";

pub(crate) struct Site {
    tree: Box<dyn Tree>,
    /// The first name of every address, which nobody can guess.
    top: String,
    /// The name and port that every address has.
    host: String,
    /// Where files are written that stay on this computer.
    folder: PathBuf,
    asides: Asides,
    locks: Locks,
}

/// What came with a request.
pub(crate) enum Came {
    Text(String),
    /// `None` for an empty one.
    File(Option<Spooled>),
}

fn status(why: Refused) -> u16 {
    match why {
        Refused::NotThere => 404,
        Refused::NoFolder | Refused::Conflict => 409,
        Refused::Taken => 412,
        Refused::NotAllowed | Refused::BadName => 403,
        Refused::TooLarge => 413,
        Refused::Full => 507,
        Refused::Offline => 503,
    }
}

type Done = Result<Answer, u16>;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|since| u64::try_from(since.as_millis()).ok()).unwrap_or(0)
}

/// The locks that a request says it has.
fn tokens(head: &Head) -> Vec<String> {
    let text = [head.header("If"), head.header("Lock-Token")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let inside = text.split('<').skip(1).filter_map(|part| part.split_once('>')).map(|(inside, _)| inside);
    inside.filter(|token| token.starts_with("opaquelocktoken:")).map(str::to_owned).collect()
}

/// One list of an `If` header: all of it must be so, or not so where it says `Not`.
struct List {
    /// The address it is about, when that is not the request's.
    about: Option<String>,
    all: Vec<(bool, Condition)>,
}

enum Condition {
    /// There is a lock with this token.
    Lock(String),
    Tag(String),
}

/// The lists of an `If` header (RFC 4918, section 10.4), of which one must hold.
fn conditions(text: &str) -> Option<Vec<List>> {
    let (mut lists, mut about, mut rest) = (Vec::new(), None, text.trim_start());
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('<') {
            let (address, after) = after.split_once('>')?;
            (about, rest) = (Some(address.to_owned()), after.trim_start());
            continue;
        }
        let mut all = Vec::new();
        rest = rest.strip_prefix('(')?.trim_start();
        while !rest.starts_with(')') {
            let after = rest.strip_prefix("Not").map(str::trim_start);
            let is_wanted = after.is_none();
            rest = after.unwrap_or(rest);
            let (what, after) = if let Some(after) = rest.strip_prefix('<') {
                let (token, after) = after.split_once('>')?;
                (Condition::Lock(token.to_owned()), after)
            } else {
                let (tag, after) = rest.strip_prefix('[')?.split_once(']')?;
                (Condition::Tag(tag.to_owned()), after)
            };
            all.push((is_wanted, what));
            rest = after.trim_start();
        }
        rest = rest[1..].trim_start();
        lists.push(List { about: about.clone(), all });
    }
    Some(lists)
}

impl Site {
    pub(crate) fn new(tree: Box<dyn Tree>, host: String, top: String, folder: PathBuf) -> Self {
        Self { tree, host, top, folder, asides: Asides::default(), locks: Locks::default() }
    }

    pub(crate) fn answer(&mut self, head: &Head, path: &Names, came: Came) -> Answer {
        self.asides.tidy();
        self.locks.tidy();
        if let Err(status) = self.takes_for_granted(head, path) {
            return Answer::only(status);
        }
        let done = match (head.method.as_str(), came) {
            ("GET" | "HEAD", _) => self.get(head, path),
            ("PROPFIND", Came::Text(text)) => self.find(head, path, &text),
            ("PROPPATCH", Came::Text(text)) => self.patch(head, path, &text),
            ("PUT", Came::File(file)) => self.put(head, path, file),
            ("MKCOL", Came::Text(text)) => self.make_folder(head, path, &text),
            ("DELETE", _) => self.delete(head, path),
            ("MOVE", _) => self.move_or_copy(head, path, true),
            ("COPY", _) => self.move_or_copy(head, path, false),
            ("LOCK", Came::Text(text)) => self.lock(head, path, &text),
            ("UNLOCK", _) => self.unlock(head, path),
            _ => Ok(Answer::only(405).with("Allow", METHODS.to_owned())),
        };
        done.unwrap_or_else(Answer::only)
    }

    /// What is at `path`, wherever it is kept.
    fn node(&mut self, path: &Names) -> Result<Node, u16> {
        if let Some(aside) = self.asides.at(path) {
            let name = aside.path.last().cloned().unwrap_or_default();
            let file = match &aside.what {
                What::Folder => None,
                What::File(file) => Some(File { size: file.as_ref().map_or(0, |file| file.size), tag: format!("here-{}", aside.tag) }),
                What::Document(document) => {
                    let document = document.clone();
                    return self.tree.node(&document).map(|node| Node { name, ..node }).map_err(status);
                }
                What::Done => return Err(404),
            };
            return Ok(Node { name, file, changed_ms: aside.changed_ms });
        }
        if self.asides.hides(path) {
            return Err(404);
        }
        self.tree.node(path).map_err(status)
    }

    fn list(&mut self, path: &Names) -> Result<Vec<Node>, u16> {
        let below = |name: &str| [path, &[name.to_owned()]].concat();
        let here: Vec<String> = self.asides.inside(path).filter_map(|aside| aside.path.last().cloned()).collect();
        let mut nodes = Vec::new();
        if self.asides.at(path).is_none() {
            nodes = self.tree.list(path).map_err(status)?;
            nodes.retain(|node| {
                let path = below(&node.name);
                !self.asides.hides(&path) && !here.iter().any(|name| same(&below(name), &path))
            });
        }
        nodes.extend(here.iter().filter_map(|name| self.node(&below(name)).ok()));
        Ok(nodes)
    }

    /// Whether what a program puts at `path` stays on this computer.
    fn stays_here(&mut self, path: &Names) -> bool {
        self.asides.at(path).is_some_and(|aside| !matches!(aside.what, What::File(None)))
            || (path.iter().any(|name| is_local_name(name)) && self.tree.node(path).is_err())
    }

    /// The folder that `path` is in must be there.
    fn has_folder(&mut self, path: &Names) -> Result<(), u16> {
        let Some((_, folder)) = path.split_last() else { return Err(405) };
        match self.node(folder) {
            Ok(node) if node.file.is_none() => Ok(()),
            Ok(_) | Err(404) => Err(409),
            Err(why) => Err(why),
        }
    }

    /// Whether the request may change `path`: no other program has it.
    fn may_change(&self, head: &Head, path: &Names) -> Result<(), u16> {
        if self.locks.lets(path, &tokens(head)) { Ok(()) } else { Err(423) }
    }

    /// What the request takes for granted about `path`, its own address, must be so.
    fn takes_for_granted(&mut self, head: &Head, path: &Names) -> Result<(), u16> {
        match head.header("If") {
            Some(text) if !self.is_so(&conditions(text).ok_or(400u16)?, path) => Err(412),
            _ => Ok(()),
        }
    }

    /// Whether one of the lists of an `If` header holds.
    fn is_so(&mut self, lists: &[List], path: &Names) -> bool {
        lists.iter().any(|list| {
            // One about another address is about what the request does not touch, or its name for the same thing.
            let named = list.about.as_deref().map(|address| self.below_top(address));
            let path = match &named {
                Some(Ok(path)) => path,
                Some(Err(_)) => return false,
                None => path,
            };
            let tag = self.node(path).ok().and_then(|node| node.file).map(|file| etag(&file.tag));
            list.all.iter().all(|(wanted, what)| {
                let is_so = match what {
                    Condition::Lock(token) => self.locks.on(path).is_some_and(|lock| lock.token == *token),
                    Condition::Tag(other) => tag.as_ref() == Some(other),
                };
                is_so == *wanted
            })
        })
    }

    fn get(&mut self, head: &Head, path: &Names) -> Done {
        let node = self.node(path)?;
        let Some(file) = &node.file else { return Err(405) };
        let tag = etag(&file.tag);
        // It is never shown as a page of this address: a page could read everything else here.
        let answer = |status: u16| {
            Answer::only(status)
                .with("ETag", tag.clone())
                .with("Last-Modified", http_date(node.changed_ms))
                .with("Accept-Ranges", "bytes".to_owned())
                .with("Content-Type", "application/octet-stream".to_owned())
                .with("Content-Disposition", "attachment".to_owned())
                .with("Content-Security-Policy", "sandbox; default-src 'none'".to_owned())
        };
        if head.header("If-None-Match").is_some_and(|tags| tags.split(',').any(|other| other.trim() == tag)) {
            return Ok(answer(304));
        }
        let whole = head.header("If-Range").is_some_and(|other| other != tag);
        let part = head.header("Range").filter(|_| !whole).and_then(|range| part(range, file.size));
        let (from, size) = match part {
            Some(Some(part)) => part,
            Some(None) => return Ok(answer(416).with("Content-Range", format!("bytes */{}", file.size))),
            None => (0, file.size),
        };
        let mut answer =
            if part.is_some() { answer(206).with("Content-Range", format!("bytes {from}-{}/{}", from + size - 1, file.size)) } else { answer(200) };
        answer.says = Says::Size(size);
        if head.method == "GET" {
            let mut contents = self.contents(path)?;
            contents.seek(SeekFrom::Start(from)).map_err(|_| 500u16)?;
            answer.says = Says::File(contents, size);
        }
        Ok(answer)
    }

    fn contents(&mut self, path: &Names) -> Result<Box<dyn Contents>, u16> {
        let document = match self.asides.at(path).map(|aside| &aside.what) {
            None => path.to_vec(),
            Some(What::File(None)) => return Ok(Box::new(Cursor::new(Vec::new()))),
            Some(What::File(Some(file))) => return fs::File::open(&file.at).map(|file| Box::new(file) as Box<dyn Contents>).map_err(|_| 500),
            Some(What::Document(document)) => document.clone(),
            Some(What::Folder | What::Done) => return Err(404),
        };
        self.tree.read(&document).map_err(status)
    }

    fn find(&mut self, head: &Head, path: &Names, text: &str) -> Done {
        let deep = match head.header("Depth") {
            Some("0") => false,
            Some("1") => true,
            // Everything at once would be the whole server.
            _ => {
                let why = "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:error xmlns:D=\"DAV:\"><D:propfind-finite-depth/></D:error>";
                return Ok(Answer::xml(403, why.to_owned()));
            }
        };
        let wanted = wanted(text).ok_or(400u16)?;
        let node = self.node(path)?;
        let mut out = self.about(path, &node, &wanted);
        if deep && node.file.is_none() {
            for node in self.list(path)? {
                let path = [path, std::slice::from_ref(&node.name)].concat();
                out.push_str(&self.about(&path, &node, &wanted));
            }
        }
        Ok(Answer::xml(207, many(&out)))
    }

    fn about(&mut self, path: &Names, node: &Node, wanted: &Wanted) -> String {
        about(&address(&self.top, path, node.file.is_none()), node, self.locks.on(path), wanted)
    }

    fn patch(&mut self, head: &Head, path: &Names, text: &str) -> Done {
        let names = changed(text).ok_or(400u16)?;
        let node = self.node(path)?;
        self.may_change(head, path)?;
        Ok(Answer::xml(207, many(&about_changes(&address(&self.top, path, node.file.is_none()), &names))))
    }

    /// What is at `path` now, for a request that puts a file there.
    fn before(&mut self, path: &Names) -> Result<Option<Node>, u16> {
        match self.node(path) {
            Ok(node) if node.file.is_none() => Err(405),
            Ok(node) => Ok(Some(node)),
            Err(404 | 409) => Ok(None),
            Err(why) => Err(why),
        }
    }

    fn put(&mut self, head: &Head, path: &Names, file: Option<Spooled>) -> Done {
        if head.has("Content-Range") {
            return Err(400);
        }
        self.has_folder(path)?;
        self.may_change(head, path)?;
        let before = self.before(path)?;
        let tag = before.as_ref().and_then(|node| node.file.as_ref()).map(|file| etag(&file.tag));
        let is_it = |tags: &str| tag.as_deref().is_some_and(|tag| tags.split(',').any(|other| matches!(other.trim(), "*") || other.trim() == tag));
        if head.header("If-Match").is_some_and(|tags| !is_it(tags)) || head.header("If-None-Match").is_some_and(is_it) {
            return Err(412);
        }
        self.place(path, file)?;
        let node = self.node(path)?;
        let answer = Answer::only(if before.is_some() { 204 } else { 201 });
        Ok(match node.file {
            Some(file) => answer.with("ETag", etag(&file.tag)),
            None => answer,
        })
    }

    /// Give the file at `path` these contents.
    fn place(&mut self, path: &Names, file: Option<Spooled>) -> Result<(), u16> {
        if self.stays_here(path) {
            return self.asides.put(path, What::File(file), now_ms(), false).map_err(status);
        }
        let Some(file) = file else {
            // Most programs make a file empty before they write it.
            let is_there = self.tree.node(path).is_ok();
            return self.asides.put(path, What::File(None), now_ms(), is_there).map_err(status);
        };
        self.tree.write(path, &file.at, file.size).map_err(status)?;
        self.asides.written(path);
        Ok(())
    }

    fn make_folder(&mut self, head: &Head, path: &Names, text: &str) -> Done {
        if !text.is_empty() {
            return Err(415);
        }
        self.has_folder(path)?;
        self.may_change(head, path)?;
        match self.node(path) {
            Ok(_) => return Err(405),
            Err(404) => {}
            Err(why) => return Err(why),
        }
        if self.stays_here(path) {
            self.asides.put(path, What::Folder, now_ms(), false).map_err(status)?;
        } else {
            self.tree.make_folder(path).map_err(status)?;
        }
        Ok(Answer::only(201))
    }

    fn delete(&mut self, head: &Head, path: &Names) -> Done {
        if path.is_empty() {
            return Err(403);
        }
        self.may_change(head, path)?;
        match self.asides.at(path).map(|aside| &aside.what) {
            Some(What::Document(document)) => {
                let document = document.clone();
                self.tree.remove(&document).map_err(status)?;
            }
            // It was emptied, so it is there.
            Some(What::File(None)) if self.tree.node(path).is_ok() => self.tree.remove(path).map_err(status)?,
            Some(_) => {}
            None if self.asides.hides(path) => return Err(404),
            None => self.tree.remove(path).map_err(status)?,
        }
        self.asides.forget(path);
        self.locks.forget(path);
        Ok(Answer::only(204))
    }

    /// The path that another address in a request leads to.
    fn below_top(&self, address: &str) -> Result<Vec<String>, u16> {
        let to = match address.split_once("://") {
            Some((_, rest)) => {
                let (host, path) = rest.split_once('/').ok_or(400u16)?;
                if self.host != host {
                    return Err(502);
                }
                path
            }
            None => address,
        };
        let mut to = names(to).ok_or(400u16)?;
        if to.first() != Some(&self.top) {
            return Err(403);
        }
        to.remove(0);
        Ok(to)
    }

    fn move_or_copy(&mut self, head: &Head, from: &Names, moves: bool) -> Done {
        let to = self.below_top(head.header("Destination").ok_or(400u16)?)?;
        if from.is_empty() || to.is_empty() || from == to || (is_in(&to, from) && !same(&to, from)) {
            return Err(403);
        }
        self.has_folder(&to)?;
        self.may_change(head, &to)?;
        if moves {
            self.may_change(head, from)?;
        }
        let node = self.node(from)?;
        // Another way to write the same name leads to what is moved, which is not in the way.
        let there = if same(from, &to) { None } else { self.node(&to).ok() };
        if there.is_some() && head.header("Overwrite").is_some_and(|value| value.eq_ignore_ascii_case("F")) {
            return Err(412);
        }
        // A folder is not put in the place of anything, nor anything in its place: what is in it would be gone.
        if there.as_ref().is_some_and(|there| there.file.is_none() || node.file.is_none()) {
            return Err(403);
        }
        let alone = head.header("Depth") == Some("0");
        self.bring(from, &to, node.file.as_ref().map(|file| file.size), moves, alone)?;
        if moves {
            self.locks.forget(from);
        }
        Ok(Answer::only(if there.is_some() { 204 } else { 201 }))
    }

    /// Move or copy to a place where nothing is, or a file for a file; `size` is `None` for a folder, which is
    /// copied without what is in it when it goes `alone`.
    fn bring(&mut self, from: &Names, to: &Names, size: Option<u64>, moves: bool, alone: bool) -> Result<(), u16> {
        let (is_here, to_here) = (self.asides.at(from).is_some(), self.stays_here(to));
        match size {
            None if is_here && to_here && moves => self.asides.moved(from, to),
            // A folder of the computer's own is not put on the server, nor the other way round.
            None if is_here || to_here => return Err(403),
            None if moves => {
                self.tree.move_to(from, to).map_err(status)?;
                self.asides.moved(from, to);
            }
            None if alone => self.tree.make_folder(to).map_err(status)?,
            None => self.tree.copy_to(from, to).map_err(status)?,
            Some(_) if !is_here && to_here && moves => {
                // The document stays what it is until its name has new contents, or this other name is deleted.
                self.asides.put(to, What::Document(from.to_vec()), now_ms(), false).map_err(status)?;
            }
            Some(_) if !is_here && !to_here => {
                let go = if moves { self.tree.move_to(from, to) } else { self.tree.copy_to(from, to) };
                go.map_err(status)?;
                self.asides.written(to);
                if moves {
                    self.asides.forget(from);
                }
            }
            Some(_) if is_here && moves => return self.bring_back(from, to),
            Some(size) => {
                let copy = if size == 0 { None } else { Some(self.copied(from)?) };
                self.place(to, copy)?;
            }
        }
        Ok(())
    }

    /// Move what stays on this computer.
    fn bring_back(&mut self, from: &Names, to: &Names) -> Result<(), u16> {
        let to_here = self.stays_here(to);
        match self.asides.at(from).map(|aside| &aside.what) {
            // The document gets another name of that kind, or its own one again.
            Some(What::Document(document)) => {
                let document = document.clone();
                if to_here {
                    self.asides.put(to, What::Document(document), now_ms(), false).map_err(status)?;
                } else if document != to {
                    self.tree.move_to(&document, to).map_err(status)?;
                    self.asides.written(to);
                }
                self.asides.take(from);
                Ok(())
            }
            Some(What::File(_)) => {
                let Some(aside) = self.asides.take(from) else { return Err(404) };
                let What::File(file) = aside.what else { return Err(404) };
                // When it cannot go there it stays where it was, as the program expects.
                let kept = file.as_ref().map(|file| self.linked(file)).transpose()?;
                self.place(to, file).inspect_err(|_| {
                    let _ = self.asides.put(from, What::File(kept), now_ms(), false);
                })
            }
            _ => Err(404),
        }
    }

    /// Another name for the same file of this computer.
    fn linked(&self, file: &Spooled) -> Result<Spooled, u16> {
        let at = new_file(&self.folder).map_err(|_| 500u16)?;
        fs::hard_link(&file.at, &at).or_else(|_| fs::copy(&file.at, &at).map(|_| ())).map_err(|_| 507u16)?;
        Ok(Spooled { at, size: file.size })
    }

    /// A copy, on this computer, of the file at `path`.
    fn copied(&mut self, path: &Names) -> Result<Spooled, u16> {
        let mut contents = self.contents(path)?;
        let mut copy = Spooled { at: new_file(&self.folder).map_err(|_| 500u16)?, size: 0 };
        let mut to = fs::File::create_new(&copy.at).map_err(|_| 507u16)?;
        copy.size = std::io::copy(&mut contents, &mut to).map_err(|_| 507u16)?;
        Ok(copy)
    }

    fn lock(&mut self, head: &Head, path: &Names, text: &str) -> Done {
        let asked = asked(head.header("Timeout"));
        let told = |site: &Self, lock: &Lock, folder: bool, status: u16| {
            Answer::xml(status, locked(lock, &address(&site.top, &lock.path, folder))).with("Lock-Token", format!("<{}>", lock.token))
        };
        if text.is_empty() {
            let lock = self.locks.renew(path, &tokens(head), asked).ok_or(412u16)?;
            let folder = self.node(path)?.file.is_none();
            return Ok(told(self, &lock, folder, 200));
        }
        if !asks_exclusive(text) {
            return Err(403);
        }
        let (folder, is_new) = match self.node(path) {
            Ok(node) => (node.file.is_none(), false),
            Err(404) => (false, true),
            Err(why) => return Err(why),
        };
        if is_new {
            self.has_folder(path)?;
        }
        let deep = head.header("Depth") != Some("0");
        let Some(lock) = self.locks.take(path, deep, asked).map_err(|_| 500u16)? else { return Err(423) };
        if is_new {
            // A program takes the name first and writes the file then.
            self.place(path, None).inspect_err(|_| self.locks.forget(path))?;
        }
        Ok(told(self, &lock, folder, if is_new { 201 } else { 200 }))
    }

    fn unlock(&mut self, head: &Head, path: &Names) -> Done {
        let token = tokens(head).pop().ok_or(400u16)?;
        if self.locks.give_back(path, &token) { Ok(Answer::only(204)) } else { Err(409) }
    }
}

/// The part of `size` bytes that a `Range` header asks for: from where, and how many. `None` for a header that is not
/// about one part of the bytes, which then counts as none; `Some(None)` for a part that is not there.
fn part(range: &str, size: u64) -> Option<Option<(u64, u64)>> {
    let (from, to) = range.strip_prefix("bytes=")?.split_once('-')?;
    let number = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit()).then(|| text.parse::<u64>().ok()).flatten();
    if from.is_empty() {
        let last = number(to)?.min(size);
        return Some((last > 0).then(|| (size - last, last)));
    }
    let from = number(from)?;
    let to = if to.is_empty() { u64::MAX } else { number(to)? };
    if to < from {
        return None;
    }
    Some((from < size).then(|| (from, to.min(size - 1) - from + 1)))
}
