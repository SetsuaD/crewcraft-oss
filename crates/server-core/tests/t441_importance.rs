//! T441: a message can be marked important or urgent when it is posted. The server keeps the mark with the message, tells
//! only clients that know of marks, and lets nobody send more than a few urgent messages an hour.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_client_core::inbox::Inbox;
use crewcraft_client_core::notify::Settings;
use crewcraft_client_core::room_view::{CurrentWindow, RoomView};
use crewcraft_proto::current::{CurrentPage, CurrentRecord, decode_page};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::importance::Importance::{self, Important, Urgent};
use crewcraft_proto::push::{Push, decode_push, encode_push};
use crewcraft_proto::request::{
    FEATURE_GAP_REPLAY, FEATURE_IMPORTANCE, FEATURE_QUOTES, FEATURE_THREADS, Request, Response, decode_request, decode_response, encode_request,
};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_TOO_MANY_URGENT;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::importance::MAX_URGENT_AN_HOUR;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const HOUR: u64 = 3_600_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const ALL: u32 = FEATURE_IMPORTANCE | FEATURE_QUOTES | FEATURE_THREADS;

/// Ana and Bo are in `plans`; Bo alone is in `site`.
struct Fixture {
    path: PathBuf,
    server: DurableServer,
    plans: String,
    site: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t441-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let plans = server.create_room(ANA, "Plans").unwrap();
        server.add_member(&plans, ANA, BO, Role::Member).unwrap();
        let site = server.create_room(BO, "Site").unwrap();
        Self { path, server, plans, site }
    }

    fn restart(&mut self) {
        self.server = DurableServer::open(&self.path).unwrap();
    }

    /// The frames `user`'s client, which agreed to `features`, is sent for `request`; the answer itself is the first.
    fn ask(&mut self, user: &str, features: u32, request: &Request, now_ms: u64) -> Vec<Vec<u8>> {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = Connection::with_features(user, features).receive_durable(&mut self.server, &bytes, now_ms).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
    }

    /// Ana's client posts `post`, marked: its cursor, or the code of the refusal.
    fn marked(&mut self, importance: Importance, post: Request, now_ms: u64) -> Result<u64, u16> {
        let answer = self.ask(ANA, ALL, &Request::Marked { importance, post: Box::new(post) }, now_ms);
        match decode_response(&answer[0]).unwrap().1 {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(code),
        }
    }

    fn post(&self, text: &str) -> Request {
        Request::Post { room: self.plans.clone(), text: text.into() }
    }

    /// What Bo's client, which agreed to `features`, is told when it reads `plans` from `cursor` on.
    fn pushes(&mut self, features: u32, cursor: u64) -> Vec<Push> {
        let sync = Request::Sync { room: self.plans.clone(), cursor };
        self.ask(BO, features, &sync, T0 + HOUR).iter().skip(1).map(|frame| decode_push(frame).unwrap()).collect()
    }
}

#[test]
fn the_new_shapes_have_exact_bytes_and_only_a_post_can_be_marked() {
    let post = Request::Post { room: "a".into(), text: "b".into() };
    let request = Request::Marked { importance: Urgent, post: Box::new(post) };
    let inner = [1, 0, 0, 0, 9, 0, 1, b'a', 0, 1, b'b'];
    let bytes = [&[71, 0, 0, 0, 9, 2][..], &inner].concat();
    assert_eq!(encode_request(9, &request).unwrap(), bytes);
    assert_eq!(decode_request(&bytes).unwrap(), (9, request.clone()));
    for cut in 0..bytes.len() {
        assert!(decode_request(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    let other_id = [&[71, 0, 0, 0, 8, 2][..], &inner].concat();
    let no_such_mark = [&[71, 0, 0, 0, 9, 3][..], &inner].concat();
    let nested = [&[71, 0, 0, 0, 9, 2][..], &bytes].concat();
    let ping = [&[71, 0, 0, 0, 9, 2][..], &encode_request(9, &Request::Ping).unwrap()].concat();
    for hostile in [other_id, no_such_mark, nested, ping] {
        assert!(decode_request(&hostile).is_err(), "{hostile:?}");
    }
    assert!(encode_request(9, &Request::Marked { importance: Urgent, post: Box::new(request) }).is_err(), "a mark on a mark");

    for (importance, code) in [(Important, 1), (Urgent, 2)] {
        let push = Push::Marked { room: "b".into(), cursor: 3, importance };
        let bytes = [&[91, 0, 1, b'b'][..], &3u64.to_be_bytes(), &[code]].concat();
        assert_eq!(encode_push(&push).unwrap(), bytes);
        assert_eq!(decode_push(&bytes).unwrap(), push);
        for cut in 0..bytes.len() {
            assert!(decode_push(&bytes[..cut]).is_err(), "cut at {cut}");
        }
    }
}

#[test]
fn a_mark_stays_with_its_message_whatever_kind_it_is() {
    let mut fixture = Fixture::new("kept");
    let plans = fixture.plans.clone();
    let plain = fixture.server.post(&plans, ANA, "an ordinary one", T0).unwrap();
    let post = fixture.marked(Important, fixture.post("read this"), T0).unwrap();
    let quote = Request::Quote { room: plans.clone(), quoted: plain, text: "this one".into(), files: Vec::new() };
    let quote = fixture.marked(Urgent, quote, T0 + 1).unwrap();
    let reply = Request::Reply { room: plans.clone(), parent: plain, text: "and in the thread".into() };
    let reply = fixture.marked(Important, reply, T0 + 2).unwrap();
    // Changing the words is not changing how much they matter.
    fixture.server.edit(&plans, ANA, post, "read *this*", T0 + 3).unwrap();
    let marks = [(plain, None), (post, Some(Important)), (quote, Some(Urgent)), (reply, Some(Important))];
    for restarted in [false, true] {
        if restarted {
            fixture.restart();
        }
        for (cursor, mark) in marks {
            assert_eq!(fixture.server.importance_of(&plans, cursor), mark, "{cursor}, restarted: {restarted}");
        }
        assert!(fixture.server.quote_of(&plans, quote).is_some() && fixture.server.parent_of(&plans, reply) == Some(plain));
        let pushes = fixture.pushes(ALL, 0);
        for (cursor, mark) in marks {
            let at = pushes.iter().position(|push| matches!(push, Push::Posted { cursor: at, .. } if *at == cursor)).unwrap();
            let told = pushes.iter().filter_map(|push| match push {
                Push::Marked { cursor: at, importance, .. } if *at == cursor => Some(*importance),
                _ => None,
            });
            assert_eq!(told.collect::<Vec<_>>(), Vec::from_iter(mark), "{cursor}");
            let marked = pushes.iter().position(|push| matches!(push, Push::Marked { cursor: at, .. } if *at == cursor));
            assert!(marked.is_none_or(|marked| marked > at), "the message comes first");
        }
    }
    fixture.server.delete(&plans, ANA, quote).unwrap();
    assert_eq!(fixture.server.importance_of(&plans, quote), None);
    // Sent on, it is an ordinary message.
    let copy = fixture.server.forward(&plans, post, &fixture.site, BO, T0 + 5).unwrap();
    assert_eq!(fixture.server.importance_of(&fixture.site, copy), None);
}

#[test]
fn a_client_that_does_not_know_marks_sees_an_ordinary_message_and_cannot_send_one() {
    let mut fixture = Fixture::new("old");
    let before = fixture.server.server().room(&fixture.plans).unwrap().head();
    let post = fixture.marked(Urgent, fixture.post("read this"), T0).unwrap();
    let old = fixture.pushes(0, before);
    assert!(matches!(&old[..], [Push::Posted { cursor, .. }] if *cursor == post), "{old:?}");
    let quote = Request::Quote { room: fixture.plans.clone(), quoted: post, text: "ok".into(), files: Vec::new() };
    let attempts = [(0, fixture.post("me too")), (FEATURE_IMPORTANCE, quote)];
    for (features, post) in attempts {
        let answer = fixture.ask(BO, features, &Request::Marked { importance: Important, post: Box::new(post) }, T0);
        assert!(matches!(decode_response(&answer[0]).unwrap(), (1, Response::Error { .. })), "{features}");
    }
    assert_eq!(fixture.server.server().room(&fixture.plans).unwrap().head(), post, "nothing was posted");
}

#[test]
fn nobody_sends_more_than_a_few_urgent_messages_an_hour() {
    let mut fixture = Fixture::new("limit");
    let site = Request::Post { room: fixture.site.clone(), text: "not hers".into() };
    // Refused for another reason: it does not count, and its mark goes on nothing else.
    assert!(fixture.marked(Urgent, site, T0).is_err_and(|code| code != E_TOO_MANY_URGENT));
    let after = fixture.server.post(&fixture.plans, ANA, "ordinary", T0).unwrap();
    assert_eq!(fixture.server.importance_of(&fixture.plans, after), None);
    let limit = MAX_URGENT_AN_HOUR as u64;
    for minute in 0..limit {
        fixture.marked(Urgent, fixture.post("now!"), T0 + minute * 60_000).unwrap();
    }
    for restarted in [false, true] {
        if restarted {
            fixture.restart();
        }
        let head = fixture.server.server().room(&fixture.plans).unwrap().head();
        assert_eq!(fixture.marked(Urgent, fixture.post("again!"), T0 + HOUR - 1), Err(E_TOO_MANY_URGENT), "restarted: {restarted}");
        assert_eq!(fixture.server.server().room(&fixture.plans).unwrap().head(), head, "nothing was posted");
    }
    fixture.marked(Important, fixture.post("important is not counted"), T0 + HOUR - 1).unwrap();
    let request = Request::Marked { importance: Urgent, post: Box::new(fixture.post("Bo has his own")) };
    let bo = fixture.ask(BO, ALL, &request, T0 + HOUR - 1);
    assert!(matches!(decode_response(&bo[0]).unwrap(), (1, Response::Ok { .. })));
    // The first of them is an hour old: there is room for one.
    fixture.marked(Urgent, fixture.post("later"), T0 + HOUR).unwrap();
    assert_eq!(fixture.marked(Urgent, fixture.post("and again"), T0 + HOUR), Err(E_TOO_MANY_URGENT));
}

#[test]
fn a_window_of_messages_brings_their_marks() {
    let mut fixture = Fixture::new("page");
    let plans = fixture.plans.clone();
    let post = fixture.marked(Urgent, fixture.post("read this"), T0).unwrap();
    let page = |fixture: &mut Fixture, features: u32| {
        let frames = fixture.ask(BO, FEATURE_GAP_REPLAY | features, &Request::Current { room: plans.clone() }, T0);
        decode_page(&frames[1]).unwrap().1
    };
    let old = page(&mut fixture, 0);
    assert!(!old.records.iter().any(|record| matches!(record, CurrentRecord::Importance { .. })), "{old:?}");
    let new = page(&mut fixture, FEATURE_IMPORTANCE);
    assert!(new.records.contains(&CurrentRecord::Importance { cursor: post, importance: Urgent }), "{new:?}");
}

#[test]
fn the_client_keeps_the_marks_of_its_messages() {
    let message = |cursor| CurrentRecord::Message { cursor, author: BO.into(), html: "<p>x</p>".into(), edited: false, parent: None, sent_ms: None };
    let mark = |cursor| CurrentRecord::Importance { cursor, importance: Important };
    let window = |older, records| {
        let page = CurrentPage { room: "site".into(), head: 9, index: 0, last: true, older, archived: false, records };
        let mut window = CurrentWindow::new("site", 9);
        window.page(page, 200).map(|_| window)
    };
    let mut view = RoomView::new();
    view.install_current(window(true, vec![message(4), mark(4), message(6)]).unwrap()).unwrap();
    assert_eq!(view.marks().keys().copied().collect::<Vec<_>>(), [4]);
    let range = view.unloaded()[0];
    view.install_window(window(false, vec![message(2), message(3), mark(3)]).unwrap(), range, false).unwrap();
    assert_eq!(view.marks().keys().copied().collect::<Vec<_>>(), [3, 4]);
    assert!(window(false, vec![message(4), mark(5)]).is_err(), "it belongs to the message before it");

    // As it happens: the message, then its mark; a deleted message has none.
    let mut fixture = Fixture::new("inbox");
    let post = fixture.marked(Important, fixture.post("read this"), T0).unwrap();
    let mut inbox = Inbox::new(BO, Settings::new(BO));
    inbox.follow(&fixture.plans, false);
    let mut hear = |fixture: &mut Fixture, cursor: u64| {
        for push in fixture.pushes(ALL, cursor) {
            inbox.on_push(push, T0, 0);
        }
        inbox.view(&fixture.plans).unwrap().marks().clone()
    };
    assert_eq!(hear(&mut fixture, 0).into_iter().collect::<Vec<_>>(), [(post, Important)]);
    fixture.server.delete(&fixture.plans, ANA, post).unwrap();
    assert!(hear(&mut fixture, post).is_empty());
}
