//! T318: the one direct message of each two people, their private notes, and who is shown a direct message and when.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use crewcraft_proto::new_room::FoundPeople;
use crewcraft_server_core::direct::MAX_DIRECTS_A_DAY;
use crewcraft_server_core::dispatch::listed_rooms;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::{Bundle, BundleRoom, RoomKind};
use crewcraft_server_core::new_room::{MAX_ROOMS_A_DAY, NewRoomError, Nobody, People};
use crewcraft_server_core::room::Role;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DAY_MS: u64 = 86_400_000;
const NOW: u64 = 1_800_000_000_000;

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t318-{name}-{}", std::process::id()));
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

fn members(server: &DurableServer, room: &str) -> Vec<String> {
    server.server().room(room).unwrap().members().into_iter().map(|(person, _)| person).collect()
}

#[test]
fn two_people_have_one_direct_message_whoever_opens_it_across_restarts() {
    let scratch = Scratch::new("one");
    let mut server = scratch.open();
    let room = server.open_direct(BO, ANA, &Everyone, NOW).unwrap();
    assert_eq!(server.open_direct(ANA, BO, &Everyone, NOW).unwrap(), room);
    assert_eq!(members(&server, &room), [ANA, BO]);
    assert_ne!(server.open_direct(ANA, CY, &Everyone, NOW).unwrap(), room);
    drop(server);

    let mut server = scratch.open();
    // It opens even when the other person can no longer be found.
    assert_eq!(server.open_direct(BO, ANA, &Nobody, NOW).unwrap(), room);
    server.post(&room, ANA, "hello", NOW).unwrap();
}

#[test]
fn notes_are_one_persons_alone() {
    let scratch = Scratch::new("notes");
    let mut server = scratch.open();
    let notes = server.open_direct(ANA, "", &Nobody, NOW).unwrap();
    assert_eq!(server.open_direct(ANA, ANA, &Nobody, NOW).unwrap(), notes);
    assert_eq!(members(&server, &notes), [ANA]);
    assert_ne!(server.open_direct(BO, "", &Nobody, NOW).unwrap(), notes);
    drop(server);
    assert_eq!(scratch.open().open_direct(ANA, "", &Nobody, NOW).unwrap(), notes);
}

#[test]
fn the_other_person_is_shown_it_once_something_is_in_it() {
    let scratch = Scratch::new("shown");
    let mut server = scratch.open();
    let room = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    let shown = |server: &DurableServer, person: &str| listed_rooms(server.server(), person).contains(&room);
    assert!(shown(&server, ANA) && !shown(&server, BO));
    drop(server);
    let mut server = scratch.open();
    assert!(shown(&server, ANA) && !shown(&server, BO), "a restart does not show it");
    server.post(&room, ANA, "hello", NOW).unwrap();
    assert!(shown(&server, BO));

    // Opening it is enough for the one who opens it.
    let other = server.open_direct(ANA, CY, &Everyone, NOW).unwrap();
    assert_eq!(server.open_direct(CY, ANA, &Everyone, NOW).unwrap(), other);
    drop(server);
    assert!(listed_rooms(scratch.open().server(), CY).contains(&other));
}

#[test]
fn with_someone_else_in_it_the_room_is_ordinary_and_the_pairs_next_one_is_new() {
    let scratch = Scratch::new("third");
    let mut server = scratch.open();
    let room = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    server.add_member(&room, ANA, CY, Role::Member).unwrap();
    assert!(listed_rooms(server.server(), BO).contains(&room), "nothing about it is held back any more");
    let next = server.open_direct(BO, ANA, &Everyone, NOW).unwrap();
    assert_ne!(next, room);
    assert_eq!(members(&server, &next), [ANA, BO]);
    drop(server);
    assert_eq!(scratch.open().open_direct(ANA, BO, &Everyone, NOW).unwrap(), next);
}

#[test]
fn once_one_of_them_has_left_the_pairs_next_one_is_new() {
    let scratch = Scratch::new("left");
    let mut server = scratch.open();
    let room = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    server.remove_member(&room, ANA, BO).unwrap();
    let next = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    assert_ne!(next, room);
    assert_eq!(members(&server, &next), [ANA, BO]);
}

#[test]
fn an_archived_conversation_continues_in_the_direct_message_they_have_and_the_other_way_round() {
    let scratch = Scratch::new("archive");
    let mut server = scratch.open();
    let archived =
        |key: &str, other: &str| BundleRoom { key: key.into(), kind: RoomKind::Direct, name: String::new(), members: vec![ANA.into(), other.into()] };
    let bundle = Bundle { source: "old".into(), rooms: vec![archived("bo", BO), archived("cy", CY)], messages: Vec::new() };
    assert!(server.import(&bundle, &|_| true, false).unwrap().ok());
    let archive = |server: &DurableServer, key: &str| server.archive_room("old", key).unwrap().to_owned();
    let (with_bo, with_cy) = (archive(&server, "bo"), archive(&server, "cy"));

    let opened = server.open_direct(BO, ANA, &Everyone, NOW).unwrap();
    assert_eq!(server.continue_archive(&with_bo, ANA, NOW).unwrap(), opened);
    let continued = server.continue_archive(&with_cy, CY, NOW).unwrap();
    assert_eq!(server.open_direct(ANA, CY, &Everyone, NOW).unwrap(), continued);
    drop(server);

    let mut server = scratch.open();
    assert_eq!(server.open_direct(ANA, BO, &Everyone, NOW).unwrap(), opened);
    assert_eq!(server.open_direct(CY, ANA, &Everyone, NOW).unwrap(), continued);
    assert_eq!(server.continue_archive(&with_cy, ANA, NOW).unwrap(), continued);
}

#[test]
fn a_group_someone_names_like_a_direct_message_says_nothing_about_it() {
    let scratch = Scratch::new("probe");
    let mut server = scratch.open();
    let room = server.open_direct(ANA, BO, &Everyone, NOW).unwrap();
    let name = server.server().room_name(&room).unwrap().to_owned();
    let before = Scratch::new("probe-without");
    let mut without = before.open();
    for name in [room.as_str(), name.as_str()] {
        let made = server.create_group(CY, name, &[], &Everyone, NOW).unwrap();
        assert_eq!(made, without.create_group(CY, name, &[], &Everyone, NOW).unwrap(), "the same as where they never talked");
    }
}

#[test]
fn a_refused_direct_message_changes_nothing() {
    let scratch = Scratch::new("refused");
    let mut server = scratch.open();
    assert_eq!(server.open_direct(ANA, "eve@example.com", &Everyone, NOW), Err(NewRoomError::NoSuchPerson));
    assert!(server.server().rooms_of(ANA).is_empty() && server.server().rooms_of("eve@example.com").is_empty());
}

#[test]
fn starting_direct_messages_has_a_daily_limit_of_its_own_across_restarts() {
    let scratch = Scratch::new("limit");
    let mut server = scratch.open();
    let person = |n: usize| format!("p{n}@example.org");
    for n in 0..MAX_DIRECTS_A_DAY {
        server.open_direct(ANA, &person(n), &Everyone, NOW + n as u64).unwrap();
    }
    drop(server);
    let mut server = scratch.open();
    assert_eq!(server.open_direct(ANA, BO, &Everyone, NOW + 1_000), Err(NewRoomError::TooMany));
    // What they have still opens, their notes too, and group rooms count on their own.
    server.open_direct(ANA, &person(0), &Everyone, NOW + 1_000).unwrap();
    server.open_direct(ANA, "", &Everyone, NOW + 1_000).unwrap();
    for n in 0..MAX_ROOMS_A_DAY {
        server.create_group(ANA, &format!("Room {n}"), &[], &Everyone, NOW + 1_000).unwrap();
    }
    server.open_direct(BO, ANA, &Everyone, NOW + 1_000).unwrap();
    server.open_direct(ANA, CY, &Everyone, NOW + DAY_MS).unwrap();
}
