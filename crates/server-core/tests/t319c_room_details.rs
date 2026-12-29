//! T319c: a room's name and topic over a durable server: who may change them, what a name and a topic may be, the one
//! line a change writes, the rooms that are named for their people, and what an app is told with its room list.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::direct::encode_directs;
use crewcraft_proto::frame::encode;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::push::{Push, encode_push};
use crewcraft_proto::request::{
    FEATURE_DIRECT, FEATURE_MEMBERS, FEATURE_ROOM_DETAILS, Request, Response, encode_request, encode_response, encode_rooms,
};
use crewcraft_proto::room_details::{Detail, RoomDetail, encode_details};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_BAD_NAME, E_FIXED_ROOM, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::{Bundle, BundleRoom, RoomKind};
use crewcraft_server_core::members::Asked;
use crewcraft_server_core::new_room::{NewRoomError, People};
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::{DescribeError, MAX_TOPIC_CHARS, of};
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::server::POST_BURST;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const NOW: u64 = 1_800_000_000_000;
const HOUR_MS: u64 = 3_600_000;

use Detail::{Name, Topic};

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t319c-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    fn open(&self) -> DurableServer {
        DurableServer::open(&self.0).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Everyone whose address ends in `example.org`.
struct Everyone;

impl People for Everyone {
    fn includes(&self, email: &str) -> bool {
        email.ends_with("@example.org")
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

fn group(server: &mut DurableServer, with: &[&str]) -> String {
    let with: Vec<String> = with.iter().map(|person| (*person).to_owned()).collect();
    server.create_group(ANA, "Plans", &with, &Everyone, NOW).unwrap()
}

fn head(server: &DurableServer, room: &str) -> u64 {
    server.server().room(room).unwrap().head()
}

/// The room's name and topic, as the server has them.
fn details(server: &DurableServer, room: &str) -> (String, String) {
    (server.server().room_name(room).unwrap().to_owned(), server.server().room_topic(room).to_owned())
}

/// The lines the room wrote about itself, oldest first: `(cursor, who made the change, what the log keeps)`.
fn lines(server: &DurableServer, room: &str) -> Vec<(u64, String, String)> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(cursor, event)| (cursor, event.actor, event.html)).collect()
}

/// The change is refused with `why`, and the room is as it was.
#[track_caller]
fn refused(server: &mut DurableServer, actor: &str, room: &str, what: Detail, text: &str, why: DescribeError) {
    let before = (details(server, room), head(server, room));
    assert_eq!(server.describe_room(actor, room, what, text, NOW), Err(why), "{actor} {what:?} {text:?}");
    assert_eq!((details(server, room), head(server, room)), before, "a refusal changes nothing");
}

#[test]
fn an_owner_or_an_admin_gives_the_room_a_name_and_a_topic_and_the_room_says_so() {
    let scratch = Scratch::new("change");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO, CY]);
    let start = head(&server, &room);
    assert_eq!(details(&server, &room), ("Plans".to_owned(), String::new()));

    // The name is tidied as a new room's is, and the room keeps the short name every request knows it by.
    assert_eq!(server.describe_room(ANA, &room, Name, "  Plans   for May ", NOW), Ok(start + 1));
    assert_eq!(details(&server, &room), ("Plans for May".to_owned(), String::new()));
    assert!(server.server().rooms_of(BO).iter().any(|listed| listed.slug == room && listed.name == "Plans for May"));
    // What someone types is never markup in the room's log.
    assert_eq!(server.describe_room(ANA, &room, Topic, "what we <b>ship</b>,    and when", NOW), Ok(start + 2));
    assert_eq!(details(&server, &room).1, "what we <b>ship</b>, and when");
    let said = lines(&server, &room);
    assert_eq!(said[said.len() - 2], (start + 1, ANA.to_owned(), format!("{ANA} renamed the room to Plans for May.")));
    assert_eq!(said[said.len() - 1], (start + 2, ANA.to_owned(), format!("{ANA} changed the topic to what we &lt;b&gt;ship&lt;/b&gt;, and when.")));

    // What the room already has is not said again, however it is typed.
    assert_eq!(server.describe_room(ANA, &room, Name, " Plans for  May", NOW), Ok(start + 2));
    assert_eq!(server.describe_room(ANA, &room, Topic, "what we <b>ship</b>, and when", NOW), Ok(start + 2));
    assert_eq!(head(&server, &room), start + 2);

    // An empty topic takes it away, once.
    assert_eq!(server.describe_room(ANA, &room, Topic, "   ", NOW), Ok(start + 3));
    assert_eq!(details(&server, &room).1, "");
    assert_eq!(lines(&server, &room).last().unwrap().2, format!("{ANA} removed the topic."));
    assert_eq!(server.describe_room(ANA, &room, Topic, "", NOW), Ok(start + 3));

    // A member changes neither; made an admin, they change both.
    refused(&mut server, BO, &room, Name, "Bo's room", DescribeError::NotAllowed);
    refused(&mut server, BO, &room, Topic, "anything", DescribeError::NotAllowed);
    let admin = Asked { room: &room, person: BO, change: MemberChange::MakeAdmin, seen: MemberRole::Member };
    server.change_member(ANA, &admin, &Everyone, NOW).unwrap();
    server.describe_room(BO, &room, Name, "Bo's room", NOW).unwrap();
    server.describe_room(BO, &room, Topic, "anything", NOW).unwrap();
    assert_eq!(details(&server, &room), ("Bo's room".to_owned(), "anything".to_owned()));
}

#[test]
fn a_refusal_says_the_first_thing_that_is_wrong_and_tells_an_outsider_nothing() {
    let scratch = Scratch::new("order");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    let bundle = Bundle {
        source: "old".into(),
        rooms: vec![BundleRoom { key: "team".into(), kind: RoomKind::Group, name: "Team".into(), members: vec![ANA.into(), BO.into()] }],
        messages: Vec::new(),
    };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    let archive = server.archive_room("old", "team").unwrap().to_owned();

    // Someone outside is told what they are told of a room that does not exist, whatever they send.
    for text in ["Mine now", ""] {
        assert_eq!(server.describe_room(DEE, &room, Name, text, NOW), Err(DescribeError::NoSuchRoom));
        assert_eq!(server.describe_room(DEE, "no-such-room", Name, text, NOW), Err(DescribeError::NoSuchRoom));
    }
    // Nor of a conversation whose name is fixed: that it exists is not theirs to learn.
    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    for fixed in [&archive, &direct] {
        assert_eq!(server.describe_room(DEE, fixed, Name, "Mine now", NOW), Err(DescribeError::NoSuchRoom));
    }
    // That the room's name is fixed comes before who is asking, and both before what was typed.
    refused(&mut server, BO, &archive, Name, "", DescribeError::Fixed);
    refused(&mut server, BO, &room, Name, "", DescribeError::NotAllowed);

    // A name is 1 to 64 characters on one line; a topic is at most its length on one line.
    for name in ["", "   ", "two\nlines", "a\u{7}bell"] {
        refused(&mut server, ANA, &room, Name, name, DescribeError::BadText);
    }
    refused(&mut server, ANA, &room, Name, &"é".repeat(65), DescribeError::BadText);
    server.describe_room(ANA, &room, Name, &"é".repeat(64), NOW).unwrap();
    for topic in ["two\nlines", "a\u{7}bell"] {
        refused(&mut server, ANA, &room, Topic, topic, DescribeError::BadText);
    }
    refused(&mut server, ANA, &room, Topic, &"é".repeat(MAX_TOPIC_CHARS + 1), DescribeError::BadText);
    server.describe_room(ANA, &room, Topic, &"é".repeat(MAX_TOPIC_CHARS), NOW).unwrap();

    // Nothing that draws nothing or turns the text around, so no name reads like another by a character nobody sees:
    // not in a rename, not in a topic, and not in the name a room is made with.
    for hides in ["Plans\u{200b}", "\u{202e}snalP", "Plans\u{feff}", "Pl\u{ad}ans", "\u{2066}Plans\u{2069}", "Plans\u{200e}"] {
        refused(&mut server, ANA, &room, Name, hides, DescribeError::BadText);
        refused(&mut server, ANA, &room, Topic, hides, DescribeError::BadText);
        assert!(matches!(server.create_group(ANA, hides, &[], &Everyone, NOW), Err(NewRoomError::BadName(_))), "{hides:?}");
    }
    // What joins and shapes letters and emoji stays.
    let shaped = "family \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{2764}\u{fe0f} \u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";
    server.describe_room(ANA, &room, Topic, shaped, NOW).unwrap();
    assert_eq!(details(&server, &room).1, shaped);
}

#[test]
fn a_direct_message_notes_and_an_archive_are_named_for_their_people() {
    let scratch = Scratch::new("fixed");
    let mut server = scratch.open();
    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    let notes = server.open_direct(ANA, "", &Everyone, NOW).unwrap();
    for room in [&direct, &notes] {
        refused(&mut server, ANA, room, Name, "Ours", DescribeError::Fixed);
        refused(&mut server, ANA, room, Topic, "Ours", DescribeError::Fixed);
    }
    // With someone else in it, what was a direct message is a room like another, and may say what it is for.
    server.add_member(&direct, ANA, CY, Role::Member).unwrap();
    server.describe_room(ANA, &direct, Name, "The three of us", NOW).unwrap();
    refused(&mut server, CY, &direct, Name, "Cy's", DescribeError::NotAllowed);
    assert_eq!(details(&server, &direct).0, "The three of us");

    // Once it is the two of them again, no field would take the topic away, so their apps are not told it.
    server.describe_room(ANA, &direct, Topic, "while Cy was here", NOW).unwrap();
    let listed = |server: &DurableServer| of(server.server(), std::slice::from_ref(&direct), true).remove(0).topic;
    assert_eq!(listed(&server), "while Cy was here");
    server.remove_member(&direct, ANA, CY).unwrap();
    refused(&mut server, ANA, &direct, Topic, "", DescribeError::Fixed);
    assert_eq!(listed(&server), "");
}

#[test]
fn names_and_topics_are_there_after_a_restart() {
    let scratch = Scratch::new("restart");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    let other = server.create_group(ANA, "Other", &[BO.to_owned()], &Everyone, NOW).unwrap();
    server.describe_room(ANA, &room, Name, "First", NOW).unwrap();
    server.describe_room(ANA, &room, Topic, "to go", NOW).unwrap();
    server.describe_room(ANA, &room, Name, "Second", NOW).unwrap();
    server.describe_room(ANA, &room, Topic, "", NOW).unwrap();
    server.describe_room(ANA, &other, Topic, "kept", NOW).unwrap();
    server.post(&room, BO, "after", NOW).unwrap();
    let before = (details(&server, &room), details(&server, &other), lines(&server, &room), head(&server, &room));
    drop(server);
    let mut server = scratch.open();
    assert_eq!((details(&server, &room), details(&server, &other), lines(&server, &room), head(&server, &room)), before);
    assert_eq!(before.0, ("Second".to_owned(), String::new()));
    assert_eq!(before.1, ("Other".to_owned(), "kept".to_owned()));
    // And the server goes on from there.
    assert_eq!(server.describe_room(ANA, &room, Name, "Second", NOW), Ok(before.3));
    assert_eq!(server.describe_room(ANA, &room, Name, "Third", NOW), Ok(before.3 + 1));
}

#[test]
fn changes_come_from_the_message_allowance_and_neither_a_refusal_nor_the_same_text_takes_any() {
    let scratch = Scratch::new("allowance");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    for _ in 0..POST_BURST + 5 {
        refused(&mut server, BO, &room, Name, "Bo's", DescribeError::NotAllowed);
        refused(&mut server, ANA, &room, Name, "", DescribeError::BadText);
        server.describe_room(ANA, &room, Name, "Plans", NOW).unwrap();
    }
    for _ in 0..POST_BURST {
        server.post(&room, BO, "hello", NOW).unwrap();
    }
    for turn in 0..POST_BURST {
        server.describe_room(ANA, &room, Topic, &format!("topic {turn}"), NOW).unwrap();
    }
    refused(&mut server, ANA, &room, Topic, "one more", DescribeError::RateLimited);
    refused(&mut server, ANA, &room, Name, "One more", DescribeError::RateLimited);
    server.describe_room(ANA, &room, Topic, "one more", NOW + HOUR_MS).unwrap();
}

fn framed(id: u32, request: &Request) -> Vec<u8> {
    encode(&encode_request(id, request).unwrap()).unwrap()
}

fn answer(id: u32, cursor: u64) -> Vec<u8> {
    encode(&encode_response(id, &Response::Ok { cursor }).unwrap()).unwrap()
}

fn refusal(id: u32, code: u16) -> Vec<u8> {
    encode(&encode_response(id, &Response::Error { code, detail: String::new() }).unwrap()).unwrap()
}

/// The bytes a connection answers `request` with.
fn asked(connection: &mut Connection, server: &mut DurableServer, id: u32, request: &Request) -> Vec<u8> {
    connection.receive_durable_with(server, &Everyone, &framed(id, request), NOW).unwrap()
}

#[test]
fn over_the_wire_an_app_reads_names_with_its_room_list_changes_them_and_reads_the_line() {
    let scratch = Scratch::new("wire");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    let start = head(&server, &room);
    let mut ana = Connection::with_features(ANA, FEATURE_ROOM_DETAILS | FEATURE_DIRECT | FEATURE_MEMBERS);
    let describe = |room: &str, what, text: &str| Request::DescribeRoom { room: room.to_owned(), what, text: text.to_owned() };

    assert_eq!(asked(&mut ana, &mut server, 1, &describe(&room, Name, "Plans for May")), answer(1, start + 1));
    assert_eq!(asked(&mut ana, &mut server, 2, &describe(&room, Topic, "a <b>plan</b>")), answer(2, start + 2));

    // The details come last after a room list, one for each room listed, and only to an app that asked for them.
    // A room Ana is not in is not among them.
    server.create_group(CY, "Cy's own", &[], &Everyone, NOW).unwrap();
    let listed = [RoomDetail { room: room.clone(), name: "Plans for May".into(), topic: "a <b>plan</b>".into() }];
    let mut expected = answer(3, 1);
    expected.extend(encode(&encode_rooms(3, std::slice::from_ref(&room)).unwrap()).unwrap());
    let without = expected.clone();
    expected.extend(encode(&encode_directs(3, &[]).unwrap()).unwrap());
    expected.extend(encode(&encode_details(3, &listed).unwrap()).unwrap());
    assert_eq!(asked(&mut ana, &mut server, 3, &Request::ListRooms), expected);
    let mut old = Connection::with_features(BO, FEATURE_MEMBERS);
    assert_eq!(asked(&mut old, &mut server, 3, &Request::ListRooms), without);

    // Bo's app reads the line as the words that were typed.
    let sync = Request::Sync { room: room.clone(), cursor: start + 1 };
    let line = Push::RoomLine { room: room.clone(), cursor: start + 2, text: format!("{ANA} changed the topic to a <b>plan</b>.") };
    let mut expected = answer(4, start + 2);
    expected.extend(encode(&encode_push(&line).unwrap()).unwrap());
    assert_eq!(asked(&mut old, &mut server, 4, &sync), expected);

    // An app that did not ask for the feature changes nothing, whoever it is.
    let mut plain = Connection::with_features(ANA, FEATURE_MEMBERS);
    assert_eq!(asked(&mut plain, &mut server, 5, &describe(&room, Name, "Changed")), refusal(5, E_NOT_ALLOWED));
    assert_eq!(details(&server, &room).0, "Plans for May");

    // Each refusal has a code of its own.
    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    let mut bo = Connection::with_features(BO, FEATURE_ROOM_DETAILS);
    assert_eq!(asked(&mut bo, &mut server, 6, &describe(&room, Name, "Bo's")), refusal(6, E_NOT_ALLOWED));
    assert_eq!(asked(&mut ana, &mut server, 6, &describe(&room, Name, "two\nlines")), refusal(6, E_BAD_NAME));
    assert_eq!(asked(&mut ana, &mut server, 6, &describe(&room, Topic, "two\nlines")), refusal(6, E_BAD_NAME));
    assert_eq!(asked(&mut ana, &mut server, 6, &describe(&direct, Topic, "ours")), refusal(6, E_FIXED_ROOM));
    assert_eq!(asked(&mut ana, &mut server, 6, &describe("no-such-room", Topic, "ours")), refusal(6, E_NO_SUCH_ROOM));
}
