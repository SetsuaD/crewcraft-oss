//! T342a: quote replies (REQUIREMENTS 2.1). A message quotes only a live message in the same room; what the quote says
//! is always what that message says now, so an edit changes it and a deletion empties it, also after a restart; quotes
//! go only to a client that agreed to them; and the client keeps each one in step with later edits and deletions.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_client_core::inbox::Inbox;
use crewcraft_client_core::notify::Settings;
use crewcraft_client_core::room_view::{CurrentWindow, Quoted, RoomView};
use crewcraft_proto::current::{CurrentPage, CurrentRecord, decode_page, encode_page};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::push::{Push, decode_push, encode_push};
use crewcraft_proto::quote::{Quote, Said};
use crewcraft_proto::request::{
    FEATURE_GAP_REPLAY, FEATURE_OLDER_MESSAGES, FEATURE_QUOTES, MAX_SNIPPET, Request, Response, WindowFrom, decode_request, decode_response,
    encode_request,
};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_NO_SUCH_MESSAGE, E_NOT_ALLOWED};
use crewcraft_server_core::durable::{DurableServer, StoredFile};
use crewcraft_server_core::quote::QuoteError;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t342a-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        server.add_member(&room, ANA, BO, Role::Member).unwrap();
        Self { path, server, room }
    }

    fn post(&mut self, text: &str) -> u64 {
        self.server.post(&self.room, ANA, text, T0).unwrap()
    }

    fn quote(&mut self, of: u64, text: &str) -> Result<u64, QuoteError> {
        self.server.quote(&self.room, BO, of, text, &[], T0 + 1)
    }

    /// The answer to `request` from a client that agreed to `features`, and the frames after it.
    fn ask(&mut self, features: u32, request: &Request) -> (Response, Vec<Vec<u8>>) {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = Connection::with_features(BO, features).receive_durable(&mut self.server, &bytes, T0 + 2).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        let mut frames = Vec::new();
        while let Some(frame) = decoder.next_frame().unwrap() {
            frames.push(frame);
        }
        (decode_response(&frames.remove(0)).unwrap().1, frames)
    }
}

fn said(of: u64, author: &str, text: &str) -> Quote {
    Quote { of, said: Some(Said { author: author.into(), text: text.into() }) }
}

#[test]
fn the_new_shapes_have_exact_bytes() {
    let request = Request::Quote { room: "r".into(), quoted: 7, text: "ok".into(), files: vec![[5; 16]] };
    let bytes = encode_request(3, &request).unwrap();
    let mut expected = vec![66, 0, 0, 0, 3, 0, 1, b'r'];
    expected.extend_from_slice(&7u64.to_be_bytes());
    expected.extend_from_slice(&[0, 2, b'o', b'k', 1]);
    expected.extend_from_slice(&[5; 16]);
    assert_eq!(bytes, expected);
    assert_eq!(decode_request(&bytes).unwrap(), (3, request));

    let push = |quote| Push::Quoted { room: "r".into(), cursor: 9, quote };
    let mut expected = vec![89, 0, 1, b'r'];
    expected.extend_from_slice(&9u64.to_be_bytes());
    expected.extend_from_slice(&7u64.to_be_bytes());
    let mut gone = expected.clone();
    gone.push(0);
    expected.extend_from_slice(&[1, 0, 1, b'a', 0, 2, b'h', b'i']);
    for (quote, expected) in [(said(7, "a", "hi"), expected), (Quote { of: 7, said: None }, gone)] {
        let bytes = encode_push(&push(quote.clone())).unwrap();
        assert_eq!(bytes, expected);
        assert_eq!(decode_push(&bytes).unwrap(), push(quote));
        assert!((1..bytes.len()).all(|cut| decode_push(&bytes[..cut]).is_err()));
    }
    // Nothing quotes itself, a later message, or no message.
    for of in [0, 9, 10] {
        assert!(encode_push(&push(Quote { of, said: None })).is_err(), "{of}");
        let mut bytes = encode_push(&push(Quote { of: 7, said: None })).unwrap();
        bytes[12..20].copy_from_slice(&of.to_be_bytes());
        assert!(decode_push(&bytes).is_err(), "{of}");
    }
}

#[test]
fn a_message_quotes_only_a_live_message_in_its_room() {
    let mut fixture = Fixture::new("rules");
    let plan = fixture.post("the plan");
    let in_thread = fixture.server.reply(&fixture.room, ANA, plan, "a detail", T0).unwrap();
    let deleted = fixture.post("a mistake");
    let room = fixture.room.clone();
    fixture.server.delete(&room, ANA, deleted).unwrap();
    let elsewhere = fixture.server.create_room(ANA, "Elsewhere").unwrap();
    for n in 0..20 {
        fixture.server.post(&elsewhere, ANA, "not here", T0 + n * 10_000).unwrap();
    }
    let missing = fixture.server.server().room(&room).unwrap().head() + 5;

    let quote = fixture.quote(plan, "looks good").unwrap();
    let detail = fixture.quote(in_thread, "agreed").unwrap();
    for of in [0, deleted, missing] {
        assert_eq!(fixture.quote(of, "refused"), Err(QuoteError::NoSuchMessage), "{of}");
    }
    assert_eq!(fixture.server.quote(&elsewhere, BO, 2, "refused", &[], T0), Err(QuoteError::NoSuchMessage), "a room Bo is not in");
    assert_eq!(fixture.server.server().room(&room).unwrap().head(), detail, "a refused quote posts nothing");
    // It is an ordinary message of the room, in no thread.
    assert_eq!(fixture.server.found(ANA, "looks")[0].cursor, quote);
    assert_eq!(fixture.server.parent_of(&room, detail), None);

    let request = |quoted| Request::Quote { room: room.clone(), quoted, text: "asked".into(), files: Vec::new() };
    let refusal = |code| Response::Error { code, detail: String::new() };
    assert_eq!(fixture.ask(0, &request(plan)).0, refusal(E_NOT_ALLOWED), "a client that did not agree to quotes");
    assert_eq!(fixture.ask(FEATURE_QUOTES, &request(deleted)).0, refusal(E_NO_SUCH_MESSAGE));
    let (Response::Ok { cursor }, _) = fixture.ask(FEATURE_QUOTES, &request(plan)) else { panic!("refused") };
    assert_eq!(fixture.server.quote_of(&room, cursor), Some(said(plan, ANA, "the plan")));
}

#[test]
fn a_quote_says_what_its_message_says_now() {
    let mut fixture = Fixture::new("now");
    let room = fixture.room.clone();
    let plan = fixture.post("the **first** plan");
    let long = fixture.post(&"\u{e9}".repeat(MAX_SNIPPET));
    let quote = fixture.quote(plan, "yes").unwrap();
    let of_long = fixture.quote(long, "all of it").unwrap();
    assert_eq!(fixture.server.quote_of(&room, quote), Some(said(plan, ANA, "the first plan")), "its words, without formatting");
    let start = fixture.server.quote_of(&room, of_long).unwrap().said.unwrap().text;
    assert!(!start.is_empty() && start.len() <= MAX_SNIPPET && start.chars().all(|letter| letter == '\u{e9}'));
    assert_eq!(fixture.server.quote_of(&room, plan), None);

    fixture.server.edit(&room, ANA, plan, "the second plan", T0 + 5).unwrap();
    assert_eq!(fixture.server.quote_of(&room, quote), Some(said(plan, ANA, "the second plan")));
    fixture.server.delete(&room, ANA, plan).unwrap();
    fixture.server.delete(&room, BO, of_long).unwrap();
    for restarted in [false, true] {
        if restarted {
            fixture.server = DurableServer::open(&fixture.path).unwrap();
        }
        assert_eq!(fixture.server.quote_of(&room, quote), Some(Quote { of: plan, said: None }), "restarted: {restarted}");
        assert_eq!(fixture.server.quote_of(&room, of_long), None, "a deleted message quotes nothing");
        assert_eq!(fixture.server.found(ANA, "yes")[0].cursor, quote);
    }
}

#[test]
fn a_quote_reply_can_carry_files() {
    let mut fixture = Fixture::new("files");
    let room = fixture.room.clone();
    let plan = fixture.post("the plan");
    let file = [7; 16];
    let stored = |uploader: &str| StoredFile {
        room: room.clone(),
        uploader: uploader.into(),
        sha256: [1; 32],
        size: 3,
        name: "sketch.png".into(),
        image: None,
    };
    fixture.server.record_file(file, stored(BO)).unwrap();
    fixture.server.record_file([8; 16], stored(ANA)).unwrap();
    let mut send = |files: &[[u8; 16]]| fixture.server.quote(&room, BO, plan, "", files, T0 + 1);
    assert_eq!(send(&[[8; 16]]), Err(QuoteError::BadAttachment), "someone else's file");
    assert!(matches!(send(&[]), Err(QuoteError::Durable(_))), "neither words nor files");
    let quote = send(&[file]).unwrap();
    assert_eq!(send(&[file]), Err(QuoteError::BadAttachment), "a file goes on one message");
    for restarted in [false, true] {
        if restarted {
            fixture.server = DurableServer::open(&fixture.path).unwrap();
        }
        let files: Vec<_> = fixture.server.attachments(&room, quote).into_iter().map(|file| file.name).collect();
        assert_eq!(files, ["sketch.png"], "restarted: {restarted}");
        assert_eq!(fixture.server.quote_of(&room, quote), Some(said(plan, ANA, "the plan")));
    }
}

#[test]
fn quotes_go_only_to_a_client_that_agreed_to_them() {
    let mut fixture = Fixture::new("push");
    let room = fixture.room.clone();
    let plan = fixture.post("the plan");
    let quote = fixture.quote(plan, "yes").unwrap();
    let quoted = said(plan, ANA, "the plan");

    let sync = Request::Sync { room: room.clone(), cursor: 0 };
    let pushes = |frames: Vec<Vec<u8>>| frames.iter().map(|frame| decode_push(frame).unwrap()).collect::<Vec<_>>();
    let mut with = pushes(fixture.ask(FEATURE_QUOTES, &sync).1);
    let at = with.iter().position(|push| matches!(push, Push::Quoted { .. })).unwrap();
    assert!(matches!(&with[at - 1], Push::Posted { cursor, .. } if *cursor == quote), "right after its message");
    assert_eq!(with.remove(at), Push::Quoted { room: room.clone(), cursor: quote, quote: quoted.clone() });
    assert_eq!(pushes(fixture.ask(0, &sync).1), with, "any other client is sent the rest");

    let window = Request::Window { room: room.clone(), after: 0, before: quote + 1, from: WindowFrom::Newest };
    for request in [Request::Current { room: room.clone() }, window] {
        let features = FEATURE_GAP_REPLAY | FEATURE_OLDER_MESSAGES;
        let records = |frames: Vec<Vec<u8>>| frames.iter().flat_map(|frame| decode_page(frame).unwrap().1.records).collect::<Vec<_>>();
        let mut with = records(fixture.ask(features | FEATURE_QUOTES, &request).1);
        assert_eq!(with.pop(), Some(CurrentRecord::Quote { cursor: quote, quote: quoted.clone() }));
        assert_eq!(records(fixture.ask(features, &request).1), with);
    }
}

#[test]
fn the_client_keeps_quotes_in_step() {
    let mut inbox = Inbox::new(ANA, Settings::new(ANA));
    inbox.follow("plans", false);
    let mut push = |push| inbox.on_push(push, T0, 0);
    let room = || "plans".to_owned();
    let posted = |cursor| Push::Posted { room: room(), cursor, author: BO.into(), html: "<p>yes</p>".into(), mentions: Vec::new() };
    // This client does not hold message 1, only a quote of it.
    push(Push::Other { room: room(), cursor: 1 });
    push(posted(2));
    push(Push::Quoted { room: room(), cursor: 2, quote: said(1, ANA, "the plan") });
    push(posted(3));
    push(Push::Quoted { room: room(), cursor: 3, quote: said(2, BO, "yes") });
    let view = |inbox: &Inbox, cursor: u64| inbox.view("plans").unwrap().quotes().get(&cursor).cloned();
    let line = view(&inbox, 2).unwrap();
    assert_eq!((line.of, line.author.as_str(), line.says), (1, ANA, Quoted::Text("the plan".into())));
    assert_eq!(inbox.view("plans").unwrap().cursor(), 3, "a quote advances nothing");

    inbox.on_push(Push::Edited { room: room(), cursor: 4, target: 1, html: "<p>another plan</p>".into(), mentions: Vec::new() }, T0, 0);
    assert_eq!(view(&inbox, 2).unwrap().says, Quoted::Edited("<p>another plan</p>".into()));
    assert_eq!(view(&inbox, 3).unwrap().says, Quoted::Text("yes".into()), "a quote of another message stays");
    inbox.on_push(Push::Deleted { room: room(), cursor: 5, target: 1 }, T0, 0);
    let line = view(&inbox, 2).unwrap();
    assert_eq!((line.author.as_str(), line.says), ("", Quoted::Gone), "nothing of a deleted message stays in a quote");
    inbox.on_push(Push::Deleted { room: room(), cursor: 6, target: 2 }, T0, 0);
    assert_eq!((view(&inbox, 2), view(&inbox, 3).unwrap().says), (None, Quoted::Gone));
}

#[test]
fn a_current_window_brings_its_quotes() {
    let message =
        |cursor| CurrentRecord::Message { cursor, author: BO.into(), html: "<p>yes</p>".into(), edited: false, parent: None, sent_ms: None };
    let page = |older, records| CurrentPage { room: "plans".into(), head: 9, index: 0, last: true, older, archived: false, records };
    let quote = |cursor| CurrentRecord::Quote { cursor, quote: said(1, ANA, "the plan") };
    let good = page(true, vec![message(4), quote(4), message(6)]);
    let bytes = encode_page(1, &good).unwrap();
    assert_eq!(decode_page(&bytes).unwrap().1, good);

    let mut window = CurrentWindow::new("plans", 9);
    assert!(window.page(good, bytes.len() + 4).unwrap());
    let mut view = RoomView::new();
    view.install_current(window).unwrap();
    assert_eq!(view.quotes().keys().copied().collect::<Vec<_>>(), [4]);
    assert_eq!(view.quotes()[&4].says, Quoted::Text("the plan".into()));

    // So does a window of older messages.
    let mut older = CurrentWindow::new("plans", 9);
    older.page(page(false, vec![message(2), message(3), quote(3)]), 200).unwrap();
    let range = view.unloaded()[0];
    view.install_window(older, range, false).unwrap();
    assert_eq!(view.quotes().keys().copied().collect::<Vec<_>>(), [3, 4]);

    // A quote belongs to the message before it, also when that ended the page before.
    for (cursor, belongs) in [(4, true), (5, false)] {
        let mut window = CurrentWindow::new("plans", 9);
        let first = CurrentPage { last: false, ..page(false, vec![message(4)]) };
        assert!(!window.page(first, 200).unwrap());
        let second = CurrentPage { index: 1, ..page(false, vec![quote(cursor)]) };
        assert_eq!(window.page(second, 200).is_ok(), belongs, "{cursor}");
    }
}
