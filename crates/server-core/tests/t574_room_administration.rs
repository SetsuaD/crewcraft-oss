//! T574: an administrator who is not in a room gives its people other roles and takes them out, and sees who is there.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::teams::TeamAsk;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::MIN_LINK_MS;
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::teams::Done;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
/// Added, and has not signed in yet.
const NEW: &str = "new@example.org";
/// An administrator of the server, in no room.
const ADMIN: &str = "zoe@example.org";
/// Left before.
const OLD: &str = "old@example.org";
const NOW: u64 = 1_800_000_000_000;
const HOUR_MS: u64 = 3_600_000;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t574-{name}-{}", std::process::id()));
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
        [ANA, BO, CY, DEE, NEW, ADMIN].contains(&email)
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

fn lines(server: &DurableServer, room: &str, reader: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(reader, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

const HELPER: &str = "service:helper";

/// Ask for a change, first as a dry run, which must say the same and change nothing.
fn look_after(server: &mut DurableServer, room: &str, person: &str, change: MemberChange, seen: MemberRole) -> Result<bool, MemberError> {
    let asked = Asked { room, person, change, seen };
    let before = server.journal_size();
    let would = server.look_after(ADMIN, &asked, &Staff, true, NOW);
    assert_eq!(server.journal_size(), before, "a dry run changes nothing");
    let done = server.look_after(ADMIN, &asked, &Staff, false, NOW);
    assert_eq!(would.as_ref().ok(), done.as_ref().ok());
    assert_eq!(would.is_err(), done.is_err());
    done
}

#[test]
fn an_administrator_changes_who_owns_a_room_without_being_in_it() {
    let scratch = Scratch::new("owns");
    let mut server = scratch.open();
    // Its only owner left, and cannot sign in.
    let gate = server.create_room(OLD, "Gate").unwrap();
    for (person, role) in [(BO, Role::Member), (CY, Role::Member), (NEW, Role::Member), (DEE, Role::Guest)] {
        server.add_member(&gate, OLD, person, role).unwrap();
    }
    let gone = look_after(&mut server, &gate, OLD, MemberChange::Remove, MemberRole::Owner);
    assert!(matches!(gone, Err(MemberError::LastOwner)), "{gone:?}");
    let new = look_after(&mut server, &gate, NEW, MemberChange::MakeOwner, MemberRole::Member);
    assert!(matches!(new, Err(MemberError::NoSuchPerson)), "somebody who has not signed in owns nothing: {new:?}");
    assert!(look_after(&mut server, &gate, BO, MemberChange::MakeOwner, MemberRole::Member).unwrap());
    assert!(look_after(&mut server, &gate, OLD, MemberChange::Remove, MemberRole::Owner).unwrap());
    assert!(look_after(&mut server, &gate, CY, MemberChange::MakeAdmin, MemberRole::Member).unwrap());

    // The one who can sign in stays, also beside an owner who cannot.
    let yard = room(&mut server, "Yard", &[(OLD, Role::Owner)]);
    for change in [MemberChange::Remove, MemberChange::MakeMember] {
        let last = look_after(&mut server, &yard, ANA, change, MemberRole::Owner);
        assert!(matches!(last, Err(MemberError::LastOwner)), "{last:?}");
    }

    let check = |server: &DurableServer| {
        let now = [(BO, Role::Owner), (CY, Role::Admin), (DEE, Role::Guest), (NEW, Role::Member)].map(|(person, role)| (person.to_owned(), role));
        assert_eq!(server.server().room(&gate).unwrap().members(), now);
        let by = format!("{ADMIN}, an administrator of this server,");
        let said = [format!("{by} made {BO} an owner."), format!("{by} removed {OLD}."), format!("{by} made {CY} an admin.")];
        assert_eq!(lines(server, &gate, BO), said);
        let Since::Events(events) = server.server().room(&gate).unwrap().sync(BO, 0).unwrap() else { panic!("the log is whole") };
        assert!(events.iter().filter(|(_, event)| event.kind == EventKind::RoomLine).all(|(_, event)| event.actor == ADMIN));
    };
    check(&server);
    drop(server);
    let server = scratch.open();
    check(&server);
}

#[test]
fn what_is_not_theirs_to_change_stays() {
    let scratch = Scratch::new("stays");
    let mut server = scratch.open();
    let gate = room(&mut server, "Gate", &[(BO, Role::Member), (DEE, Role::Guest), (HELPER, Role::Member)]);
    let direct = server.open_direct(ANA, BO, &Staff, NOW).unwrap();
    let notes = server.open_direct(ANA, "", &Staff, NOW).unwrap();
    let whole = server.journal_size();

    let mut refused = |room: &str, person: &str, change, seen| look_after(&mut server, room, person, change, seen).unwrap_err();
    for hidden in [direct.as_str(), &notes, "nowhere"] {
        let why = refused(hidden, ANA, MemberChange::MakeMember, MemberRole::Owner);
        assert!(matches!(why, MemberError::NoSuchRoom), "{hidden}: {why:?}");
    }
    // Nobody is put in a room, whatever a client sends.
    for (person, change) in [(ADMIN, MemberChange::Add), (ADMIN, MemberChange::MakeOwner)] {
        assert!(matches!(refused(&gate, person, change, MemberRole::Member), MemberError::NoSuchPerson));
    }
    for (person, change, seen) in [
        (DEE, MemberChange::MakeMember, MemberRole::Guest),
        (HELPER, MemberChange::Remove, MemberRole::Member),
        (BO, MemberChange::StopPosts, MemberRole::Member),
    ] {
        assert!(matches!(refused(&gate, person, change, seen), MemberError::NotAllowed), "{person}");
    }
    assert!(matches!(refused(&gate, BO, MemberChange::Remove, MemberRole::Admin), MemberError::Changed), "an old list changes nobody");
    // What is so already is no change.
    assert!(!look_after(&mut server, &gate, BO, MemberChange::MakeMember, MemberRole::Admin).unwrap());
    assert!(!look_after(&mut server, &gate, CY, MemberChange::Remove, MemberRole::Member).unwrap());
    assert_eq!(server.journal_size(), whole);
}

#[test]
fn rooms_are_found_by_name_and_by_who_is_in_them() {
    let scratch = Scratch::new("found");
    let mut server = scratch.open();
    let gate = room(&mut server, "Gate", &[(BO, Role::Member), (CY, Role::Guest)]);
    let lost = server.create_room(OLD, "Lost").unwrap();
    server.open_direct(ANA, BO, &Staff, NOW).unwrap();
    server.open_direct(ANA, "", &Staff, NOW).unwrap();
    let people = vec![BO.to_owned(), CY.to_owned()];
    let Done::Made(general) = server.team(ANA, &TeamAsk::Create { name: "Crew".into(), people }, &Staff, NOW).unwrap() else { panic!() };

    let found = |server: &DurableServer, words: &str, after: &str, most: usize| {
        let (rooms, more) = server.shared_rooms(words, after, &Staff, most);
        (rooms.into_iter().map(|room| (room.room, room.people, room.owner)).collect::<Vec<_>>(), more)
    };
    let row = |room: &str, people: u32, owner: &str| (room.to_owned(), people, owner.to_owned());
    let mut all = vec![row(&gate, 3, ANA), row(&lost, 1, ""), row(&general, 3, ANA)];
    all.sort();
    assert_eq!(found(&server, "", "", 9), (all.clone(), false), "no direct message and no notes");
    assert_eq!(found(&server, "", "", 2), (all[..2].to_vec(), true));
    assert_eq!(found(&server, "", &all[1].0, 2), (all[2..].to_vec(), false));
    assert_eq!(found(&server, " gAT ", "", 9).0, [row(&gate, 3, ANA)]);
    assert_eq!(found(&server, OLD, "", 9).0, [row(&lost, 1, "")]);

    let (inside, more) = server.people_of(&gate).unwrap();
    let roles = [(ANA, MemberRole::Owner), (BO, MemberRole::Member), (CY, MemberRole::Guest)];
    assert_eq!((inside, more), (roles.map(|(person, role)| (person.to_owned(), role)).to_vec(), false));

    // Whoever is taken out of a team's General room is out of what is found by their address.
    assert!(look_after(&mut server, &general, BO, MemberChange::Remove, MemberRole::Member).unwrap());
    assert_eq!(found(&server, BO, "", 9).0, [row(&gate, 3, ANA)]);
}

#[test]
fn somebody_taken_out_is_out_of_the_call_and_their_guest_links_close() {
    let scratch = Scratch::new("links");
    let mut server = scratch.open();
    let gate = room(&mut server, "Gate", &[(BO, Role::Admin)]);
    let draft = GuestMeetingDraft {
        room: gate.clone(),
        start_ms: NOW + HOUR_MS,
        duration: 30,
        title: "Visit".into(),
        agenda: String::new(),
        host_name: "Host".into(),
        expires_ms: NOW + MIN_LINK_MS + HOUR_MS,
        lobby: true,
        confirm_direct: false,
    };
    let GuestReply::Created { lobby, .. } = server.guest_meeting_save(BO, &GuestMeetingChange::Create(draft), NOW).unwrap() else {
        panic!("a new guest meeting")
    };
    let call = server.call_start(&gate, ANA, false, NOW).unwrap();
    server.call_join(&gate, BO, call, NOW).unwrap();
    assert!(!server.guest_lobby(ANA, lobby.meeting, NOW).unwrap().closed);

    assert!(look_after(&mut server, &gate, BO, MemberChange::Remove, MemberRole::Admin).unwrap());
    assert!(server.guest_lobby(ANA, lobby.meeting, NOW).unwrap().closed);
    let present: Vec<String> = server.open_call(&gate).unwrap().present.keys().cloned().collect();
    assert_eq!(present, [ANA]);
}
