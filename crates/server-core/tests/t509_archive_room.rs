//! T509: an owner or an admin archives a room and restores it: who may, what an archived room still does and what it
//! refuses, what a restart keeps, that it is not an imported archive, and what an app is told with its room list.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::find::{Ask, Scope};
use crewcraft_proto::frame::encode;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::reports::Handle;
use crewcraft_proto::request::{FEATURE_MORE, FEATURE_ROOM_DETAILS, Request, Response, encode_request, encode_response, encode_rooms};
use crewcraft_proto::room_details::{ARCHIVED, Detail, encode_archived, encode_details};
use crewcraft_server_core::calls::HEARTBEAT_TIMEOUT_MS;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_BAD_NAME, E_CONFLICT, E_FIXED_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::{Bundle, BundleRoom, RoomKind};
use crewcraft_server_core::meetings::Draft;
use crewcraft_server_core::members::Asked;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::{DescribeError, archived, of};
use crewcraft_server_core::room_service::EventKind;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const NOW: u64 = 1_800_000_000_000;

use Detail::{Archived, Name};

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t509-{name}-{}", std::process::id()));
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
fn plans(server: &mut DurableServer) -> String {
    server.create_group(ANA, "Plans", &[BO.to_owned()], &Everyone, NOW).unwrap()
}

fn archive(server: &mut DurableServer, actor: &str, room: &str) -> Result<u64, DescribeError> {
    server.describe_room(actor, room, Archived, ARCHIVED, NOW)
}

fn restore(server: &mut DurableServer, actor: &str, room: &str) -> Result<u64, DescribeError> {
    server.describe_room(actor, room, Archived, "", NOW)
}

fn last_line(server: &DurableServer, room: &str) -> String {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().rfind(|(_, event)| event.kind == EventKind::RoomLine).unwrap().1.html
}

/// Which kinds of writing Ana, who owns the room and wrote `message` in it, can do there.
fn writes(server: &mut DurableServer, room: &str, message: u64) -> [bool; 7] {
    let draft = Draft { title: "Weekly", start_ms: NOW + 3_600_000, duration: 30, agenda: "" };
    [
        server.post(room, ANA, "hello", NOW).is_ok(),
        server.edit(room, ANA, message, "changed", NOW).is_ok(),
        server.react(room, ANA, message, 1, true, NOW).is_ok(),
        server.pin(room, ANA, message, true, NOW).is_ok(),
        server.schedule_meeting(room, ANA, &draft, NOW).is_ok(),
        server.call_start(room, ANA, false, NOW).is_ok_and(|call| server.call_leave(room, ANA, call, NOW).is_ok()),
        server.delete(room, ANA, message).is_ok(),
    ]
}

#[test]
fn nobody_writes_in_an_archived_room_until_it_is_restored_and_everybody_reads_it() {
    let scratch = Scratch::new("writes");
    let mut server = scratch.open();
    let room = plans(&mut server);
    let message = server.post(&room, ANA, "the plan", NOW).unwrap();
    let head = server.server().room(&room).unwrap().head();

    assert_eq!(archive(&mut server, ANA, &room), Ok(head + 1));
    assert_eq!(last_line(&server, &room), format!("{ANA} archived the room."));
    assert_eq!(archive(&mut server, ANA, &room), Ok(head + 1), "it is said once");
    assert_eq!(writes(&mut server, &room, message), [false; 7]);
    assert_eq!(server.server().room(&room).unwrap().head(), head + 1, "none of it left a trace");
    assert_eq!(server.search(BO, "plan", 10).len(), 1);
    let found = |server: &DurableServer, scope| server.find(BO, &Ask { query: "plan".into(), scope, ..Ask::default() }).0.len();
    assert_eq!((found(&server, Scope::Active), found(&server, Scope::Archive)), (0, 1));

    // Its people come and go as before.
    let add = Asked { room: &room, person: CY, change: MemberChange::Add, seen: MemberRole::Member };
    server.change_member(ANA, &add, &Everyone, NOW).unwrap();
    let leave = Asked { room: &room, person: CY, change: MemberChange::Remove, seen: MemberRole::Member };
    server.change_member(CY, &leave, &Everyone, NOW).unwrap();

    // All of it is as it was after a restart, in either state.
    drop(server);
    let mut server = scratch.open();
    assert_eq!(writes(&mut server, &room, message), [false; 7]);
    restore(&mut server, ANA, &room).unwrap();
    assert_eq!(last_line(&server, &room), format!("{ANA} restored the room."));
    drop(server);
    let mut server = scratch.open();
    assert!(archived(server.server(), std::slice::from_ref(&room)).is_empty());
    assert_eq!(writes(&mut server, &room, message), [true; 7]);
}

#[test]
fn an_owner_or_an_admin_archives_a_room_and_no_other_conversation_can_be() {
    let scratch = Scratch::new("who");
    let mut server = scratch.open();
    let room = plans(&mut server);
    assert_eq!(archive(&mut server, BO, &room), Err(DescribeError::NotAllowed));
    assert_eq!(archive(&mut server, DEE, &room), Err(DescribeError::NoSuchRoom));
    assert_eq!(server.describe_room(ANA, &room, Archived, "no", NOW), Err(DescribeError::BadText));
    let admin = Asked { room: &room, person: BO, change: MemberChange::MakeAdmin, seen: MemberRole::Member };
    server.change_member(ANA, &admin, &Everyone, NOW).unwrap();
    archive(&mut server, BO, &room).unwrap();
    let member = Asked { room: &room, person: BO, change: MemberChange::MakeMember, seen: MemberRole::Admin };
    server.change_member(ANA, &member, &Everyone, NOW).unwrap();
    assert_eq!(restore(&mut server, BO, &room), Err(DescribeError::NotAllowed));

    // What was a direct message may become one again, and nobody could restore that.
    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    let notes = server.open_direct(ANA, "", &Everyone, NOW).unwrap();
    assert_eq!(archive(&mut server, ANA, &notes), Err(DescribeError::Fixed));
    assert_eq!(archive(&mut server, ANA, &direct), Err(DescribeError::Fixed));
    server.add_member(&direct, ANA, CY, Role::Member).unwrap();
    server.describe_room(ANA, &direct, Name, "The three of us", NOW).unwrap();
    assert_eq!(archive(&mut server, ANA, &direct), Err(DescribeError::Fixed));
}

#[test]
fn a_room_is_not_archived_under_a_call() {
    let scratch = Scratch::new("call");
    let mut server = scratch.open();
    let room = plans(&mut server);
    server.call_start(&room, BO, false, NOW).unwrap();
    assert_eq!(archive(&mut server, ANA, &room), Err(DescribeError::InCall));
    // Bo's computer went off: the call is over without anybody leaving it.
    server.describe_room(ANA, &room, Archived, ARCHIVED, NOW + 2 * HEARTBEAT_TIMEOUT_MS).unwrap();
}

#[test]
fn it_is_not_an_imported_archive() {
    let scratch = Scratch::new("imported");
    let mut server = scratch.open();
    let room = plans(&mut server);
    let message = server.post(&room, ANA, "not nice", NOW).unwrap();
    server.report(&room, BO, message, "", NOW).unwrap();
    let old = BundleRoom { key: "team".into(), kind: RoomKind::Group, name: "Team".into(), members: vec![ANA.into(), BO.into()] };
    let bundle = Bundle { source: "old".into(), rooms: vec![old], messages: Vec::new() };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    let imported = server.archive_room("old", "team").unwrap().to_owned();
    archive(&mut server, ANA, &room).unwrap();

    assert_eq!(archived(server.server(), &[imported.clone(), room.clone()]), std::slice::from_ref(&room));
    assert_eq!(restore(&mut server, ANA, &imported), Err(DescribeError::Fixed));
    assert!(server.continue_archive(&room, ANA, NOW).is_err(), "it is restored, not continued elsewhere");
    // A new colleague is put in what was imported, never in a room its people put away.
    server.put_in_archives(DEE, true, false).unwrap();
    assert!(server.server().room(&imported).unwrap().role(DEE).is_some());
    assert!(server.server().room(&room).unwrap().role(DEE).is_none());
    let kinds: Vec<_> = server.about_rooms().into_iter().map(|about| (about.slug == room, about.archive, about.put_away)).collect();
    assert!(kinds.contains(&(true, false, true)) && kinds.contains(&(false, true, false)), "{kinds:?}");

    // Archiving a room does not keep a message a moderator deletes.
    let open = server.handle_reports(CY, None).unwrap().listed;
    assert!(open[0].deletable);
    server.handle_reports(CY, Some((Handle::Delete, open[0].number))).unwrap();
    assert!(server.search(BO, "nice", 10).is_empty());
    drop(server);
    assert!(scratch.open().search(BO, "nice", 10).is_empty());
}

fn framed(id: u32, request: &Request) -> Vec<u8> {
    encode(&encode_request(id, request).unwrap()).unwrap()
}

fn answer(id: u32, response: &Response) -> Vec<u8> {
    encode(&encode_response(id, response).unwrap()).unwrap()
}

#[test]
fn an_app_that_knows_of_it_reads_which_rooms_are_archived_after_their_names() {
    let scratch = Scratch::new("wire");
    let mut server = scratch.open();
    let room = plans(&mut server);
    let other = server.create_group(ANA, "Other", &[BO.to_owned()], &Everyone, NOW).unwrap();
    let asked = |connection: &mut Connection, server: &mut DurableServer, id, request: &Request| {
        connection.receive_durable_with(server, &Everyone, &framed(id, request), NOW).unwrap()
    };
    let refusal = |id, code| answer(id, &Response::Error { code, detail: String::new() });
    let ask = |room: &str, text: &str| Request::DescribeRoom { room: room.to_owned(), what: Archived, text: text.to_owned() };
    let mut ana = Connection::with_features(ANA, FEATURE_ROOM_DETAILS | FEATURE_MORE);
    // Who can write (T521) and how long messages are kept (T639) come in frames of their own, which are not what this is about.
    asked(&mut ana, &mut server, 1, &Request::MoreFeatures { features: more::ALL & !more::POSTING & !more::TEAMS & !more::KEEPING });
    let mut old = Connection::with_features(ANA, FEATURE_ROOM_DETAILS | FEATURE_MORE);
    asked(
        &mut old,
        &mut server,
        1,
        &Request::MoreFeatures { features: more::ALL & !more::ARCHIVING & !more::POSTING & !more::TEAMS & !more::KEEPING },
    );

    assert_eq!(asked(&mut old, &mut server, 2, &ask(&room, ARCHIVED)), refusal(2, E_NOT_ALLOWED));
    let head = server.server().room(&room).unwrap().head();
    assert_eq!(asked(&mut ana, &mut server, 2, &ask(&room, ARCHIVED)), answer(2, &Response::Ok { cursor: head + 1 }));

    let mut listed = vec![room.clone(), other.clone()];
    listed.sort_unstable();
    let mut expected = answer(3, &Response::Ok { cursor: 2 });
    expected.extend(encode(&encode_rooms(3, &listed).unwrap()).unwrap());
    expected.extend(encode(&encode_details(3, &of(server.server(), &listed, true)).unwrap()).unwrap());
    assert_eq!(asked(&mut old, &mut server, 3, &Request::ListRooms), expected, "an app from before is told nothing it does not know");
    expected.extend(encode(&encode_archived(3, std::slice::from_ref(&room)).unwrap()).unwrap());
    assert_eq!(asked(&mut ana, &mut server, 3, &Request::ListRooms), expected);

    let direct = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    server.call_start(&other, BO, false, NOW).unwrap();
    assert_eq!(asked(&mut ana, &mut server, 4, &ask(&room, "no")), refusal(4, E_BAD_NAME));
    assert_eq!(asked(&mut ana, &mut server, 4, &ask(&direct, ARCHIVED)), refusal(4, E_FIXED_ROOM));
    assert_eq!(asked(&mut ana, &mut server, 4, &ask(&other, ARCHIVED)), refusal(4, E_CONFLICT));
}
