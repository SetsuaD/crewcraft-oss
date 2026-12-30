//! T538: archiving a whole team and restoring it, in its General room: every channel with it, live and after a restart;
//! who may, what stands in the way, and that a channel archived on its own before stays so.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::teams::TeamAsk;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::members::Asked;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::{DescribeError, archived};
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::teams::{Done, TeamError};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const NOW: u64 = 1_800_000_000_000;

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t538-{name}-{}", std::process::id()));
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

fn made(server: &mut DurableServer, actor: &str, ask: &TeamAsk) -> String {
    let done = server.team(actor, ask, &Everyone, NOW);
    let Ok(Done::Made(room)) = done else { panic!("a room was made: {done:?}") };
    room
}

fn channel(name: &str, private: bool) -> TeamAsk {
    TeamAsk::AddChannel { team: "crew".into(), name: name.into(), private }
}

/// Ana's team Crew with Bo, an admin, and Cy: General, the channel Site, and Pay, which is private to Ana and Bo.
fn crew(server: &mut DurableServer) -> [String; 3] {
    let general = made(server, ANA, &TeamAsk::Create { name: "Crew".into(), people: vec![BO.into(), CY.into()] });
    let asked = Asked { room: &general, person: BO, change: MemberChange::MakeAdmin, seen: MemberRole::Member };
    server.change_member(ANA, &asked, &Everyone, NOW).unwrap();
    let site = made(server, ANA, &channel("Site", false));
    let pay = made(server, ANA, &channel("Pay", true));
    let asked = Asked { room: &pay, person: BO, change: MemberChange::Add, seen: MemberRole::Member };
    server.change_member(ANA, &asked, &Everyone, NOW).unwrap();
    [general, site, pay]
}

fn archive(server: &mut DurableServer, actor: &str, room: &str) -> Result<u64, DescribeError> {
    server.describe_room(actor, room, Detail::Archived, ARCHIVED, NOW)
}

fn restore(server: &mut DurableServer, actor: &str, room: &str) -> Result<u64, DescribeError> {
    server.describe_room(actor, room, Detail::Archived, "", NOW)
}

/// In which of the `rooms` Ana can write.
fn takes(server: &mut DurableServer, rooms: &[String; 3]) -> [bool; 3] {
    rooms.each_ref().map(|room| server.post(room, ANA, "hello", NOW).is_ok())
}

fn lines(server: &DurableServer, room: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

#[test]
fn a_team_is_archived_and_restored_with_every_channel_also_over_a_restart() {
    let scratch = Scratch::new("whole");
    let mut server = scratch.open();
    let rooms = crew(&mut server);
    let [general, site, pay] = &rooms;
    let plans = server.create_group(ANA, "Plans", &[], &Everyone, NOW).unwrap();
    // Stock was archived on its own, and is not restored with the team.
    let stock = made(&mut server, ANA, &channel("Stock", false));
    archive(&mut server, ANA, &stock).unwrap();
    server.post(site, CY, "the plan is ready", NOW).unwrap();

    archive(&mut server, BO, general).unwrap();
    assert!(lines(&server, general).last().unwrap().contains("archived the team"));
    assert!(!lines(&server, site).iter().any(|line| line.contains("archived")), "it is told once, in General");
    let away = |server: &DurableServer| archived(server.server(), &[general.clone(), pay.clone(), plans.clone(), site.clone()]);
    for restarted in [false, true] {
        if restarted {
            drop(server);
            server = scratch.open();
        }
        assert_eq!(takes(&mut server, &rooms), [false; 3]);
        assert_eq!(away(&server), [general.clone(), pay.clone(), site.clone()], "as every app is told, and no other room");
        assert_eq!(server.search(CY, "plan is", 10).len(), 1, "everyone still reads it");
    }
    // Whoever leads the team can still take somebody out of it.
    let asked = Asked { room: general, person: CY, change: MemberChange::Remove, seen: MemberRole::Member };
    server.change_member(ANA, &asked, &Everyone, NOW).unwrap();
    assert!(server.server().room(site).unwrap().role(CY).is_none());

    restore(&mut server, ANA, general).unwrap();
    assert!(lines(&server, general).last().unwrap().contains("restored the team"));
    for restarted in [false, true] {
        if restarted {
            drop(server);
            server = scratch.open();
        }
        assert_eq!(takes(&mut server, &rooms), [true; 3]);
        assert!(server.post(&stock, ANA, "hello", NOW).is_err());
    }
    restore(&mut server, ANA, &stock).unwrap();
    server.post(&stock, ANA, "hello", NOW).unwrap();
}

#[test]
fn a_channel_of_an_archived_team_is_restored_with_the_team_only() {
    let scratch = Scratch::new("channel");
    let mut server = scratch.open();
    let rooms = crew(&mut server);
    let [general, site, pay] = &rooms;
    archive(&mut server, ANA, general).unwrap();
    for room in [site, pay] {
        assert_eq!(restore(&mut server, ANA, room), Err(DescribeError::Fixed));
        assert_eq!(archive(&mut server, ANA, room), Err(DescribeError::Fixed));
    }
    assert_eq!(server.team(ANA, &channel("Stock", false), &Everyone, NOW), Err(TeamError::Archived));
    assert_eq!(server.team(ANA, &channel("Night", true), &Everyone, NOW), Err(TeamError::Archived));
    // It keeps its name for others while it is away, and can still get another.
    server.team(ANA, &TeamAsk::Rename { team: "crew".into(), name: "Old crew".into() }, &Everyone, NOW).unwrap();
    restore(&mut server, ANA, general).unwrap();
    made(&mut server, ANA, &channel("Stock", false));
}

#[test]
fn only_those_who_lead_the_team_archive_it_and_not_under_a_call_in_a_channel() {
    let scratch = Scratch::new("who");
    let mut server = scratch.open();
    let rooms = crew(&mut server);
    let [general, site, pay] = &rooms;
    assert_eq!(archive(&mut server, CY, general), Err(DescribeError::NotAllowed));
    assert_eq!(archive(&mut server, "dee@example.org", general), Err(DescribeError::NoSuchRoom));
    for room in [site, pay] {
        let call = server.call_start(room, ANA, false, NOW).unwrap();
        assert_eq!(archive(&mut server, ANA, general), Err(DescribeError::InCall));
        server.call_leave(room, ANA, call, NOW).unwrap();
    }
    assert_eq!(takes(&mut server, &rooms), [true; 3], "what was refused changed nothing");
    archive(&mut server, ANA, general).unwrap();
    assert_eq!(restore(&mut server, CY, general), Err(DescribeError::NotAllowed));
    assert_eq!(server.server().room(general).unwrap().role(CY), Some(Role::Member));
    // A team that is archived already is not archived again, and says nothing.
    let said = lines(&server, general).len();
    archive(&mut server, ANA, general).unwrap();
    assert_eq!(lines(&server, general).len(), said);
}
