//! T540: an owner or an admin lets a single member post in a room where only admins may: what the member can do then, who
//! may say it and of whom, when it ends, what a restart keeps, and what an app is told with the room's members.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::frame::encode;
use crewcraft_proto::later::Draft;
use crewcraft_proto::members::{MAX_LISTED_MEMBERS, MemberChange, MemberRole, encode_members};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::polls::NewPoll;
use crewcraft_proto::posting::{Posting, decode_posters, encode_posters};
use crewcraft_proto::request::{FEATURE_MEMBERS, FEATURE_MORE, Request, Response, encode_request, encode_response};
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::teams::TeamAsk;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::posting;
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::teams::Done;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const NOW: u64 = 1_800_000_000_000;

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t540-{name}-{}", std::process::id()));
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

/// Ana's room, with Bo and Cy in it, where only admins write.
fn news(server: &mut DurableServer) -> String {
    let room = server.create_group(ANA, "News", &[BO.to_owned(), CY.to_owned()], &Everyone, NOW).unwrap();
    say(server, &room, Posting::Admins);
    room
}

fn say(server: &mut DurableServer, room: &str, rule: Posting) {
    server.describe_room(ANA, room, Detail::Posting, rule.text(), NOW).unwrap();
}

fn change(server: &mut DurableServer, actor: &str, room: &str, person: &str, change: MemberChange) -> Result<u64, MemberError> {
    let seen = server.server().room(room).unwrap().role(person);
    let seen = if seen == Some(Role::Admin) { MemberRole::Admin } else { MemberRole::Member };
    server.change_member(actor, &Asked { room, person, change, seen }, &Everyone, NOW)
}

fn lines(server: &DurableServer, room: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

/// Whether `person` is let post in `room`, by the rule their app is told.
fn free(server: &DurableServer, room: &str, person: &str) -> bool {
    posting(server.server(), &[room.to_owned()], person).iter().any(|(_, rule)| rule.free)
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
fn a_member_who_is_let_post_does_so_like_an_admin_until_it_is_taken_back() {
    let scratch = Scratch::new("let");
    let mut server = scratch.open();
    let room = news(&mut server);
    let message = server.post(&room, ANA, "the news", NOW).unwrap();
    let mut minute = NOW;
    let mut check = |server: &mut DurableServer, bo: bool| {
        for (person, may) in [(BO, bo), (CY, false)] {
            minute += 60_000;
            let did = tries(server, &room, person, message, minute);
            assert!(did.starts.iter().all(|started| *started == may), "{person}: {:?}", did.starts);
            assert_eq!((did.replies, free(server, &room, person)), (may, may), "{person}");
        }
    };
    check(&mut server, false);
    let said = change(&mut server, ANA, &room, BO, MemberChange::AllowPosts).unwrap();
    assert_eq!(lines(&server, &room).last(), Some(&format!("{ANA} allowed {BO} to post in this room.")));
    check(&mut server, true);
    drop(server);
    let mut server = scratch.open();
    check(&mut server, true);
    // It is said once, and changes no role.
    assert!(change(&mut server, ANA, &room, BO, MemberChange::AllowPosts).unwrap() > said);
    assert_eq!(lines(&server, &room).iter().filter(|line| line.contains("allowed")).count(), 1);
    assert_eq!(server.server().room(&room).unwrap().role(BO), Some(Role::Member));
    change(&mut server, ANA, &room, BO, MemberChange::StopPosts).unwrap();
    assert_eq!(lines(&server, &room).last(), Some(&format!("{ANA} no longer allows {BO} to post in this room.")));
    check(&mut server, false);
    drop(server);
    check(&mut scratch.open(), false);
}

#[test]
fn it_ends_with_the_role_the_membership_or_the_rule() {
    let scratch = Scratch::new("ends");
    let mut server = scratch.open();
    let room = news(&mut server);
    type End = fn(&mut DurableServer, &str);
    let ends: [End; 4] = [
        |server, room| {
            change(server, ANA, room, BO, MemberChange::Remove).unwrap();
            change(server, ANA, room, BO, MemberChange::Add).unwrap();
        },
        |server, room| {
            server.remove_member(room, ANA, BO).unwrap();
            server.add_member(room, ANA, BO, Role::Member).unwrap();
        },
        |server, room| {
            change(server, ANA, room, BO, MemberChange::MakeAdmin).unwrap();
            change(server, ANA, room, BO, MemberChange::MakeMember).unwrap();
        },
        |server, room| {
            say(server, room, Posting::Everyone);
            say(server, room, Posting::Admins);
        },
    ];
    for (which, end) in ends.into_iter().enumerate() {
        change(&mut server, ANA, &room, BO, MemberChange::AllowPosts).unwrap();
        // One such rule for another keeps it.
        say(&mut server, &room, Posting::Replies);
        assert!(free(&server, &room, BO), "{which}");
        say(&mut server, &room, Posting::Admins);
        end(&mut server, &room);
        assert!(!free(&server, &room, BO), "{which}");
        drop(server);
        server = scratch.open();
        assert!(!free(&server, &room, BO), "{which}, after a restart");
    }
}

#[test]
fn an_owner_or_an_admin_says_it_of_a_member_of_a_room_with_such_a_rule() {
    let scratch = Scratch::new("who");
    let mut server = scratch.open();
    let room = news(&mut server);
    let allow = |server: &mut DurableServer, actor, room: &str, person| change(server, actor, room, person, MemberChange::AllowPosts);
    assert_eq!(allow(&mut server, BO, &room, BO), Err(MemberError::NotAllowed));
    assert_eq!(allow(&mut server, "dee@example.org", &room, BO), Err(MemberError::NoSuchRoom));
    assert_eq!(allow(&mut server, ANA, &room, "dee@example.org"), Err(MemberError::NoSuchPerson));
    server.add_member(&room, ANA, "gus@example.org", Role::Guest).unwrap();
    assert_eq!(allow(&mut server, ANA, &room, "gus@example.org"), Err(MemberError::NotAllowed));
    let head = server.server().room(&room).unwrap().head();
    assert_eq!(allow(&mut server, ANA, &room, ANA), Ok(head), "an owner posts anyway");
    assert_eq!(change(&mut server, ANA, &room, BO, MemberChange::StopPosts), Ok(head), "nothing to take back");
    change(&mut server, ANA, &room, CY, MemberChange::MakeAdmin).unwrap();
    allow(&mut server, CY, &room, BO).unwrap();
    // Being let post is not being an admin.
    assert_eq!(allow(&mut server, BO, &room, BO), Err(MemberError::NotAllowed));
    say(&mut server, &room, Posting::Everyone);
    assert_eq!(allow(&mut server, ANA, &room, BO), Err(MemberError::Changed));
    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    assert_eq!(allow(&mut server, ANA, &direct, BO), Err(MemberError::Fixed));
}

#[test]
fn in_a_team_it_is_said_for_each_channel() {
    let scratch = Scratch::new("team");
    let mut server = scratch.open();
    let made = |server: &mut DurableServer, ask: TeamAsk| {
        let Ok(Done::Made(room)) = server.team(ANA, &ask, &Everyone, NOW) else { panic!("a room was made") };
        room
    };
    let general = made(&mut server, TeamAsk::Create { name: "Crew".into(), people: vec![BO.into(), CY.into()] });
    let site = made(&mut server, TeamAsk::AddChannel { team: "crew".into(), name: "Site".into(), private: false });
    say(&mut server, &general, Posting::Admins);
    say(&mut server, &site, Posting::Admins);
    // Nobody is added to the channel or taken out of it there, but who posts in it is its own.
    assert_eq!(change(&mut server, ANA, &site, BO, MemberChange::Remove), Err(MemberError::Fixed));
    change(&mut server, ANA, &site, BO, MemberChange::AllowPosts).unwrap();
    assert!(free(&server, &site, BO) && !free(&server, &general, BO));
    // Somebody else joins the team, and somebody leaves it.
    change(&mut server, ANA, &general, "dee@example.org", MemberChange::Add).unwrap();
    assert!(free(&server, &site, BO));
    change(&mut server, ANA, &general, BO, MemberChange::Remove).unwrap();
    change(&mut server, ANA, &general, BO, MemberChange::Add).unwrap();
    assert!(!free(&server, &site, BO));
}

fn framed(id: u32, request: &Request) -> Vec<u8> {
    encode(&encode_request(id, request).unwrap()).unwrap()
}

fn answer(id: u32, response: &Response) -> Vec<u8> {
    encode(&encode_response(id, response).unwrap()).unwrap()
}

#[test]
fn an_app_that_knows_of_it_is_told_who_before_the_members() {
    let scratch = Scratch::new("wire");
    let mut server = scratch.open();
    let room = news(&mut server);
    let asked = |connection: &mut Connection, server: &mut DurableServer, id, request: &Request| {
        connection.receive_durable_with(server, &Everyone, &framed(id, request), NOW).unwrap()
    };
    let connection = |server: &mut DurableServer, features| {
        let mut connection = Connection::with_features(ANA, FEATURE_MEMBERS | FEATURE_MORE);
        asked(&mut connection, server, 1, &Request::MoreFeatures { features });
        connection
    };
    let allow = Request::ChangeMember { room: room.clone(), person: BO.into(), change: MemberChange::AllowPosts, seen: MemberRole::Member };
    let mut old = connection(&mut server, more::ALL & !more::POSTERS);
    let mut ana = connection(&mut server, more::ALL);
    let refused = answer(2, &Response::Error { code: E_NOT_ALLOWED, detail: String::new() });
    assert_eq!(asked(&mut old, &mut server, 2, &allow), refused);
    let head = server.server().room(&room).unwrap().head();
    assert_eq!(asked(&mut ana, &mut server, 2, &allow), answer(2, &Response::Ok { cursor: head + 1 }));
    let list = Request::ListMembers { room: room.clone() };
    let count = answer(3, &Response::Ok { cursor: 3 });
    let members = encode(&encode_members(3, &server.members_of(ANA, &room).unwrap()).unwrap()).unwrap();
    assert_eq!(asked(&mut old, &mut server, 3, &list), [count.clone(), members.clone()].concat());
    let posters = encode_posters(3, &[BO.to_owned()]).unwrap();
    assert_eq!(asked(&mut ana, &mut server, 3, &list), [count, encode(&posters).unwrap(), members].concat());

    // The frame is read back, and nothing else is.
    let two = encode_posters(9, &[BO.to_owned(), CY.to_owned()]).unwrap();
    assert_eq!(decode_posters(&two), Ok((9, vec![BO.to_owned(), CY.to_owned()])));
    assert!((0..two.len()).all(|end| decode_posters(&two[..end]).is_err()));
    assert!(decode_posters(&[two.as_slice(), &[0]].concat()).is_err());
    assert!(encode_posters(9, &[CY.to_owned(), BO.to_owned()]).is_err() && encode_posters(9, &[BO.to_owned(), BO.to_owned()]).is_err());
    let many: Vec<_> = (0..=MAX_LISTED_MEMBERS).map(|index| format!("p{index:04}@example.org")).collect();
    assert!(encode_posters(9, &many).is_err() && encode_posters(9, &many[1..]).is_ok());
    // Two people out of order, written by hand.
    let swapped = [&two[..7], &encode_posters(9, &[CY.to_owned()]).unwrap()[7..], &encode_posters(9, &[BO.to_owned()]).unwrap()[7..]].concat();
    assert!(decode_posters(&swapped).is_err());
}
