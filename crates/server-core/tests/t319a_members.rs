//! T319a: who is in a room and who may change it: the roles' rules over a durable server, the one line a change writes,
//! the rooms whose people are fixed, and what being taken out ends.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::activity::ActivityFilter;
use crewcraft_proto::frame::encode;
use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::members::{Changes, MAX_LISTED_MEMBERS, MemberChange, MemberRole, Members, encode_members};
use crewcraft_proto::new_room::{FoundPeople, MAX_ROOM_PEOPLE};
use crewcraft_proto::push::{Push, encode_push};
use crewcraft_proto::request::{FEATURE_MEMBERS, Request, Response, encode_request, encode_response};
use crewcraft_proto::room_settings::RoomSetting;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::continuation::ContinueError;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_FIXED_ROOM, E_LAST_OWNER, E_NO_SUCH_PERSON, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::MIN_LINK_MS;
use crewcraft_server_core::import::{Bundle, BundleRoom, RoomKind};
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::server::POST_BURST;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const NOW: u64 = 1_800_000_000_000;
const HOUR_MS: u64 = 3_600_000;

use MemberChange::{Add, MakeAdmin, MakeMember, MakeOwner, Remove};

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t319a-{name}-{}", std::process::id()));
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

/// Everyone whose address ends in `example.org`, but for those named.
struct AllBut(&'static [&'static str]);

impl People for AllBut {
    fn includes(&self, email: &str) -> bool {
        email.ends_with("@example.org") && !self.0.contains(&email)
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

const EVERYONE: AllBut = AllBut(&[]);

fn wire(role: Role) -> MemberRole {
    match role {
        Role::Guest => MemberRole::Guest,
        Role::Member => MemberRole::Member,
        Role::Admin => MemberRole::Admin,
        Role::Owner => MemberRole::Owner,
    }
}

fn people(server: &DurableServer, room: &str) -> Vec<(String, Role)> {
    server.server().room(room).unwrap().members()
}

fn role(server: &DurableServer, room: &str, person: &str) -> Option<Role> {
    server.server().room(room).unwrap().role(person)
}

fn head(server: &DurableServer, room: &str) -> u64 {
    server.server().room(room).unwrap().head()
}

/// `actor` asks for `change` to `person`, having seen the role they have.
fn ask(server: &mut DurableServer, actor: &str, room: &str, person: &str, change: MemberChange) -> Result<u64, MemberError> {
    let seen = server.server().room(room).ok().and_then(|room| room.role(person)).map_or(MemberRole::Member, wire);
    server.change_member(actor, &Asked { room, person, change, seen }, &EVERYONE, NOW)
}

/// The change is refused with `why`, and the room is as it was.
#[track_caller]
fn refused(server: &mut DurableServer, actor: &str, room: &str, person: &str, change: MemberChange, why: MemberError) {
    let before = (people(server, room), head(server, room));
    assert_eq!(ask(server, actor, room, person, change), Err(why), "{actor} {change:?} {person}");
    assert_eq!((people(server, room), head(server, room)), before, "a refusal changes nothing");
}

/// The room's lines, oldest first: `(cursor, who made the change, words)`.
fn lines(server: &DurableServer, room: &str, reader: &str) -> Vec<(u64, String, String)> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(reader, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(cursor, event)| (cursor, event.actor, event.html)).collect()
}

fn group(server: &mut DurableServer, with: &[&str]) -> String {
    let with: Vec<String> = with.iter().map(|person| (*person).to_owned()).collect();
    server.create_group(ANA, "Plans", &with, &EVERYONE, NOW).unwrap()
}

#[test]
fn the_roles_decide_who_may_change_whom() {
    let scratch = Scratch::new("roles");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO, CY]);

    // A member changes nobody, and themselves only by leaving.
    refused(&mut server, BO, &room, DEE, Add, MemberError::NotAllowed);
    // Not even to learn who has an account: the answer is the same for someone who has none.
    refused(&mut server, BO, &room, "eve@example.com", Add, MemberError::NotAllowed);
    refused(&mut server, BO, &room, CY, Remove, MemberError::NotAllowed);
    refused(&mut server, BO, &room, BO, MakeAdmin, MemberError::NotAllowed);
    // Someone outside is told what they are told of a room that does not exist.
    assert_eq!(ask(&mut server, DEE, &room, DEE, Add), Err(MemberError::NoSuchRoom));
    assert_eq!(ask(&mut server, ANA, "no-such-room", BO, Remove), Err(MemberError::NoSuchRoom));
    assert_eq!(server.members_of(DEE, &room).err(), server.members_of(DEE, "no-such-room").err());

    // An admin adds and removes members, and touches nobody at or above their own role.
    ask(&mut server, ANA, &room, CY, MakeAdmin).unwrap();
    ask(&mut server, CY, &room, DEE, Add).unwrap();
    assert_eq!(role(&server, &room, DEE), Some(Role::Member));
    refused(&mut server, CY, &room, DEE, MakeAdmin, MemberError::NotAllowed);
    refused(&mut server, CY, &room, DEE, MakeOwner, MemberError::NotAllowed);
    refused(&mut server, CY, &room, ANA, Remove, MemberError::NotAllowed);
    refused(&mut server, CY, &room, ANA, MakeMember, MemberError::NotAllowed);
    ask(&mut server, CY, &room, BO, Remove).unwrap();
    assert_eq!(role(&server, &room, BO), None);

    // The only owner stays one until there is another.
    refused(&mut server, ANA, &room, ANA, Remove, MemberError::LastOwner);
    refused(&mut server, ANA, &room, ANA, MakeAdmin, MemberError::LastOwner);
    ask(&mut server, ANA, &room, CY, MakeOwner).unwrap();
    ask(&mut server, ANA, &room, ANA, MakeMember).unwrap();
    ask(&mut server, ANA, &room, ANA, Remove).unwrap();
    assert_eq!(people(&server, &room), [(CY.to_owned(), Role::Owner), (DEE.to_owned(), Role::Member)]);
    assert_eq!(server.members_of(ANA, &room).err(), Some(MemberError::NoSuchRoom), "who left is outside");
}

#[test]
fn a_change_writes_one_line_that_is_no_message() {
    let scratch = Scratch::new("line");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    let odd = "x<i>&y@example.org";
    let start = head(&server, &room);

    assert_eq!(ask(&mut server, ANA, &room, CY, Add).unwrap(), start + 1, "one event, and its cursor is the answer");
    ask(&mut server, ANA, &room, odd, Add).unwrap();
    ask(&mut server, ANA, &room, CY, MakeAdmin).unwrap();
    ask(&mut server, CY, &room, BO, Remove).unwrap();
    ask(&mut server, CY, &room, CY, Remove).unwrap();
    assert_eq!(head(&server, &room), start + 5);

    let written = lines(&server, &room, ANA);
    let words: Vec<&str> = written.iter().map(|(_, _, words)| words.as_str()).collect();
    assert_eq!(words[0], format!("{ANA} added {CY}."));
    assert!(words[1].contains("&lt;i&gt;&amp;y") && !words[1].contains('<'), "an address is text, not markup: {}", words[1]);
    assert_eq!(words[2], format!("{ANA} made {CY} an admin."));
    assert_eq!(words[3], format!("{CY} removed {BO}."));
    assert_eq!(words[4], format!("{CY} left."));
    assert_eq!(written[3].1, CY, "the line is by who made the change");

    // Nobody has anything to read, and a search for its words finds nothing.
    assert_eq!(server.server().room(&room).unwrap().unread(ANA).unwrap(), 0);
    assert!(server.search(ANA, "added", 10).is_empty() && server.search(ANA, "admin", 10).is_empty());

    // What is already so writes nothing and answers the room's head.
    let settled = head(&server, &room);
    for (person, change) in [(odd, Add), (ANA, MakeOwner), (odd, MakeMember), (BO, Remove)] {
        assert_eq!(ask(&mut server, ANA, &room, person, change), Ok(settled), "{change:?} {person}");
    }
    assert_eq!(head(&server, &room), settled);
}

#[test]
fn every_change_is_there_after_a_restart() {
    let scratch = Scratch::new("restart");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO, CY]);
    ask(&mut server, ANA, &room, BO, MakeAdmin).unwrap();
    ask(&mut server, BO, &room, DEE, Add).unwrap();
    ask(&mut server, ANA, &room, CY, Remove).unwrap();
    ask(&mut server, ANA, &room, BO, MakeOwner).unwrap();
    ask(&mut server, ANA, &room, ANA, MakeAdmin).unwrap();
    let cursor = server.post(&room, DEE, "hello", NOW).unwrap();
    let before = (people(&server, &room), head(&server, &room), lines(&server, &room, BO));
    drop(server);

    let mut server = scratch.open();
    assert_eq!((people(&server, &room), head(&server, &room), lines(&server, &room, BO)), before);
    assert_eq!(cursor, before.1, "a message after the changes keeps its cursor");
    // And the rules go on from there.
    refused(&mut server, ANA, &room, BO, Remove, MemberError::NotAllowed);
    ask(&mut server, BO, &room, CY, Add).unwrap();
}

#[test]
fn an_owner_leaves_the_room_to_an_owner_who_can_still_sign_in() {
    let scratch = Scratch::new("owners");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO, CY]);
    let without_bo = AllBut(&[BO]);
    let stale = |change| Asked { room: &room, person: BO, change, seen: MemberRole::Member };
    // Nobody is added, or given the room, who cannot use the server.
    assert_eq!(server.change_member(ANA, &stale(MakeOwner), &without_bo, NOW), Err(MemberError::NoSuchPerson));
    assert_eq!(
        server.change_member(ANA, &Asked { room: &room, person: DEE, change: Add, seen: MemberRole::Member }, &AllBut(&[DEE]), NOW),
        Err(MemberError::NoSuchPerson)
    );
    assert_eq!(role(&server, &room, DEE), None);
    // But they can still be made less, and taken out.
    ask(&mut server, ANA, &room, BO, MakeOwner).unwrap();
    for change in [Remove, MakeAdmin, MakeMember] {
        let own = Asked { room: &room, person: ANA, change, seen: MemberRole::Owner };
        assert_eq!(server.change_member(ANA, &own, &without_bo, NOW), Err(MemberError::LastOwner), "{change:?}: the other owner is gone");
    }
    assert_eq!(role(&server, &room, ANA), Some(Role::Owner));
    let other = Asked { room: &room, person: BO, change: MakeMember, seen: MemberRole::Owner };
    server.change_member(ANA, &other, &without_bo, NOW).unwrap();
    assert_eq!(role(&server, &room, BO), Some(Role::Member));
}

#[test]
fn a_role_that_changed_since_it_was_seen_is_not_changed_again() {
    let scratch = Scratch::new("seen");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    ask(&mut server, ANA, &room, BO, MakeAdmin).unwrap();
    // Ana's list still says Bo is a member.
    let stale = Asked { room: &room, person: BO, change: MakeOwner, seen: MemberRole::Member };
    assert_eq!(server.change_member(ANA, &stale, &EVERYONE, NOW), Err(MemberError::Changed));
    assert_eq!(role(&server, &room, BO), Some(Role::Admin));
    server.change_member(ANA, &Asked { seen: MemberRole::Admin, ..stale }, &EVERYONE, NOW).unwrap();
    assert_eq!(role(&server, &room, BO), Some(Role::Owner));
}

#[test]
fn a_direct_message_notes_and_an_archive_keep_their_people() {
    let scratch = Scratch::new("fixed");
    let mut server = scratch.open();
    let direct = server.open_direct(ANA, BO, &EVERYONE, NOW).unwrap();
    let notes = server.open_direct(ANA, "", &EVERYONE, NOW).unwrap();
    let bundle = Bundle {
        source: "old".into(),
        rooms: vec![BundleRoom { key: "team".into(), kind: RoomKind::Group, name: "Team".into(), members: vec![ANA.into(), BO.into()] }],
        messages: Vec::new(),
    };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    let archive = server.archive_room("old", "team").unwrap().to_owned();
    for room in [&direct, &notes, &archive] {
        assert_eq!(server.members_of(ANA, room).unwrap().changes, Changes::Fixed);
        refused(&mut server, ANA, room, CY, Add, MemberError::Fixed);
        refused(&mut server, ANA, room, ANA, Remove, MemberError::Fixed);
    }
    refused(&mut server, ANA, &direct, BO, MakeAdmin, MemberError::Fixed);
    let listed: Vec<String> = server.members_of(ANA, &archive).unwrap().people.into_iter().map(|(person, _)| person).collect();
    assert_eq!(listed, [ANA, BO], "an archive lists the people who were in the conversation, and nothing that stands in for them");

    // With someone else in it, what was a direct message lets people go and takes nobody new.
    server.add_member(&direct, ANA, CY, Role::Member).unwrap();
    assert_eq!(server.members_of(BO, &direct).unwrap().changes, Changes::RemovalOnly);
    refused(&mut server, ANA, &direct, DEE, Add, MemberError::Fixed);
    refused(&mut server, ANA, &direct, CY, MakeAdmin, MemberError::Fixed);
    ask(&mut server, CY, &direct, CY, Remove).unwrap();
    assert_eq!(server.members_of(BO, &direct).unwrap().changes, Changes::Fixed, "it is the two of them again");
    drop(server);
    let server = scratch.open();
    assert_eq!(server.members_of(ANA, &direct).unwrap().changes, Changes::Fixed);
    assert_eq!(server.members_of(ANA, &notes).unwrap().changes, Changes::Fixed);
}

#[test]
fn a_room_is_filled_to_what_a_new_one_can_have() {
    let scratch = Scratch::new("full");
    let mut server = scratch.open();
    let with: Vec<String> = (0..MAX_ROOM_PEOPLE).map(|n| format!("p{n:03}@example.org")).collect();
    let room = server.create_group(ANA, "Everyone", &with, &EVERYONE, NOW).unwrap();
    refused(&mut server, ANA, &room, BO, Add, MemberError::Full);
    ask(&mut server, ANA, &room, &with[0], Remove).unwrap();
    ask(&mut server, ANA, &room, BO, Add).unwrap();
}

#[test]
fn the_list_is_cut_at_its_limit_and_still_has_who_asked() {
    let scratch = Scratch::new("list");
    let mut server = scratch.open();
    let last = "zed@example.org";
    let mut members: Vec<String> = (0..MAX_LISTED_MEMBERS + 40).map(|n| format!("p{n:04}@example.org")).collect();
    members.push(last.to_owned());
    let bundle = Bundle {
        source: "old".into(),
        rooms: vec![BundleRoom { key: "all".into(), kind: RoomKind::Group, name: "All hands".into(), members }],
        messages: Vec::new(),
    };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    let archive = server.archive_room("old", "all").unwrap().to_owned();
    let listed = server.members_of(last, &archive).unwrap();
    assert!(listed.more && listed.people.len() == MAX_LISTED_MEMBERS);
    assert_eq!(listed.people.last().map(|(person, _)| person.as_str()), Some(last));
    assert!(listed.people.windows(2).all(|pair| pair[0].0 < pair[1].0), "in order, each once");

    let room = group(&mut server, &[BO]);
    let listed = server.members_of(BO, &room).unwrap();
    assert_eq!((listed.mine, listed.changes, listed.more), (MemberRole::Member, Changes::Any, false));
    assert_eq!(listed.people, [(ANA.to_owned(), MemberRole::Owner), (BO.to_owned(), MemberRole::Member)]);
}

#[test]
fn changes_come_from_the_message_allowance_and_a_refusal_takes_none_of_it() {
    let scratch = Scratch::new("allowance");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO, CY]);
    // Bo is refused more often than the allowance is large, and can still post all of it.
    for _ in 0..POST_BURST + 5 {
        refused(&mut server, BO, &room, CY, Remove, MemberError::NotAllowed);
    }
    for _ in 0..POST_BURST {
        server.post(&room, BO, "hello", NOW).unwrap();
    }
    // Ana uses hers up on changes, and the next one waits.
    for turn in 0..POST_BURST {
        ask(&mut server, ANA, &room, CY, if turn % 2 == 0 { MakeAdmin } else { MakeMember }).unwrap();
    }
    refused(&mut server, ANA, &room, CY, MakeAdmin, MemberError::RateLimited);
    refused(&mut server, ANA, &room, BO, Remove, MemberError::RateLimited);
    let later = Asked { room: &room, person: BO, change: Remove, seen: MemberRole::Member };
    server.change_member(ANA, &later, &EVERYONE, NOW + HOUR_MS).unwrap();
}

#[test]
fn someone_taken_out_is_out_of_the_call_and_their_guest_links_close() {
    let scratch = Scratch::new("out");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO, CY]);
    let invite = |server: &mut DurableServer, host: &str| {
        let draft = GuestMeetingDraft {
            room: room.clone(),
            start_ms: NOW + HOUR_MS,
            duration: 30,
            title: "Visit".into(),
            agenda: String::new(),
            host_name: "Host".into(),
            expires_ms: NOW + MIN_LINK_MS + HOUR_MS,
            lobby: true,
            confirm_direct: false,
        };
        let GuestReply::Created { lobby, .. } = server.guest_meeting_save(host, &GuestMeetingChange::Create(draft), NOW).unwrap() else {
            panic!("a new guest meeting")
        };
        lobby.meeting
    };
    let (of_bo, of_cy, of_ana) = (invite(&mut server, BO), invite(&mut server, CY), invite(&mut server, ANA));
    let call = server.call_start(&room, ANA, false, NOW).unwrap();
    server.call_join(&room, BO, call, NOW + 1).unwrap();
    server.post(&room, ANA, "@bo look at this", NOW).unwrap();
    let told = |server: &DurableServer| server.activity(BO, ActivityFilter::All).items.iter().any(|item| item.room == room);
    assert!(told(&server), "Bo's activity has the mention");

    ask(&mut server, ANA, &room, BO, Remove).unwrap();
    assert!(!told(&server), "and nothing of the room once he is out of it");
    assert!(!server.open_call(&room).unwrap().present.contains_key(BO), "removed means out of the call at once");
    ask(&mut server, CY, &room, CY, Remove).unwrap();
    let closed = |server: &mut DurableServer, meeting| server.guest_lobby(ANA, meeting, NOW + 2).unwrap().closed;
    assert!(closed(&mut server, of_bo), "no stranger is let in by a link of someone who was taken out");
    assert!(closed(&mut server, of_cy), "nor by one of someone who left");
    assert!(!closed(&mut server, of_ana));
    drop(server);
    let mut server = scratch.open();
    assert!(closed(&mut server, of_bo) && closed(&mut server, of_cy) && !closed(&mut server, of_ana));
    assert!(!told(&server));
    // What he was told there went with him: it is not back when he is.
    ask(&mut server, ANA, &room, BO, Add).unwrap();
    assert!(!told(&server));
}

#[test]
fn someone_taken_out_does_not_come_back_by_continuing_the_archive() {
    let scratch = Scratch::new("continue");
    let mut server = scratch.open();
    let bundle = Bundle {
        source: "old".into(),
        rooms: vec![BundleRoom { key: "team".into(), kind: RoomKind::Group, name: "Team".into(), members: vec![ANA.into(), BO.into(), CY.into()] }],
        messages: Vec::new(),
    };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    let archive = server.archive_room("old", "team").unwrap().to_owned();
    let room = server.continue_archive(&archive, ANA, NOW).unwrap();
    assert_eq!(role(&server, &room, ANA), Some(Role::Owner));
    assert_eq!(server.continue_archive(&archive, BO, NOW).unwrap(), room);

    // Who left on their own comes back the way they came.
    ask(&mut server, CY, &room, CY, Remove).unwrap();
    assert_eq!(server.continue_archive(&archive, CY, NOW).unwrap(), room);
    assert!(role(&server, &room, CY).is_some());

    ask(&mut server, ANA, &room, BO, Remove).unwrap();
    assert_eq!(server.continue_archive(&archive, BO, NOW), Err(ContinueError::TakenOut));
    drop(server);
    let mut server = scratch.open();
    assert_eq!(server.continue_archive(&archive, BO, NOW), Err(ContinueError::TakenOut), "a restart is no way back either");
    assert_eq!(role(&server, &room, BO), None);
    // Until someone puts them back.
    ask(&mut server, ANA, &room, BO, Add).unwrap();
    ask(&mut server, BO, &room, BO, Remove).unwrap();
    assert_eq!(server.continue_archive(&archive, BO, NOW).unwrap(), room);
}

#[test]
fn someone_put_back_in_a_room_they_hid_is_shown_it() {
    let scratch = Scratch::new("hidden");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    server.set_room_setting(&room, BO, RoomSetting::Hidden, true).unwrap();
    ask(&mut server, BO, &room, BO, Remove).unwrap();
    ask(&mut server, ANA, &room, BO, Add).unwrap();
    let hidden = |server: &DurableServer| server.server().room(&room).unwrap().room_settings(BO).unwrap().0.hidden;
    assert!(!hidden(&server));
    drop(server);
    assert!(!hidden(&scratch.open()), "after a restart as well");
}

fn framed(id: u32, request: &Request) -> Vec<u8> {
    encode(&encode_request(id, request).unwrap()).unwrap()
}

fn answer(id: u32, cursor: u64) -> Vec<u8> {
    encode(&encode_response(id, &Response::Ok { cursor }).unwrap()).unwrap()
}

/// The bytes a connection answers `request` with.
fn asked(connection: &mut Connection, server: &mut DurableServer, id: u32, request: &Request) -> Vec<u8> {
    connection.receive_durable_with(server, &EVERYONE, &framed(id, request), NOW).unwrap()
}

#[test]
fn over_the_wire_an_app_lists_and_changes_and_reads_the_line() {
    let scratch = Scratch::new("wire");
    let mut server = scratch.open();
    let room = group(&mut server, &[BO]);
    let start = head(&server, &room);
    let mut ana = Connection::with_features(ANA, FEATURE_MEMBERS);

    let listed = Members {
        mine: MemberRole::Owner,
        changes: Changes::Any,
        more: false,
        people: vec![(ANA.to_owned(), MemberRole::Owner), (BO.to_owned(), MemberRole::Member)],
    };
    let mut expected = answer(1, 2);
    expected.extend(encode(&encode_members(1, &listed).unwrap()).unwrap());
    assert_eq!(asked(&mut ana, &mut server, 1, &Request::ListMembers { room: room.clone() }), expected);

    let add = Request::ChangeMember { room: room.clone(), person: CY.into(), change: Add, seen: MemberRole::Member };
    assert_eq!(asked(&mut ana, &mut server, 2, &add), answer(2, start + 1));
    assert_eq!(role(&server, &room, CY), Some(Role::Member));

    // Bo's app reads the line as words; one from before this is told only that something happened there.
    let sync = Request::Sync { room: room.clone(), cursor: start };
    let line = Push::RoomLine { room: room.clone(), cursor: start + 1, text: format!("{ANA} added {CY}.") };
    let mut expected = answer(3, start + 1);
    expected.extend(encode(&encode_push(&line).unwrap()).unwrap());
    assert_eq!(asked(&mut Connection::with_features(BO, FEATURE_MEMBERS), &mut server, 3, &sync), expected);
    let mut expected = answer(3, start + 1);
    expected.extend(encode(&encode_push(&Push::Other { room: room.clone(), cursor: start + 1 }).unwrap()).unwrap());
    let mut old = Connection::with_features(BO, 0);
    assert_eq!(asked(&mut old, &mut server, 3, &sync), expected);

    // And that app's requests are refused whole, whatever they ask.
    let refusal = |code: u16| -> Vec<u8> { encode(&encode_response(4, &Response::Error { code, detail: String::new() }).unwrap()).unwrap() };
    let leave = Request::ChangeMember { room: room.clone(), person: BO.into(), change: Remove, seen: MemberRole::Member };
    assert_eq!(asked(&mut old, &mut server, 4, &leave), refusal(E_NOT_ALLOWED));
    assert_eq!(asked(&mut old, &mut server, 4, &Request::ListMembers { room: room.clone() }), refusal(E_NOT_ALLOWED));
    assert_eq!(role(&server, &room, BO), Some(Role::Member));

    // Each refusal has a code of its own.
    let mut bo = Connection::with_features(BO, FEATURE_MEMBERS);
    let change = |person: &str, change, seen| Request::ChangeMember { room: room.clone(), person: person.into(), change, seen };
    let direct = server.open_direct(ANA, BO, &EVERYONE, NOW).unwrap();
    let cases = [
        (true, change(CY, Remove, MemberRole::Member), E_NOT_ALLOWED),
        (false, change("eve@example.com", Add, MemberRole::Member), E_NO_SUCH_PERSON),
        (false, change(BO, MakeAdmin, MemberRole::Admin), E_CONFLICT),
        (false, change(ANA, Remove, MemberRole::Owner), E_LAST_OWNER),
        (false, Request::ChangeMember { room: direct, person: CY.into(), change: Add, seen: MemberRole::Member }, E_FIXED_ROOM),
        (false, Request::ChangeMember { room: "no-such-room".into(), person: CY.into(), change: Add, seen: MemberRole::Member }, E_NO_SUCH_ROOM),
    ];
    for (as_bo, request, code) in cases {
        let connection = if as_bo { &mut bo } else { &mut ana };
        assert_eq!(asked(connection, &mut server, 4, &request), refusal(code), "{request:?}");
    }
}
