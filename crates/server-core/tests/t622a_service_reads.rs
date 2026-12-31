//! T622a: a service account reads a room and replies to a message there (REQUIREMENTS 2.11). It reads only what an owner
//! let it read and only from then on, misses no post, edit or deletion however it asks, and a reply is made once for its
//! key; all of it is the same after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::reports::Handle;
use crewcraft_proto::request::{Request, Response, decode_response, encode_request};
use crewcraft_proto::service_post::decode_posted;
use crewcraft_proto::service_read::{MAX_ROWS, ReadPage, Row, decode_page};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_ACTIVITY_POSITION, E_CONFLICT, E_NO_SUCH_MESSAGE, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::service_post::ServicePostError;
use crewcraft_server_core::service_reads::{LetReadError, ReadError};

const T0: u64 = 1_800_000_000_000;
/// Long enough between two posts that nobody meets the rate limit.
const STEP: u64 = 5_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const BILLING: &str = "service:billing";
const REPORTS: &str = "service:reports";

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    room: String,
    now: u64,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    /// Ana's room, with Bo and two services in it.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t622a-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Hours").unwrap();
        for member in [BO, BILLING, REPORTS] {
            server.add_member(&room, ANA, member, Role::Member).unwrap();
        }
        Self { path, server, room, now: T0 }
    }

    fn tick(&mut self) -> u64 {
        self.now += STEP;
        self.now
    }

    fn post(&mut self, author: &str, text: &str) -> u64 {
        let now = self.tick();
        self.server.post(&self.room, author, text, now).unwrap()
    }

    fn allow(&mut self, service: &str, on: bool) -> bool {
        let now = self.tick();
        self.server.let_service_read(&self.room, ANA, service, on, now).unwrap()
    }

    fn read(&self, service: &str, after: u64) -> (u64, ReadPage) {
        self.server.service_read(&self.room, service, after).unwrap()
    }

    fn reply(&mut self, quoted: u64, key: &str, text: &str) -> Result<(u64, bool), ReadError> {
        let now = self.tick();
        self.server.service_reply(&self.room, BILLING, quoted, key, text, now).map(|posted| (posted.cursor, posted.found))
    }

    fn restart(&mut self) {
        // The first server closes its journal before the second opens it.
        let spare = std::env::temp_dir().join(format!("crewcraft-t622a-spare-{}-{:p}.journal", std::process::id(), &self.now));
        self.server = DurableServer::open(&spare).unwrap();
        self.server = DurableServer::open(&self.path).unwrap();
        let _ = std::fs::remove_file(&spare);
    }

    /// What `connection` answers `request` with: the response and the frame after it, if any.
    fn ask(&mut self, connection: Connection, request: &Request) -> (Response, Option<Vec<u8>>) {
        let now = self.tick();
        let mut connection = connection;
        let answer = connection.receive_durable(&mut self.server, &encode(&encode_request(1, request).unwrap()).unwrap(), now).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        let (_, response) = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap();
        (response, decoder.next_frame().unwrap())
    }
}

fn texts(page: &ReadPage) -> Vec<&str> {
    page.rows.iter().map(|row| row.text.as_str()).collect()
}

#[test]
fn a_service_reads_what_is_written_from_the_moment_it_is_allowed_and_every_change_to_it() {
    let mut f = Fixture::new("changes");
    let before = f.post(ANA, "written before");
    assert_eq!(f.server.service_read(&f.room, BILLING, 0), Err(ReadError::NotAllowed), "being in the room is not enough");
    assert!(f.allow(BILLING, true));
    assert!(!f.allow(BILLING, true), "it may already");

    let first = f.post(ANA, "  2h at *Smith*, `new` [quote](https://example.org/q)\nand a cable ");
    let posted_at = f.now;
    let second = f.post(BO, "lunch");
    let (next, page) = f.read(BILLING, 0);
    assert_eq!(page.rows.iter().map(|row| row.message).collect::<Vec<_>>(), [first, second]);
    let as_written = "2h at *Smith*, `new` [quote](https://example.org/q)\nand a cable";
    let expected = Row {
        message: first,
        changed: first,
        revision: 0,
        posted_ms: posted_at,
        edited_ms: None,
        deleted: false,
        files: false,
        author: ANA.into(),
        parent: None,
        quoted: None,
        text: as_written.into(),
    };
    assert_eq!(page.rows[0], expected);
    assert!(page.rows[0].text == as_written && !page.more, "the text is as it was written, not as it is shown");
    let (same, nothing) = f.read(BILLING, next);
    assert!(nothing.rows.is_empty() && same == next, "nothing new, and the position stays");

    // An edit and a deletion are changes of their own, each message is listed once, and what was before stays hidden.
    let now = f.tick();
    f.server.edit(&f.room, ANA, first, "3h at Smith", now).unwrap();
    let edited_at = f.now;
    f.server.edit(&f.room, ANA, before, "changed now, written before", f.now).unwrap();
    f.server.delete(&f.room, BO, second).unwrap();
    let (last, page) = f.read(BILLING, next);
    assert_eq!(texts(&page), ["3h at Smith", ""]);
    let (edited, deleted) = (&page.rows[0], &page.rows[1]);
    assert!(edited.message == first && edited.revision == 1 && edited.edited_ms == Some(edited_at) && edited.posted_ms == posted_at);
    assert!(deleted.message == second && deleted.deleted && deleted.revision == 0 && deleted.author == BO);
    assert_eq!(f.read(BILLING, 0).1.rows, page.rows, "from the start, each message is there as it is now");
    assert_eq!(f.server.service_read(&f.room, BILLING, last + 1), Err(ReadError::PastEnd));

    f.restart();
    assert_eq!(f.read(BILLING, next), (last, page));
}

#[test]
fn a_service_hears_what_a_moderator_deletes() {
    let mut f = Fixture::new("moderated");
    f.allow(BILLING, true);
    let rude = f.post(ANA, "rude");
    let now = f.tick();
    f.server.report(&f.room, BO, rude, "", now).unwrap();
    let seen = f.read(BILLING, 0).0;
    let number = f.server.handle_reports(BO, None).unwrap().listed[0].number;
    f.server.handle_reports(BO, Some((Handle::Delete, number))).unwrap();
    for _ in 0..2 {
        let row = f.read(BILLING, seen).1.rows.remove(0);
        assert_eq!((row.message, row.deleted, row.text.as_str()), (rude, true, ""));
        f.restart();
    }
}

#[test]
fn threads_quotes_and_the_services_own_posts_say_what_they_are() {
    let mut f = Fixture::new("kinds");
    f.allow(BILLING, true);
    let line = f.post(ANA, "2h");
    let now = f.tick();
    let threaded = f.server.reply(&f.room, BO, line, "which day?", now).unwrap();
    let quoting = f.server.quote(&f.room, BO, line, "this one", &[], now).unwrap();
    let own = f.server.service_post(&f.room, BILLING, "hello", "Reading along", now).unwrap().cursor;
    let check = |page: &ReadPage| {
        let of = |message: u64| page.rows.iter().find(|row| row.message == message).unwrap();
        assert_eq!((of(threaded).parent, of(threaded).quoted), (Some(line), None));
        assert_eq!((of(quoting).parent, of(quoting).quoted), (None, Some(line)));
        assert_eq!(of(own).author, BILLING);
        assert_eq!(page.rows.len(), 4);
    };
    check(&f.read(BILLING, 0).1);
    f.restart();
    check(&f.read(BILLING, 0).1);
}

#[test]
fn an_owner_lets_a_service_read_and_the_room_is_told() {
    let mut f = Fixture::new("owner");
    let told = |f: &Fixture| {
        let since = f.server.server().room(&f.room).unwrap().sync(ANA, 0).unwrap();
        let crewcraft_server_core::cursor_log::Since::Events(events) = since else { panic!("a gap") };
        events.iter().filter(|(_, event)| event.html.contains("billing")).map(|(_, event)| event.html.clone()).collect::<Vec<_>>()
    };
    let now = f.tick();
    let mut ask = |owner: &str, service: &str| f.server.let_service_read(&f.room, owner, service, true, now);
    assert_eq!(ask(BO, BILLING), Err(LetReadError::NotOwner));
    assert_eq!(ask(BILLING, BILLING), Err(LetReadError::NotOwner));
    assert_eq!(ask(ANA, "service:other"), Err(LetReadError::NotInRoom));
    assert_eq!(ask(ANA, BO), Err(LetReadError::NotInRoom), "only a service account is let in this way");
    assert_eq!(f.server.let_service_read("nowhere", ANA, BILLING, true, now), Err(LetReadError::NoSuchRoom));
    assert!(told(&f).is_empty());

    f.allow(BILLING, true);
    f.allow(BILLING, true);
    let lines = told(&f);
    assert!(lines.len() == 1 && lines[0].contains(ANA) && lines[0].contains("from now on"), "{lines:?}");
    let reads = |f: &Fixture| f.server.service_rooms(BILLING).iter().map(|room| (room.slug.clone(), room.reads)).collect::<Vec<_>>();
    assert_eq!(reads(&f), [(f.room.clone(), true)]);
    assert!(f.allow(BILLING, false));
    assert_eq!(told(&f).len(), 2);
    assert_eq!(reads(&f), [(f.room.clone(), false)]);
    assert_eq!(f.server.service_read(&f.room, BILLING, 0), Err(ReadError::NotAllowed));
    f.restart();
    assert_eq!(f.server.service_read(&f.room, BILLING, 0), Err(ReadError::NotAllowed));
    assert_eq!(told(&f).len(), 2);
}

#[test]
fn a_service_that_left_or_was_stopped_starts_again_from_nothing() {
    let mut f = Fixture::new("again");
    f.allow(BILLING, true);
    let from = f.read(BILLING, 0).1.from;
    f.post(ANA, "first");
    f.server.remove_member(&f.room, ANA, BILLING).unwrap();
    assert_eq!(f.server.service_read(&f.room, BILLING, 0), Err(ReadError::NoSuchRoom));
    f.server.add_member(&f.room, ANA, BILLING, Role::Member).unwrap();
    assert_eq!(f.server.service_read(&f.room, BILLING, 0), Err(ReadError::NotAllowed), "back in the room, it has to be allowed again");
    f.post(ANA, "between");
    f.allow(BILLING, true);
    f.post(ANA, "after");
    let check = |f: &Fixture| {
        let page = f.read(BILLING, 0).1;
        assert_eq!(texts(&page), ["after"]);
        assert!(page.from > from, "a reader can tell that it missed something");
    };
    check(&f);
    f.restart();
    check(&f);
}

#[test]
fn each_service_reads_from_its_own_start() {
    let mut f = Fixture::new("two");
    f.allow(BILLING, true);
    let early = f.post(ANA, "early");
    f.allow(REPORTS, true);
    f.post(ANA, "late");
    let now = f.tick();
    // A change now to a message of before the second one's start is not the second one's to see.
    f.server.edit(&f.room, ANA, early, "early, edited", now).unwrap();
    for _ in 0..2 {
        assert_eq!(texts(&f.read(BILLING, 0).1), ["late", "early, edited"]);
        assert_eq!(texts(&f.read(REPORTS, 0).1), ["late"]);
        f.restart();
    }
    f.allow(BILLING, false);
    assert_eq!(texts(&f.read(REPORTS, 0).1), ["late"], "one service's end is not the other's");
}

#[test]
fn a_long_history_comes_in_pages_that_miss_nothing_and_repeat_nothing() {
    let mut f = Fixture::new("pages");
    f.allow(BILLING, true);
    let long = "x".repeat(4000);
    let posted: Vec<u64> = (0..2 * MAX_ROWS).map(|n| f.post(ANA, if n < 100 { &long } else { "short" })).collect();
    let (mut after, mut seen, mut pages) = (0, Vec::new(), 0);
    loop {
        let (next, page) = f.read(BILLING, after);
        assert!(next > after && page.rows.len() <= MAX_ROWS);
        seen.extend(page.rows.iter().map(|row| row.message));
        (after, pages) = (next, pages + 1);
        if !page.more {
            break;
        }
    }
    assert_eq!(seen, posted);
    assert!(pages > 2, "the long messages fill pages by their size, the short ones by their number: {pages}");
}

#[test]
fn a_reply_quotes_its_message_and_is_made_once_for_its_key() {
    let mut f = Fixture::new("reply");
    let before = f.post(ANA, "written before");
    f.allow(BILLING, true);
    let line = f.post(ANA, "2h at Smith");
    let other = f.post(ANA, "1h at Jones");
    let (reply, found) = f.reply(line, "bill:1", "Billed: 2 h").unwrap();
    assert!(!found);
    assert_eq!(f.server.quote_of(&f.room, reply).unwrap().of, line);
    let head = |f: &Fixture| f.server.server().room(&f.room).unwrap().head();
    let made = head(&f);

    let refused = |f: &mut Fixture| {
        assert_eq!(f.reply(line, "bill:1", "Billed: 2 h"), Ok((reply, true)));
        let conflict = Err(ReadError::Post(ServicePostError::Conflict));
        assert_eq!(f.reply(line, "bill:1", "Billed: 3 h"), conflict);
        assert_eq!(f.reply(other, "bill:1", "Billed: 2 h"), conflict, "the same words under another message are another reply");
        let now = f.tick();
        let plain = f.server.service_post(&f.room, BILLING, "bill:1", "Billed: 2 h", now);
        assert_eq!(plain.map(|posted| posted.cursor), Err(ServicePostError::Conflict), "nor is a plain post the reply");
        assert_eq!(f.reply(before, "bill:2", "Billed"), Err(ReadError::NoSuchMessage), "it may not read that one");
        assert_eq!(f.reply(line + 100, "bill:2", "Billed"), Err(ReadError::NoSuchMessage));
        assert_eq!(f.reply(line, "bill 2", "Billed"), Err(ReadError::Post(ServicePostError::BadKey)));
        assert_eq!(head(f), made, "nothing was posted");
    };
    refused(&mut f);
    f.restart();
    refused(&mut f);
    assert_eq!(f.server.quote_of(&f.room, reply).unwrap().of, line);

    // The message is deleted before the retry: the first reply is still found, and no new one can be made.
    f.server.delete(&f.room, ANA, line).unwrap();
    assert_eq!(f.reply(line, "bill:1", "Billed: 2 h"), Ok((reply, true)));
    assert_eq!(f.reply(line, "bill:3", "Billed"), Err(ReadError::NoSuchMessage));
    f.allow(BILLING, false);
    assert_eq!(f.reply(other, "bill:4", "Billed"), Err(ReadError::NotAllowed), "a service that may not read may not reply");
}

#[test]
fn only_a_services_connection_may_ask_and_the_answers_are_these() {
    let mut f = Fixture::new("wire");
    let service = || Connection::new(BILLING).for_service();
    let read = |after: u64, f: &Fixture| Request::ServiceRead { room: f.room.clone(), after };
    let reply = |quoted: u64, text: &str, f: &Fixture| Request::ServiceReply { room: f.room.clone(), quoted, key: "k".into(), text: text.into() };
    let code = |answer: (Response, Option<Vec<u8>>)| match answer {
        (Response::Error { code, .. }, None) => code,
        other => panic!("{other:?}"),
    };
    let ask = read(0, &f);
    assert_eq!(code(f.ask(service(), &ask)), E_NOT_ALLOWED);
    f.allow(BILLING, true);
    let line = f.post(ANA, "2h");
    let direct = Request::ServiceDirect { person: ANA.into(), key: "k".into(), text: "Hello".into() };
    for request in [read(0, &f), reply(line, "Billed", &f), Request::ServiceRooms { after: String::new() }, direct] {
        assert_eq!(code(f.ask(Connection::new(ANA), &request)), E_NOT_ALLOWED, "a person's connection, the room's owner's included");
    }
    let ask = read(0, &f);
    let (Response::Ok { cursor }, Some(page)) = f.ask(service(), &ask) else { panic!("no page") };
    assert_eq!(decode_page(&page).unwrap(), (1, f.read(BILLING, 0).1));
    assert_eq!(cursor, f.read(BILLING, 0).0);
    let ask = reply(line, "Billed", &f);
    for found in [false, true] {
        let (Response::Ok { cursor }, Some(posted)) = f.ask(service(), &ask) else { panic!("not posted") };
        assert_eq!(decode_posted(&posted).unwrap(), (1, found));
        assert_eq!(f.server.quote_of(&f.room, cursor).unwrap().of, line);
    }
    let refusals = [
        (read(1_000, &f), E_ACTIVITY_POSITION),
        (reply(line, "Billed twice", &f), E_CONFLICT),
        (Request::ServiceReply { room: f.room.clone(), quoted: 1, key: "new".into(), text: "x".into() }, E_NO_SUCH_MESSAGE),
        (Request::ServiceRead { room: "nowhere".into(), after: 0 }, E_NO_SUCH_ROOM),
    ];
    for (request, expected) in refusals {
        assert_eq!(code(f.ask(service(), &request)), expected, "{request:?}");
    }
}
