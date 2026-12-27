//! T442: a mention can name everyone in the room, or one person by their whole address, and whoever it names is told: their
//! Activity gets a row and their app hears that the message is for them. The app and the server share the rule.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::activity::{ActivityFilter, ActivityKind, decode_snapshot};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::mention::{mentions, resolve, typing};
use crewcraft_proto::push::{MAX_MENTIONS, Push, decode_push};
use crewcraft_proto::request::{FEATURE_ACTIVITY, Request, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::journal::Journal;
use crewcraft_server_core::op::{Op, encode_op};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const OTHER_BO: &str = "bo@example.com";
const CY: &str = "cy@example.org";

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
    fn new(name: &str, people: &[&str]) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t442-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        for person in people {
            server.add_member(&room, ANA, person, Role::Member).unwrap();
        }
        Self { path, server, room }
    }

    fn post(&mut self, text: &str) -> u64 {
        self.server.post(&self.room, ANA, text, T0).unwrap()
    }

    fn ask(&mut self, user: &str, request: &Request) -> Vec<Vec<u8>> {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = Connection::with_features(user, FEATURE_ACTIVITY).receive_durable(&mut self.server, &bytes, T0 + 9).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        std::iter::from_fn(|| decoder.next_frame().unwrap()).skip(1).collect()
    }

    /// The messages `user`'s Activity says mention them, oldest first.
    fn told(&mut self, user: &str) -> Vec<u64> {
        let frames = self.ask(user, &Request::ListActivity { filter: ActivityFilter::Mentions });
        let items = decode_snapshot(&frames[0]).unwrap().1.items;
        assert!(items.iter().all(|item| matches!(item.kind, ActivityKind::Message { mentioned: true, .. })));
        items.iter().rev().map(|item| item.target).collect()
    }

    /// The messages and edits whose push to `user`'s app names them.
    fn pushed(&mut self, user: &str) -> Vec<u64> {
        let frames = self.ask(user, &Request::Sync { room: self.room.clone(), cursor: 0 });
        let named = frames.iter().filter_map(|frame| match decode_push(frame).unwrap() {
            Push::Posted { cursor, mentions, .. } | Push::Edited { cursor, mentions, .. } => {
                mentions.iter().any(|name| name == user).then_some(cursor)
            }
            _ => None,
        });
        named.collect()
    }
}

fn names(text: &str) -> Vec<String> {
    mentions(text).into_iter().map(|(_, name)| name).collect()
}

#[test]
fn a_whole_address_is_a_mention() {
    let long = format!("{}@example.org", "a".repeat(40));
    for (text, named) in [
        ("@Ana@Example.org", vec![ANA]),
        ("(@ana@example.org), then @bo.", vec![ANA, "bo"]),
        ("ask @ana@example.org.", vec![ANA]),
        ("@a.b+c@example.org-", vec!["a.b+c@example.org"]),
        (&format!("@{long}"), vec![&long]),
        // Without a host that could be one, only the name before it counts.
        ("@ana@bo", vec!["ana"]),
        ("@ana@.org", vec!["ana"]),
        ("@ana@", vec!["ana"]),
        ("write to ana@example.org", vec![]),
        ("`@ana@example.org`", vec![]),
    ] {
        assert_eq!(names(text), named, "{text}");
        for (range, name) in mentions(text) {
            assert_eq!(text[range].to_lowercase(), format!("@{name}"), "{text}");
        }
    }
}

#[test]
fn the_mention_being_typed_is_found_at_the_cursor() {
    for (before, after, found) in [
        ("@", "", Some((0, 1, ""))),
        ("hé @an", "", Some((4, 7, "an"))),
        ("(@an", "a) hi", Some((1, 5, "an"))),
        ("@ana@exa", "", Some((0, 8, "ana@exa"))),
        ("a `x` @b", "", Some((6, 8, "b"))),
        ("ana@", "", None),
        ("@ana ", "", None),
        ("", "@ana", None),
        ("`@an", "", None),
        ("`a @b", "", None),
        ("é@an", "", None),
    ] {
        let typed = typing(&format!("{before}{after}"), before.len()).map(|(range, name)| (range.start, range.end, name.to_owned()));
        assert_eq!(typed, found.map(|(start, end, name)| (start, end, name.to_owned())), "{before}|{after}");
    }
    assert_eq!(typing("é", 1), None, "not a character's edge");
}

#[test]
fn a_name_that_fits_two_people_names_nobody() {
    let members = [ANA, BO, OTHER_BO].map(str::to_owned);
    let who = |name: &str| resolve([name.to_owned()], &members);
    assert_eq!(who("ana"), [ANA]);
    assert!(who("bo").is_empty() && who("cy").is_empty());
    assert_eq!(who(OTHER_BO), [OTHER_BO]);
    assert_eq!(who("everyone"), [ANA, BO, OTHER_BO]);
    // Someone who is really called that is meant first.
    let called = ["everyone", "ana"].map(str::to_owned);
    assert_eq!(resolve(["everyone".to_owned()], &called), ["everyone"]);
}

#[test]
fn everyone_else_in_the_room_is_told() {
    let mut fixture = Fixture::new("everyone", &[BO, CY]);
    fixture.post("nobody in particular");
    let all = fixture.post("coffee, @Everyone");
    let one = fixture.post("and cake for @bo@example.org");
    for restarted in [false, true] {
        if restarted {
            fixture.server = DurableServer::open(&fixture.path).unwrap();
        }
        assert_eq!((fixture.told(BO), fixture.told(CY)), (vec![all, one], vec![all]), "restarted: {restarted}");
        assert_eq!((fixture.pushed(BO), fixture.pushed(CY)), (vec![all, one], vec![all]), "restarted: {restarted}");
        assert!(fixture.told(ANA).is_empty() && fixture.pushed(ANA).is_empty(), "her own message is no news to her");
    }
}

#[test]
fn an_edit_tells_only_the_people_it_adds() {
    let mut fixture = Fixture::new("edit", &[BO, CY]);
    let room = fixture.room.clone();
    let first = fixture.post("for @bo");
    let seen = |fixture: &mut Fixture, user: &str| {
        let frames = fixture.ask(user, &Request::ListActivity { filter: ActivityFilter::Badge });
        decode_snapshot(&frames[0]).unwrap().1.head
    };
    let before = seen(&mut fixture, BO);
    fixture.server.edit(&room, ANA, first, "for @everyone", T0 + 1).unwrap();
    assert_eq!(fixture.told(CY), [first]);
    fixture.server.edit(&room, ANA, first, "for @bo@example.org and @cy", T0 + 2).unwrap();
    assert_eq!((seen(&mut fixture, BO), seen(&mut fixture, CY)), (before, 1), "told again");
}

#[test]
fn the_reader_is_named_however_many_are() {
    let people: Vec<String> = (0..MAX_MENTIONS + 8).map(|n| format!("p{n:02}@example.org")).collect();
    let mut fixture = Fixture::new("many", &people.iter().map(String::as_str).collect::<Vec<_>>());
    let by_name = people.iter().map(|person| format!("@{person}")).collect::<Vec<_>>().join(" ");
    let (all, listed) = (fixture.post("@everyone"), fixture.post(&by_name));
    for person in [&people[0], &people[MAX_MENTIONS + 7]] {
        assert_eq!(fixture.pushed(person), [all, listed], "{person}");
    }
}

#[test]
fn a_journal_from_before_this_rule_still_opens() {
    let mut fixture = Fixture::new("older", &[BO]);
    fixture.post("for @bo");
    // An older server told him of "@bo@example.com" too, and wrote down that he had seen both.
    fixture.post("for @bo@example.com, who is not here");
    let (mut journal, _) = Journal::open(&fixture.path).unwrap();
    journal.append(&encode_op(&Op::MarkActivitySeen { user: BO.into(), through: 2 }).unwrap()).unwrap();
    drop(journal);
    fixture.server = DurableServer::open(&fixture.path).unwrap();
    let unread = |fixture: &mut Fixture| {
        let frames = fixture.ask(BO, &Request::ListActivity { filter: ActivityFilter::Badge });
        decode_snapshot(&frames[0]).unwrap().1.unread
    };
    assert_eq!(unread(&mut fixture), 0);
    fixture.post("and @bo again");
    assert_eq!(unread(&mut fixture), 1);
}
