//! T507: a person who left is out of every room, and each room keeps an owner who can sign in.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::MIN_LINK_MS;
use crewcraft_server_core::leaving::Left;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::server::POST_BURST;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
/// Added, and has not signed in yet.
const NEW: &str = "new@example.org";
/// Left before.
const OLD: &str = "old@example.org";
const NOW: u64 = 1_800_000_000_000;
const HOUR_MS: u64 = 3_600_000;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t507-{name}-{}", std::process::id()));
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

struct Staff;

impl People for Staff {
    fn includes(&self, email: &str) -> bool {
        [ANA, BO, CY, DEE, NEW].contains(&email)
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn is_expected(&self, email: &str) -> bool {
        email == NEW
    }
}

/// A room of Ana's with `with` in it.
fn room(server: &mut DurableServer, name: &str, with: &[(&str, Role)]) -> String {
    let room = server.create_room(ANA, name).unwrap();
    for (person, role) in with {
        server.add_member(&room, ANA, person, *role).unwrap();
    }
    room
}

fn role(server: &DurableServer, room: &str, person: &str) -> Option<Role> {
    server.server().room(room).unwrap().role(person)
}

fn lines(server: &DurableServer, room: &str, reader: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(reader, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

#[test]
fn every_room_keeps_an_owner_who_can_sign_in() {
    let scratch = Scratch::new("owner");
    let mut server = scratch.open();
    let admin = room(&mut server, "Admin", &[(BO, Role::Member), (DEE, Role::Admin), (CY, Role::Guest)]);
    let member = room(&mut server, "Member", &[(DEE, Role::Member), (CY, Role::Member), (BO, Role::Guest), (OLD, Role::Admin)]);
    let shared = room(&mut server, "Shared", &[(CY, Role::Owner), (BO, Role::Admin)]);
    let gone = room(&mut server, "Gone", &[(OLD, Role::Owner), (BO, Role::Member)]);
    let nobody = room(&mut server, "Nobody", &[(BO, Role::Guest), (NEW, Role::Member), (OLD, Role::Admin)]);
    let alone = room(&mut server, "Alone", &[]);
    let theirs = server.create_room(BO, "Theirs").unwrap();
    server.add_member(&theirs, BO, ANA, Role::Member).unwrap();
    let elsewhere = server.create_room(BO, "Elsewhere").unwrap();
    server.open_direct(ANA, BO, &Staff, NOW).unwrap();
    server.open_direct(ANA, "", &Staff, NOW).unwrap();

    let expected = Left {
        rooms: 5,
        handed: [(&admin, DEE), (&gone, BO), (&member, CY)].map(|(room, owner)| (room.clone(), owner.to_owned())).to_vec(),
        kept: vec![alone.clone(), nobody.clone()],
        conversations: 2,
    };
    let before = server.journal_size();
    assert_eq!(server.leave_every_room(ANA, None, &Staff, true, NOW).unwrap(), expected);
    assert_eq!(server.journal_size(), before, "a dry run changes nothing");
    assert_eq!(server.leave_every_room(ANA, None, &Staff, false, NOW).unwrap(), expected);

    let check = |server: &DurableServer| {
        for left in [&admin, &member, &shared, &gone, &theirs] {
            assert_eq!(role(server, left, ANA), None, "{left}");
        }
        for (room, owner) in &expected.handed {
            assert_eq!(role(server, room, owner), Some(Role::Owner), "{room}");
        }
        assert_eq!(role(server, &shared, BO), Some(Role::Admin), "a room that has an owner gets no other");
        for kept in &expected.kept {
            assert_eq!(role(server, kept, ANA), Some(Role::Owner), "{kept}");
        }
        assert_eq!(server.server().rooms_of(ANA).len(), 4, "those two, a direct message and notes");
        assert_eq!(role(server, &elsewhere, BO), Some(Role::Owner));
        assert_eq!(lines(server, &admin, DEE), [format!("{ANA} made {DEE} an owner."), format!("{ANA} left.")]);
        assert_eq!(lines(server, &shared, BO), [format!("{ANA} left.")]);
    };
    check(&server);
    drop(server);
    let mut server = scratch.open();
    check(&server);

    // Once somebody there can own the room, she is out of it too.
    server.add_member(&alone, ANA, CY, Role::Member).unwrap();
    let again = server.leave_every_room(ANA, None, &Staff, false, NOW).unwrap();
    assert_eq!(again, Left { rooms: 1, handed: vec![(alone, CY.into())], kept: vec![nobody], conversations: 2 });
}

#[test]
fn the_named_colleague_takes_over_where_they_may() {
    let scratch = Scratch::new("named");
    let mut server = scratch.open();
    let both = room(&mut server, "Both", &[(BO, Role::Admin), (CY, Role::Member)]);
    let guest = room(&mut server, "Guest", &[(BO, Role::Member), (CY, Role::Guest)]);
    let without = room(&mut server, "Without", &[(DEE, Role::Member)]);
    let left = server.leave_every_room(ANA, Some(CY), &Staff, false, NOW).unwrap();
    assert_eq!(left.handed, [(both, CY.to_owned()), (guest, BO.to_owned()), (without.clone(), DEE.to_owned())]);
    assert_eq!(role(&server, &without, CY), None, "nobody is put in a room for it");
}

#[test]
fn a_direct_message_that_took_a_third_in_keeps_its_owner() {
    let scratch = Scratch::new("direct");
    let mut server = scratch.open();
    let direct = server.open_direct(ANA, BO, &Staff, NOW).unwrap();
    server.add_member(&direct, ANA, CY, Role::Member).unwrap();
    let roles = |server: &DurableServer| [ANA, BO, CY].map(|person| role(server, &direct, person));
    let before = roles(&server);
    let left = server.leave_every_room(CY, None, &Staff, false, NOW).unwrap();
    assert_eq!((left.rooms, left.kept.len()), (1, 0), "whoever came later leaves it");
    assert_eq!(roles(&server), [before[0], before[1], None]);
    server.add_member(&direct, ANA, CY, Role::Member).unwrap();
    server.leave_every_room(ANA, None, &Staff, false, NOW).unwrap();
    let after = roles(&server);
    assert_eq!((after[1], after[2]), (before[1], Some(Role::Member)), "nobody's role in it changes");

    let waiting = server.open_direct(DEE, NEW, &Staff, NOW).unwrap();
    server.add_member(&waiting, DEE, BO, Role::Member).unwrap();
    let left = server.leave_every_room(DEE, None, &Staff, false, NOW).unwrap();
    assert_eq!(left.kept, [waiting.as_str()], "nor when that leaves nobody to own it");
    assert_eq!(role(&server, &waiting, BO), Some(Role::Member));
}

#[test]
fn leaving_ends_calls_and_links_and_is_not_held_up_by_the_message_allowance() {
    let scratch = Scratch::new("many");
    let mut server = scratch.open();
    let many = usize::try_from(POST_BURST).unwrap() + 5;
    let rooms: Vec<String> = (0..many).map(|n| room(&mut server, &format!("Site {n}"), &[(BO, Role::Member)])).collect();
    let direct = server.open_direct(ANA, BO, &Staff, NOW).unwrap();
    let draft = GuestMeetingDraft {
        room: rooms[0].clone(),
        start_ms: NOW + HOUR_MS,
        duration: 30,
        title: "Visit".into(),
        agenda: String::new(),
        host_name: "Host".into(),
        expires_ms: NOW + MIN_LINK_MS + HOUR_MS,
        lobby: true,
        confirm_direct: false,
    };
    let GuestReply::Created { lobby, .. } = server.guest_meeting_save(ANA, &GuestMeetingChange::Create(draft), NOW).unwrap() else {
        panic!("a new guest meeting")
    };
    for room in [&rooms[1], &direct] {
        let call = server.call_start(room, BO, false, NOW).unwrap();
        server.call_join(room, ANA, call, NOW + 1).unwrap();
        server.leave_every_room(CY, None, &Staff, false, NOW + 1).unwrap();
        assert!(server.open_call(room).unwrap().present.contains_key(ANA), "nobody else's call ends");
        server.leave_every_room(ANA, None, &Staff, true, NOW + 1).unwrap();
        assert!(server.open_call(room).unwrap().present.contains_key(ANA), "nor anybody's in a dry run");
        if room == &rooms[1] {
            assert!(server.call_leave(room, BO, call, NOW + 1).is_ok());
        }
    }
    assert_eq!(server.leave_every_room(ANA, None, &Staff, false, NOW + 2).unwrap().rooms, many);
    assert!(!server.open_call(&direct).unwrap().present.contains_key(ANA), "out of the call of a room that stays");
    assert!(server.open_call(&rooms[1]).is_none_or(|call| !call.present.contains_key(ANA)), "and of one they left");
    assert!(server.guest_lobby(BO, lobby.meeting, NOW + 3).unwrap().closed, "no stranger comes in by their link");
}
