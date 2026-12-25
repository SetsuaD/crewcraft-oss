//! T342c: being quoted shows in Activity (REQUIREMENTS "Activity feed"). The author of the quoted message gets one row for
//! the quote reply, which says so also when it mentions them; a client that does not know quotes gets no row it cannot
//! read; and a restart issues the same rows with the same ids.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::activity::{ActivityFilter, ActivityItem, ActivityKind, ActivitySnapshot, decode_snapshot, encode_snapshot};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::request::{FEATURE_ACTIVITY, FEATURE_QUOTES, Request, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const PLAIN: ActivityKind = ActivityKind::Quote { mentioned: false };
const WITH_MENTION: ActivityKind = ActivityKind::Quote { mentioned: true };
const MENTION: ActivityKind = ActivityKind::Message { mentioned: true, replied: false };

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
        let path = std::env::temp_dir().join(format!("crewcraft-t342c-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        for person in [BO, CY] {
            server.add_member(&room, ANA, person, Role::Member).unwrap();
        }
        Self { path, server, room }
    }

    fn quote(&mut self, author: &str, of: u64, text: &str) -> u64 {
        self.server.quote(&self.room, author, of, text, &[], T0 + 1).unwrap()
    }

    /// What `user`'s client gets when it agreed to `features`.
    fn feed(&mut self, user: &str, features: u32, filter: ActivityFilter) -> ActivitySnapshot {
        let bytes = encode(&encode_request(1, &Request::ListActivity { filter }).unwrap()).unwrap();
        let answer = Connection::with_features(user, FEATURE_ACTIVITY | features).receive_durable(&mut self.server, &bytes, T0 + 2).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        decoder.next_frame().unwrap().unwrap();
        decode_snapshot(&decoder.next_frame().unwrap().unwrap()).unwrap().1
    }

    /// `user`'s rows, oldest first: the message and why it is there.
    fn rows(&mut self, user: &str) -> Vec<(u64, ActivityKind)> {
        self.feed(user, FEATURE_QUOTES, ActivityFilter::All).items.iter().rev().map(|item| (item.target, item.kind)).collect()
    }
}

#[test]
fn the_quoted_person_gets_one_row() {
    let mut fixture = Fixture::new("one-row");
    let room = fixture.room.clone();
    let plan = fixture.server.post(&room, ANA, "meet at nine", T0).unwrap();
    let plain = fixture.quote(BO, plan, "works for me");
    let both = fixture.quote(CY, plan, "thanks @ana, and @bo");
    fixture.quote(ANA, plan, "as I said");
    assert_eq!(fixture.rows(ANA), [(plain, PLAIN), (both, WITH_MENTION)], "her own quote of herself is no news");
    assert_eq!(fixture.rows(BO), [(both, MENTION)], "he was mentioned, not quoted");
    let row = fixture.feed(ANA, FEATURE_QUOTES, ActivityFilter::All).items.pop().unwrap();
    assert_eq!((row.actor.as_str(), row.snippet.as_str(), row.parent), (BO, "works for me", None));
    let mentions = fixture.feed(ANA, FEATURE_QUOTES, ActivityFilter::Mentions);
    assert_eq!(mentions.items.iter().map(|item| item.target).collect::<Vec<_>>(), [both]);

    // The row is about the quote reply: it outlives the quoted message, and goes with the reply.
    fixture.server.delete(&room, ANA, plan).unwrap();
    assert_eq!(fixture.rows(ANA).len(), 2);
    fixture.server.delete(&room, BO, plain).unwrap();
    assert_eq!(fixture.rows(ANA), [(both, WITH_MENTION)]);
}

#[test]
fn someone_who_left_gets_no_row() {
    let mut fixture = Fixture::new("left");
    let room = fixture.room.clone();
    let plan = fixture.server.post(&room, CY, "meet at nine", T0).unwrap();
    fixture.server.remove_member(&room, ANA, CY).unwrap();
    fixture.quote(BO, plan, "works for me");
    fixture.server.add_member(&room, ANA, CY, Role::Member).unwrap();
    assert_eq!(fixture.rows(CY), []);
}

#[test]
fn a_mention_added_by_an_edit_keeps_the_quote() {
    let mut fixture = Fixture::new("edit");
    let room = fixture.room.clone();
    let plan = fixture.server.post(&room, ANA, "meet at nine", T0).unwrap();
    let reply = fixture.quote(BO, plan, "works for me");
    fixture.server.edit(&room, BO, reply, "works for me @ana", T0 + 2).unwrap();
    assert_eq!(fixture.rows(ANA), [(reply, WITH_MENTION)]);
}

#[test]
fn a_client_without_quotes_gets_only_rows_it_can_read() {
    let mut fixture = Fixture::new("older");
    let room = fixture.room.clone();
    let plan = fixture.server.post(&room, ANA, "meet at nine", T0).unwrap();
    fixture.quote(BO, plan, "works for me");
    let both = fixture.quote(CY, plan, "thanks @ana");
    for filter in [ActivityFilter::All, ActivityFilter::Mentions, ActivityFilter::Unread] {
        let feed = fixture.feed(ANA, 0, filter);
        assert_eq!(feed.items.iter().map(|item| (item.target, item.kind)).collect::<Vec<_>>(), [(both, MENTION)]);
        assert_eq!(feed.unread, 1, "the badge counts what can be seen");
    }
    assert_eq!(fixture.feed(ANA, FEATURE_QUOTES, ActivityFilter::Badge).unread, 2);
}

#[test]
fn a_restart_issues_the_same_rows() {
    let mut fixture = Fixture::new("restart");
    let room = fixture.room.clone();
    let plan = fixture.server.post(&room, ANA, "meet at nine", T0).unwrap();
    fixture.quote(BO, plan, "works for me");
    fixture.server.mark_activity_seen(ANA, 1).unwrap();
    fixture.quote(CY, plan, "thanks @ana");
    let before = fixture.feed(ANA, FEATURE_QUOTES, ActivityFilter::All);
    assert_eq!((before.head, before.seen, before.unread), (2, 1, 1));
    fixture.server = DurableServer::open(&fixture.path).unwrap();
    assert_eq!(fixture.feed(ANA, FEATURE_QUOTES, ActivityFilter::All), before);
}

#[test]
fn quote_rows_have_exact_bytes_and_no_parent() {
    let row = |kind, parent| {
        let item = ActivityItem { id: 1, room: "r".into(), actor: "a".into(), at_ms: 2, target: 9, parent, kind, snippet: String::new() };
        ActivitySnapshot { head: 1, seen: 0, unread: 1, more: false, items: vec![item] }
    };
    for (kind, byte) in [(PLAIN, 6), (WITH_MENTION, 7)] {
        let bytes = encode_snapshot(3, &row(kind, None)).unwrap();
        assert_eq!(bytes[bytes.len() - 3..], [byte, 0, 0], "the kind, then an empty snippet");
        assert_eq!(decode_snapshot(&bytes).unwrap(), (3, row(kind, None)));
        assert!(encode_snapshot(3, &row(kind, Some(4))).is_err());
    }
}
