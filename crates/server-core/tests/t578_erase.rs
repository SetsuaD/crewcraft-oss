//! T578: the journal is written again without what deleted and removed messages said. All else is in it as before, with the same
//! numbers; what a case holds keeps its words; and a server goes on in it with what was written meanwhile.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::activity::ActivityFilter;
use crewcraft_proto::later::{Act, Draft};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::polls::NewPoll;
use crewcraft_proto::reports::Handle;
use crewcraft_proto::suggestions::Suggest;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::erase::{EraseError, GoOnError, Rewritten, rewrite};
use crewcraft_server_core::export::{Asked, Span};
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::import::{Bundle, BundleFile, BundleMessage, BundleRoom, RoomKind};
use crewcraft_server_core::keeping::Held;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
/// Long enough between two requests that nobody meets the rate limit.
const STEP: u64 = 5_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const HELPER: &str = "service:helper";
/// Every message that is to go has it, and nothing else.
const GONE: &str = "tangerine";
/// In every one that stays.
const STAYS: &str = "walnut";

struct Everybody;

impl People for Everybody {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn takes_messages(&self, _: &str) -> bool {
        true
    }
}

struct Fixture {
    dir: PathBuf,
    server: Option<DurableServer>,
    room: String,
    now: u64,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server = None;
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    /// Ana's room with Bo and a service that may read it.
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("t578-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut f = Self { dir, server: None, room: String::new(), now: T0 };
        f.restart();
        let server = f.server.as_mut().unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        for member in [BO, HELPER] {
            server.add_member(&room, ANA, member, Role::Member).unwrap();
        }
        server.let_service_read(&room, ANA, HELPER, true, T0).unwrap();
        f.room = room;
        f
    }

    fn restart(&mut self) {
        self.server = None;
        let files = FileStore::open(&self.dir.join("files")).unwrap();
        self.server = Some(DurableServer::open(&self.journal()).unwrap().with_files(files).unwrap());
    }

    fn journal(&self) -> PathBuf {
        self.dir.join("journal")
    }

    /// The server, a while later, and what time it is.
    fn at(&mut self) -> (&mut DurableServer, String, u64) {
        self.now += STEP;
        (self.server.as_mut().unwrap(), self.room.clone(), self.now)
    }

    fn say(&mut self, author: &str, text: &str) -> u64 {
        let (server, room, now) = self.at();
        server.post(&room, author, text, now).unwrap()
    }

    fn delete(&mut self, author: &str, cursor: u64) {
        let (server, room, _) = self.at();
        server.delete(&room, author, cursor).unwrap();
    }

    fn upload(&mut self, name: &str, bytes: &str) -> [u8; 16] {
        let (server, room, now) = self.at();
        let id = server.begin_upload(ANA, &room, name, bytes.len() as u64, Sha256::digest(bytes).into(), now).unwrap();
        server.upload_chunk(ANA, &id, 0, bytes.as_bytes(), now).unwrap();
        server.finish_upload(ANA, &id, now).unwrap()
    }

    fn has(&self, bytes: &str) -> bool {
        FileStore::open(&self.dir.join("files")).unwrap().contains(&Sha256::digest(bytes).into())
    }

    /// Make the new journal from a copy, as the server program does.
    fn rewrite(&self) -> Result<Option<Rewritten>, EraseError> {
        let [copy, new] = ["copy", "new"].map(|name| self.dir.join(name));
        let _ = fs::remove_file(&new);
        fs::copy(self.journal(), &copy).unwrap();
        rewrite(&copy, &new)
    }

    fn go_on(&mut self, new: &Rewritten) -> Result<(), GoOnError> {
        let (new_path, at) = (self.dir.join("new"), self.journal());
        self.server.as_mut().unwrap().go_on_in(&new_path, &at, new.was.length, new.records)
    }

    /// Erase, and how many messages that were.
    fn erase(&mut self) -> usize {
        self.server.as_mut().unwrap().drop_deleted_files().unwrap();
        let Some(new) = self.rewrite().unwrap() else { return 0 };
        self.go_on(&new).unwrap();
        new.messages
    }

    /// How often `word` is on the disk.
    fn written(&self, word: &str) -> usize {
        let bytes = fs::read(self.journal()).unwrap();
        bytes.windows(word.len()).filter(|found| *found == word.as_bytes()).count()
    }

    /// Everything somebody can see of the rooms.
    fn seen(&self) -> String {
        let server = self.server.as_ref().unwrap();
        let mut seen = String::new();
        for about in server.rooms_to_export(Asked::Person(ANA)) {
            let slug = about.slug.clone();
            let found = server.export_room(about, Asked::Room(&slug), Span::ALL).unwrap();
            seen += &format!("{slug} {:?}\n", server.server().room(&slug).unwrap().head());
            for message in found.messages {
                seen += &format!("{:?} {:?} {:?}\n", message.number, message.author, message.html);
            }
            seen += &format!("{:?}\n", server.polls(&slug, BO, 0, 0).map(|polls| polls.polls.map(|polls| polls.polls)));
        }
        for person in [ANA, BO] {
            seen += &format!("{:?}\n", server.activity(person, ActivityFilter::All));
            seen += &format!("{:?}\n", server.search(person, "walnut", 50).iter().map(|hit| hit.cursor).collect::<Vec<_>>());
        }
        seen
    }
}

fn poll(word: &str) -> NewPoll {
    NewPoll { question: format!("{word}?"), choices: vec![format!("{word} pie"), format!("no {word}")], several: false, named: true }
}

fn message(key: &str, text: &str, file: Option<BundleFile>) -> BundleMessage {
    let files = file.into_iter().collect();
    BundleMessage { room: "old".into(), key: key.into(), author: ANA.into(), sent_ms: T0, text: text.into(), files, ..BundleMessage::default() }
}

#[test]
fn nothing_of_a_deleted_message_is_left() {
    let mut f = Fixture::new("all");
    let stays = f.say(BO, "walnut @ana@example.org");
    // As a message of each kind.
    let mentions = f.say(ANA, "tangerine for @bo@example.org");
    let (server, room, now) = f.at();
    server.edit(&room, ANA, mentions, "tangerine, two of them @bo@example.org", now).unwrap();
    server.edit(&room, BO, stays, "walnut again @ana@example.org", now).unwrap();
    let reply = server.reply(&room, ANA, stays, "tangerine", now).unwrap();
    let (server, room, now) = f.at();
    let quote = server.quote(&room, ANA, stays, "tangerine", &[], now).unwrap();
    let asked = server.post_poll(&room, ANA, &poll(GONE), now).unwrap();
    let other = server.post_poll(&room, ANA, &poll(STAYS), now).unwrap();
    server.vote(&room, BO, other, 2, now).unwrap();
    let (server, room, now) = f.at();
    let forwarded = server.forward(&room, mentions, &room, ANA, now).unwrap();
    server.let_service_post(&room, ANA, HELPER, true, now).unwrap();
    let service = server.service_post(&room, HELPER, "key", "tangerine", now).unwrap().cursor;
    let answer = server.service_reply(&room, HELPER, stays, "key-2", "tangerine", now).unwrap().cursor;
    let reported = f.say(BO, "tangerine");
    let (server, room, now) = f.at();
    server.report(&room, ANA, reported, "no tangerine here", now).unwrap();
    // With files: one only here, one that a message that stays has too.
    let files = [f.upload("tangerine.txt", "juice"), f.upload("walnut.txt", "shared")];
    let (server, room, now) = f.at();
    let with_files = server.post_files(&room, ANA, "", &files, now).unwrap();
    let again = f.upload("walnut.txt", "shared");
    let (server, room, now) = f.at();
    server.post_files(&room, ANA, "walnut", &[again], now).unwrap();
    // One that waited and was sent, one that was not sent, and one that waits.
    let draft = |text: &str, at_ms| Draft { room: room.clone(), at_ms, importance: None, quoted: None, text: text.into(), files: Vec::new() };
    let soon = server.send_later(ANA, &draft("tangerine", now + 1), now).unwrap();
    let dropped = server.send_later(ANA, &draft("tangerine", now + 1000 * STEP), now).unwrap();
    server.send_later(ANA, &draft("walnut", now + 1000 * STEP), now).unwrap();
    server.send_due(soon, true, now + 1).unwrap();
    let sent = server.server().room(&room).unwrap().head();
    let (server, room, now) = f.at();
    server.waiting(ANA, Some(&Act::Remove(dropped)), now).unwrap();
    server.open_direct(ANA, HELPER, &Everybody, now).unwrap();
    let suggest = |key: &str, text: &str| Suggest {
        person: ANA.into(),
        room: room.clone(),
        quoted: None,
        key: key.into(),
        text: text.into(),
        note: format!("about {text}"),
    };
    let refused = server.suggest(HELPER, &suggest("a", "tangerine"), &Everybody, now).unwrap().cursor;
    server.suggest(HELPER, &suggest("b", "walnut"), &Everybody, now).unwrap();
    server.waiting(ANA, Some(&Act::Remove(refused)), now).unwrap();

    let all = [mentions, reply, quote, asked, forwarded, service, answer, reported, with_files, sent];
    let (server, _, _) = f.at();
    let report = server.handle_reports(ANA, None).unwrap().listed.remove(0).number;
    server.handle_reports(ANA, Some((Handle::Close, report))).unwrap();
    for cursor in all {
        let (server, room, _) = f.at();
        let author = if [service, answer].contains(&cursor) {
            HELPER
        } else if cursor == reported {
            BO
        } else {
            ANA
        };
        server.delete(&room, author, cursor).unwrap();
    }
    assert!(f.written(GONE) >= all.len() && f.has("juice"));
    let (before, kept) = (f.seen(), f.written(STAYS));
    // The two that were never sent, too, and all but the one that had files and no words.
    assert_eq!(f.erase(), all.len() + 2 - 1);
    assert_eq!(f.written(GONE), 0);
    assert!(!f.has("juice") && f.has("shared"));
    assert_eq!((f.seen(), f.written(STAYS)), (before.clone(), kept));
    assert_eq!(f.erase(), 0, "there is nothing left to do");

    // The server goes on in it, and the next start reads it.
    let new = f.say(ANA, "walnut, new");
    let after = f.seen();
    f.restart();
    assert_eq!(f.seen(), after);
    assert!(after.contains(&format!("{new} ")));
    let (server, room, now) = f.at();
    assert!(server.service_post(&room, HELPER, "key", "tangerine", now).is_err(), "it is not posted twice");
    assert_eq!(server.waiting(ANA, None, now).unwrap().len(), 1);
    assert_eq!(server.suggestions(ANA).iter().map(|one| one.note.as_str()).collect::<Vec<_>>(), ["about walnut"]);
}

#[test]
fn what_an_import_brought_goes_too() {
    let mut f = Fixture::new("import");
    let captured = f.dir.join("old.txt");
    fs::write(&captured, "juice").unwrap();
    let file = BundleFile { name: "tangerine.txt".into(), size: 5, captured: true, source: Some(captured), sha256: None };
    let only_named = BundleFile { name: "tangerine-2.txt".into(), size: 9, captured: false, source: None, sha256: None };
    let rooms = vec![BundleRoom { key: "old".into(), kind: RoomKind::Group, name: "Old talk".into(), members: vec![ANA.into()] }];
    let first = BundleMessage { earlier: vec!["tangerine before".into()], edited_ms: Some(T0 + 1), ..message("a", "tangerine", Some(file)) };
    let messages = vec![first, message("b", "tangerine", Some(only_named)), message("c", "walnut", None)];
    let mut bundle = Bundle { source: "test".into(), rooms, messages };
    let import = |f: &mut Fixture, bundle: &Bundle| assert!(f.at().0.import(bundle, &|_| true, false).unwrap().ok());
    import(&mut f, &bundle);
    for message in &mut bundle.messages[..2] {
        message.deleted = true;
    }
    import(&mut f, &bundle);
    let before = f.seen();
    assert!(f.written(GONE) > 0);
    assert_eq!(f.erase(), 2);
    assert_eq!((f.written(GONE), f.has("juice")), (0, false));
    f.restart();
    assert_eq!(f.seen(), before);
    import(&mut f, &bundle);
    assert_eq!(f.seen(), before);
}

#[test]
fn what_is_held_or_reported_keeps_its_words() {
    let mut f = Fixture::new("held");
    let of_bo = f.say(BO, "words of bo");
    let of_ana = f.say(ANA, "words of ana");
    let file = f.upload("ana.txt", "juice");
    let (server, room, now) = f.at();
    let with_file = server.post_files(&room, ANA, "words with a file", &[file], now).unwrap();
    let draft =
        Draft { room: room.clone(), at_ms: now + 1000 * STEP, importance: None, quoted: None, text: "words for later".into(), files: Vec::new() };
    let waits = server.send_later(ANA, &draft, now).unwrap();
    server.waiting(ANA, Some(&Act::Remove(waits)), now).unwrap();
    for (author, cursor) in [(BO, of_bo), (ANA, of_ana), (ANA, with_file)] {
        f.delete(author, cursor);
    }
    let live = f.say(BO, "words that were reported");
    let (server, room, now) = f.at();
    server.report(&room, ANA, live, "words of a report", now).unwrap();
    server.hold("2026-7", Some(Held::Room(room)), now).unwrap();
    assert_eq!((f.erase(), f.has("juice")), (0, true));

    let (server, _, now) = f.at();
    server.hold("2026-7", None, now).unwrap();
    server.hold("2026-8", Some(Held::Person(ANA.into())), now).unwrap();
    assert_eq!((f.erase(), f.has("juice")), (1, true), "only Bo's");
    assert_eq!(f.written("words of bo"), 0);

    let (server, _, now) = f.at();
    server.hold("2026-8", None, now).unwrap();
    assert_eq!((f.erase(), f.has("juice")), (3, false));
    assert_eq!((f.written("words"), f.written("ana.txt")), (3, 0), "the message that is there, and its open report");

    f.delete(BO, live);
    assert_eq!((f.erase(), f.written("words")), (1, 2), "the report is still to be looked at");
    let (server, room, now) = f.at();
    let draft = Draft { room, at_ms: now + 1, importance: None, quoted: None, text: "words that waited".into(), files: Vec::new() };
    let number = server.send_later(ANA, &draft, now).unwrap();
    server.send_due(number, true, now + 1).unwrap();
    let written = f.written("words that waited");
    assert_eq!((f.erase(), f.written("words that waited")), (0, written), "it was sent, and is there");
}

#[test]
fn a_server_goes_on_with_what_was_written_meanwhile() {
    let mut f = Fixture::new("on");
    let gone = f.say(ANA, "tangerine");
    f.delete(ANA, gone);
    let new = f.rewrite().unwrap().unwrap();
    assert_eq!(f.written(GONE), 1, "nothing is changed yet");
    f.say(BO, "walnut, meanwhile");
    f.go_on(&new).unwrap();
    f.say(BO, "walnut, afterwards");
    assert_eq!((f.written(GONE), f.written(STAYS)), (0, 2));
    let before = f.seen();
    f.restart();
    assert_eq!(f.seen(), before);

    // Not in one made from another journal, and not once something in it is held.
    let gone = f.say(ANA, "tangerine");
    f.delete(ANA, gone);
    let new = f.rewrite().unwrap().unwrap();
    let other = Rewritten { records: new.records - 1, ..new };
    assert_eq!(f.go_on(&other), Err(GoOnError::Other));
    let (server, room, now) = f.at();
    server.hold("2026-7", Some(Held::Room(room)), now).unwrap();
    assert_eq!(f.go_on(&new), Err(GoOnError::Held));
    f.say(BO, "walnut, still here");
    assert_eq!((f.written(GONE), f.written(STAYS)), (1, 3));
}
