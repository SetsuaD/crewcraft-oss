//! An archived one-to-one conversation that a later import links to a third person: they never get into the pair's
//! direct message (docs/IMPORT.md "Continuing a conversation").
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_server_core::continuation::ContinueError;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::import::{Bundle, BundleRoom, RoomKind};
use crewcraft_server_core::members::Asked;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const NOW: u64 = 1_800_000_000_000;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t352c-{name}-{}", std::process::id()));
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

struct Everyone;

impl People for Everyone {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

/// Import the one conversation with these two people, and return its archive room. Whom an earlier import linked stays.
fn import(server: &mut DurableServer, members: &[&str]) -> String {
    let members = members.iter().map(|member| (*member).to_owned()).collect();
    let room = BundleRoom { key: "chat".into(), kind: RoomKind::Direct, name: String::new(), members };
    assert!(server.import(&Bundle { source: "old".into(), rooms: vec![room], messages: Vec::new() }, &|_| true, false).unwrap().ok());
    server.archive_room("old", "chat").unwrap().to_owned()
}

fn members(server: &DurableServer, room: &str) -> Vec<String> {
    server.server().room(room).unwrap().members().into_iter().map(|(person, _)| person).collect()
}

#[test]
fn a_third_person_linked_later_gets_a_room_apart_from_the_pairs() {
    let scratch = Scratch::new("third");
    let mut server = scratch.open();
    let archive = import(&mut server, &[ANA, BO]);
    let pair = server.continue_archive(&archive, ANA, NOW).unwrap();
    server.post(&pair, ANA, "between us", NOW).unwrap();
    // Later exports name another address for Bo, twice.
    import(&mut server, &[ANA, CY]);
    import(&mut server, &[ANA, DEE]);

    let apart = server.continue_archive(&archive, CY, NOW).unwrap();
    assert_ne!(apart, pair);
    assert_eq!(members(&server, &pair), [ANA, BO]);
    assert_eq!(members(&server, &apart), [CY]);
    // The pair keep theirs, and asking again changes nothing.
    assert_eq!(server.continue_archive(&archive, BO, NOW).unwrap(), pair);
    assert_eq!(server.continue_archive(&archive, ANA, NOW).unwrap(), pair);
    let head = server.server().room(&apart).unwrap().head();
    assert_eq!(server.continue_archive(&archive, CY, NOW).unwrap(), apart);
    assert_eq!(server.server().room(&apart).unwrap().head(), head);
    drop(server);

    // A restart rebuilds it, and the next one from outside the pair joins the first.
    let mut server = scratch.open();
    assert_eq!(server.continue_archive(&archive, DEE, NOW).unwrap(), apart);
    assert_eq!(members(&server, &apart), [CY, DEE]);
    assert_eq!(members(&server, &pair), [ANA, BO]);
    assert_eq!(server.continue_archive(&archive, ANA, NOW).unwrap(), pair);
    // Someone taken out of the room apart does not get back in by continuing again.
    let out = Asked { room: &apart, person: DEE, change: MemberChange::Remove, seen: MemberRole::Member };
    server.change_member(CY, &out, &Everyone, NOW).unwrap();
    assert_eq!(server.continue_archive(&archive, DEE, NOW), Err(ContinueError::TakenOut));
    drop(server);
    assert_eq!(members(&scratch.open(), &apart), [CY]);
}

#[test]
fn a_pairs_room_stays_closed_to_continuations_after_it_became_an_ordinary_room() {
    let scratch = Scratch::new("ordinary");
    let mut server = scratch.open();
    let archive = import(&mut server, &[ANA, BO]);
    let pair = server.continue_archive(&archive, ANA, NOW).unwrap();
    server.post(&pair, ANA, "between us", NOW).unwrap();
    // The owner of the server puts Dee in it, and the pair start a new direct message.
    server.add_member(&pair, ANA, DEE, Role::Member).unwrap();
    assert_ne!(server.open_direct(ANA, BO, &Everyone, NOW).unwrap(), pair);
    drop(server);

    let mut server = scratch.open();
    import(&mut server, &[ANA, CY]);
    assert_ne!(server.continue_archive(&archive, CY, NOW).unwrap(), pair);
    assert_eq!(members(&server, &pair), [ANA, BO, DEE]);
}
