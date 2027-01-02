//! T521: an owner or an admin says who can write in a room: everyone, only admins with replies by everyone, or only
//! admins. Who may say it, what each rule lets a member do, what a restart keeps, and what an app is told with its list.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::frame::encode;
use crewcraft_proto::later::Draft;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::polls::NewPoll;
use crewcraft_proto::posting::{Posting, Rule, encode_posting};
use crewcraft_proto::request::{FEATURE_MORE, FEATURE_ROOM_DETAILS, Request, Response, encode_request, encode_response, encode_rooms};
use crewcraft_proto::room_details::{ARCHIVED, Detail, encode_archived, encode_details};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_BAD_NAME, E_FIXED_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::members::Asked;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::{DescribeError, of, posting};
use crewcraft_server_core::room_service::EventKind;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const NOTICES: &str = "service:notices";
const NOW: u64 = 1_800_000_000_000;

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t521-{name}-{}", std::process::id()));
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

/// Ana's room, with Bo in it.
fn news(server: &mut DurableServer) -> String {
    server.create_group(ANA, "News", &[BO.to_owned()], &Everyone, NOW).unwrap()
}

fn say(server: &mut DurableServer, actor: &str, room: &str, rule: Posting) -> Result<u64, DescribeError> {
    server.describe_room(actor, room, Detail::Posting, rule.text(), NOW)
}

fn last_line(server: &DurableServer, room: &str) -> String {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().rfind(|(_, event)| event.kind == EventKind::RoomLine).unwrap().1.html
}

/// A message to `room` for ten minutes from now.
fn draft(room: &str, now: u64) -> Draft {
    Draft { room: room.into(), at_ms: now + 600_000, importance: None, quoted: None, text: "later".into(), files: Vec::new() }
}

/// What a person tries: a post, a quote, a message
/// forwarded here, one for later, a poll and a pin; then a reply.
struct Tries {
    starts: Vec<bool>,
    replies: bool,
}

/// `now` is a minute of its own, so that nobody is held up for writing too much.
fn tries(server: &mut DurableServer, room: &str, person: &str, message: u64, now: u64) -> Tries {
    let notes = server.open_direct(person, "", &Everyone, now).unwrap();
    let note = server.post(&notes, person, "a note", now).unwrap();
    let later = draft(room, now);
    let poll = NewPoll { question: "When?".into(), choices: vec!["Now".into(), "Then".into()], several: false, named: false };
    let starts = vec![
        server.post(room, person, "hello", now).is_ok(),
        server.quote(room, person, message, "as you said", &[], now).is_ok(),
        server.forward(&notes, note, room, person, now).is_ok(),
        server.send_later(person, &later, now).is_ok(),
        server.post_poll(room, person, &poll, now).is_ok(),
        server.pin(room, person, message, true, now).is_ok(),
    ];
    Tries { starts, replies: server.reply(room, person, message, "a reply", now).is_ok() }
}

#[test]
fn each_rule_lets_a_member_do_what_it_says_and_holds_after_a_restart() {
    let scratch = Scratch::new("rules");
    let mut server = scratch.open();
    let room = news(&mut server);
    let message = server.post(&room, ANA, "the news", NOW).unwrap();
    let own = server.post(&room, BO, "mine", NOW).unwrap();
    let asked = NewPoll { question: "Lunch?".into(), choices: vec!["Yes".into(), "No".into()], several: false, named: false };
    let poll = server.post_poll(&room, ANA, &asked, NOW).unwrap();
    let mut minute = NOW;
    for (rule, starts, replies, line) in [
        (Posting::Replies, false, true, "let only admins start posts in this room. Everyone can reply."),
        (Posting::Admins, false, false, "let only admins write in this room."),
        (Posting::Everyone, true, true, "let everyone write in this room."),
    ] {
        let said = say(&mut server, ANA, &room, rule).unwrap();
        assert_eq!(last_line(&server, &room), format!("{ANA} {line}"));
        assert_eq!(say(&mut server, ANA, &room, rule), Ok(said), "it is said once");
        for restarted in [false, true] {
            if restarted {
                drop(server);
                server = scratch.open();
            }
            minute += 60_000;
            let bo = tries(&mut server, &room, BO, message, minute);
            assert!(bo.starts.iter().all(|did| *did == starts), "{rule:?} {:?}", bo.starts);
            assert_eq!(bo.replies, replies, "{rule:?}");
            let ana = tries(&mut server, &room, ANA, message, minute);
            assert!(ana.replies && ana.starts.iter().all(|did| *did), "{rule:?} {:?}", ana.starts);
            // What is no post of its own stays everyone's.
            server.react(&room, BO, message, 1, restarted, minute).unwrap();
            server.vote(&room, BO, poll, if restarted { 1 } else { 2 }, minute).unwrap();
            server.edit(&room, BO, own, &format!("mine, {minute}"), minute).unwrap();
        }
    }
    server.delete(&room, BO, own).unwrap();
}

#[test]
fn a_message_for_later_goes_by_the_rule_of_the_day_it_is_sent() {
    let scratch = Scratch::new("later");
    let mut server = scratch.open();
    let room = news(&mut server);
    let number = server.send_later(BO, &draft(&room, NOW), NOW).unwrap();
    say(&mut server, ANA, &room, Posting::Admins).unwrap();
    server.send_due(number, true, NOW + 600_000).unwrap();
    assert!(server.search(BO, "later", 10).is_empty());
}

#[test]
fn a_service_and_whoever_is_made_an_admin_are_free_of_the_rule() {
    let scratch = Scratch::new("free");
    let mut server = scratch.open();
    let room = news(&mut server);
    server.add_member(&room, ANA, NOTICES, Role::Member).unwrap();
    say(&mut server, ANA, &room, Posting::Admins).unwrap();
    server.post(&room, NOTICES, "a notice", NOW).unwrap();
    let rule = |server: &DurableServer, person| posting(server.server(), std::slice::from_ref(&room), person)[0].1;
    assert_eq!(rule(&server, BO), Rule { posting: Posting::Admins, free: false });
    let admin = Asked { room: &room, person: BO, change: MemberChange::MakeAdmin, seen: MemberRole::Member };
    server.change_member(ANA, &admin, &Everyone, NOW).unwrap();
    server.post(&room, BO, "more news", NOW).unwrap();
    assert_eq!(rule(&server, BO), Rule { posting: Posting::Admins, free: true });
    drop(server);
    let mut server = scratch.open();
    assert_eq!(server.search(ANA, "news", 10).len(), 1, "what was allowed is there again");
    let member = Asked { room: &room, person: BO, change: MemberChange::MakeMember, seen: MemberRole::Admin };
    server.change_member(ANA, &member, &Everyone, NOW).unwrap();
    assert!(server.post(&room, BO, "and more", NOW).is_err());
}

#[test]
fn an_owner_or_an_admin_says_it_and_only_of_a_room() {
    let scratch = Scratch::new("who");
    let mut server = scratch.open();
    let room = news(&mut server);
    assert_eq!(say(&mut server, BO, &room, Posting::Admins), Err(DescribeError::NotAllowed));
    assert_eq!(say(&mut server, CY, &room, Posting::Admins), Err(DescribeError::NoSuchRoom));
    assert_eq!(server.describe_room(ANA, &room, Detail::Posting, "nobody", NOW), Err(DescribeError::BadText));
    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    assert_eq!(say(&mut server, ANA, &direct, Posting::Admins), Err(DescribeError::Fixed));
    server.add_member(&direct, ANA, CY, Role::Member).unwrap();
    assert_eq!(say(&mut server, ANA, &direct, Posting::Admins), Err(DescribeError::Fixed), "it may be a direct message again");
    // An archived room keeps its rule for when it is restored.
    server.describe_room(ANA, &room, Detail::Archived, ARCHIVED, NOW).unwrap();
    say(&mut server, ANA, &room, Posting::Replies).unwrap();
    server.describe_room(ANA, &room, Detail::Archived, "", NOW).unwrap();
    assert!(server.post(&room, BO, "hello", NOW).is_err());
}

fn framed(id: u32, request: &Request) -> Vec<u8> {
    encode(&encode_request(id, request).unwrap()).unwrap()
}

fn answer(id: u32, response: &Response) -> Vec<u8> {
    encode(&encode_response(id, response).unwrap()).unwrap()
}

#[test]
fn an_app_that_knows_of_it_reads_the_rules_after_the_archived_rooms() {
    let scratch = Scratch::new("wire");
    let mut server = scratch.open();
    let room = news(&mut server);
    let open = server.create_group(ANA, "Open", &[BO.to_owned()], &Everyone, NOW).unwrap();
    let asked = |connection: &mut Connection, server: &mut DurableServer, id, request: &Request| {
        connection.receive_durable_with(server, &Everyone, &framed(id, request), NOW).unwrap()
    };
    let connection = |server: &mut DurableServer, person: &str, features| {
        let mut connection = Connection::with_features(person, FEATURE_ROOM_DETAILS | FEATURE_MORE);
        asked(&mut connection, server, 1, &Request::MoreFeatures { features });
        connection
    };
    let refusal = |id, code| answer(id, &Response::Error { code, detail: String::new() });
    let ask = |room: &str, text: &str| Request::DescribeRoom { room: room.to_owned(), what: Detail::Posting, text: text.to_owned() };
    let mut ana = connection(&mut server, ANA, more::ALL & !more::TEAMS & !more::KEEPING);
    let mut bo = connection(&mut server, BO, more::ALL & !more::TEAMS & !more::KEEPING);
    let mut old = connection(&mut server, BO, more::ALL & !more::TEAMS & !more::KEEPING & !more::POSTING);
    let mut old_ana = connection(&mut server, ANA, more::ALL & !more::TEAMS & !more::KEEPING & !more::POSTING);

    assert_eq!(asked(&mut old_ana, &mut server, 2, &ask(&room, "admins")), refusal(2, E_NOT_ALLOWED));
    assert_eq!(asked(&mut ana, &mut server, 2, &ask(&room, "nobody")), refusal(2, E_BAD_NAME));
    let head = server.server().room(&room).unwrap().head();
    assert_eq!(asked(&mut ana, &mut server, 2, &ask(&room, "replies")), answer(2, &Response::Ok { cursor: head + 1 }));

    let mut listed = vec![room.clone(), open];
    listed.sort_unstable();
    let mut expected = answer(3, &Response::Ok { cursor: 2 });
    expected.extend(encode(&encode_rooms(3, &listed).unwrap()).unwrap());
    expected.extend(encode(&encode_details(3, &of(server.server(), &listed, true)).unwrap()).unwrap());
    expected.extend(encode(&encode_archived(3, &[]).unwrap()).unwrap());
    assert_eq!(asked(&mut old, &mut server, 3, &Request::ListRooms), expected, "an app from before is told nothing it does not know");
    let with =
        |free| [expected.clone(), encode(&encode_posting(3, &[(room.clone(), Rule { posting: Posting::Replies, free })]).unwrap()).unwrap()].concat();
    assert_eq!(asked(&mut bo, &mut server, 3, &Request::ListRooms), with(false));
    assert_eq!(asked(&mut ana, &mut server, 3, &Request::ListRooms), with(true));
    let post = Request::Post { room: room.clone(), text: "hello".into() };
    assert_eq!(asked(&mut bo, &mut server, 4, &post), refusal(4, E_NOT_ALLOWED));
    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    assert_eq!(asked(&mut ana, &mut server, 4, &ask(&direct, "admins")), refusal(4, E_FIXED_ROOM));
}
