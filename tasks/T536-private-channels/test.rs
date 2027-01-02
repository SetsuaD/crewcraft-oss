//! T536: private channels over a durable server. One has people of its own, who are always some of its team's, live and
//! after a restart; nobody else is told of it; and it has an owner as long as somebody in it can be one.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::activity::ActivityFilter;
use crewcraft_proto::frame::encode;
use crewcraft_proto::members::{Changes, MemberChange, MemberRole};
use crewcraft_proto::more;
use crewcraft_proto::new_room::{FoundPeople, encode_room};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, encode_request, encode_response};
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::teams::{ChannelKind, Team, TeamAsk, encode_teams};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::DescribeError;
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::teams::{Done, TeamError};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const EVE: &str = "eve@example.org";
const BILLING: &str = "service:billing";
const NOW: u64 = 1_800_000_000_000;

use MemberChange::{Add, MakeAdmin, Remove};

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t536-{name}-{}", std::process::id()));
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

/// Ana's team with Bo, Cy and Dee, and Bo, an admin of it, in a private channel of his: the server, General and the
/// channel.
struct Crew {
    server: DurableServer,
    general: String,
    pay: String,
}

fn made(done: Result<Done, TeamError>) -> String {
    let Ok(Done::Made(room)) = done else { panic!("a room was made: {done:?}") };
    room
}

fn add(server: &mut DurableServer, actor: &str, name: &str, private: bool) -> Result<Done, TeamError> {
    server.team(actor, &TeamAsk::AddChannel { team: "field-crew".into(), name: name.into(), private }, &Everyone, NOW)
}

fn crew(scratch: &Scratch) -> Crew {
    let mut server = scratch.open();
    let people = [BO, CY, DEE].map(str::to_owned).to_vec();
    let general = made(server.team(ANA, &TeamAsk::Create { name: "Field crew".into(), people }, &Everyone, NOW));
    change(&mut server, ANA, &general, BO, MakeAdmin).unwrap();
    let pay = made(add(&mut server, BO, "Pay", true));
    Crew { server, general, pay }
}

fn people(server: &DurableServer, room: &str) -> Vec<(String, Role)> {
    server.server().room(room).unwrap().members()
}

fn change(server: &mut DurableServer, actor: &str, room: &str, person: &str, change: MemberChange) -> Result<u64, MemberError> {
    let role = server.server().room(room).unwrap().role(person);
    let seen = match role {
        None | Some(Role::Guest | Role::Member) => MemberRole::Member,
        Some(Role::Admin) => MemberRole::Admin,
        Some(Role::Owner) => MemberRole::Owner,
    };
    server.change_member(actor, &Asked { room, person, change, seen }, &Everyone, NOW)
}

/// What the room itself says, as `person` in it reads it.
fn lines(server: &DurableServer, person: &str, room: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(person, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

fn is_in(server: &DurableServer, room: &str, person: &str) -> bool {
    server.server().room(room).unwrap().role(person).is_some()
}

#[test]
fn a_private_channel_has_people_of_its_own_out_of_the_teams() {
    let scratch = Scratch::new("people");
    let Crew { mut server, general, pay } = crew(&scratch);
    assert_eq!(people(&server, &pay), [(BO.to_owned(), Role::Owner)], "not even the team's owner");
    assert_eq!(server.members_of(BO, &pay).unwrap().changes, Changes::Any);
    change(&mut server, BO, &pay, DEE, Add).unwrap();
    server.add_member(&pay, BO, BILLING, Role::Member).unwrap();
    // Eve has an account and is not in the team.
    assert_eq!(change(&mut server, BO, &pay, EVE, Add), Err(MemberError::NoSuchPerson));
    assert!(server.add_member(&pay, BO, EVE, Role::Member).is_err(), "nor by the operator's command");
    let mine = [(BO.to_owned(), Role::Owner), (DEE.to_owned(), Role::Member), (BILLING.to_owned(), Role::Member)];
    assert_eq!(people(&server, &pay), mine);

    // What the team does to its people leaves the channel's as they are, but for who is out of the team.
    change(&mut server, ANA, &general, DEE, MakeAdmin).unwrap();
    change(&mut server, ANA, &general, EVE, Add).unwrap();
    assert_eq!(people(&server, &pay), mine);
    change(&mut server, BO, &pay, EVE, Add).unwrap();
    server.post(&pay, BO, "@dee look at this", NOW).unwrap();
    let told = |server: &DurableServer| server.activity(DEE, ActivityFilter::All).items.iter().any(|item| item.room == pay);
    assert!(told(&server));
    let call = server.call_start(&pay, BO, false, NOW).unwrap();
    server.call_join(&pay, DEE, call, NOW + 1).unwrap();
    change(&mut server, ANA, &general, DEE, Remove).unwrap();
    assert!(!is_in(&server, &pay, DEE) && !told(&server));
    assert!(!server.open_call(&pay).unwrap().present.contains_key(DEE));
    change(&mut server, ANA, &general, DEE, Add).unwrap();
    assert!(!is_in(&server, &pay, DEE), "who comes back to the team is put in the channel again, or not");

    let before = [&general, &pay].map(|room| people(&server, room));
    drop(server);
    let mut server = scratch.open();
    assert_eq!([&general, &pay].map(|room| people(&server, room)), before);
    // Leaving the channel leaves the team alone.
    change(&mut server, EVE, &pay, EVE, Remove).unwrap();
    assert!(is_in(&server, &general, EVE));
}

#[test]
fn nobody_else_is_told_of_it() {
    let scratch = Scratch::new("told");
    let Crew { mut server, general, pay } = crew(&scratch);
    assert!(!lines(&server, ANA, &general).iter().any(|line| line.contains("Pay")));
    assert_eq!(server.members_of(ANA, &pay), Err(MemberError::NoSuchRoom));
    assert_eq!(change(&mut server, ANA, &pay, ANA, Add), Err(MemberError::NoSuchRoom));
    assert_eq!(server.describe_room(ANA, &pay, Detail::Name, "Mine", NOW), Err(DescribeError::NoSuchRoom));
    // But that its name is taken.
    assert_eq!(add(&mut server, ANA, "pay", false), Err(TeamError::NameTaken));
    assert_eq!(add(&mut server, CY, "Secret", true), Err(TeamError::NotAllowed));

    let asked = |server: &mut DurableServer, person: &str, asks: &[Request]| {
        let mut connection = Connection::with_features(person, FEATURE_MORE);
        let asks = std::iter::once(&Request::MoreFeatures { features: more::ALL }).chain(asks);
        let answers = asks
            .zip(1..)
            .map(|(ask, id)| connection.receive_durable_with(server, &Everyone, &encode(&encode_request(id, ask).unwrap()).unwrap(), NOW).unwrap());
        answers.last().unwrap()
    };
    let teams = |role, more: &[(&str, ChannelKind)]| {
        let others = more.iter().map(|(room, kind)| ((*room).to_owned(), *kind));
        let channels = std::iter::once((general.clone(), ChannelKind::General)).chain(others).collect();
        encode(&encode_teams(2, &[Team { team: "field-crew".into(), name: "Field crew".into(), role, channels }]).unwrap()).unwrap()
    };
    assert!(asked(&mut server, ANA, &[Request::ListRooms]).ends_with(&teams(MemberRole::Owner, &[])));
    let his = teams(MemberRole::Admin, &[(&pay, ChannelKind::Private)]);
    assert!(asked(&mut server, BO, &[Request::ListRooms]).ends_with(&his));
    let ask = Request::Team(TeamAsk::AddChannel { team: "field-crew".into(), name: "Plans".into(), private: true });
    let ok = encode(&encode_response(2, &Response::Ok { cursor: 0 }).unwrap()).unwrap();
    assert_eq!(asked(&mut server, ANA, &[ask]), [ok, encode(&encode_room(2, "field-crew-plans").unwrap()).unwrap()].concat());
    assert_eq!(people(&server, "field-crew-plans"), [(ANA.to_owned(), Role::Owner)]);
}

#[test]
fn a_channel_whose_last_owner_leaves_the_team_gets_another() {
    let scratch = Scratch::new("owner");
    let Crew { mut server, general, pay } = crew(&scratch);
    for person in [ANA, CY, DEE] {
        change(&mut server, BO, &pay, person, Add).unwrap();
    }
    change(&mut server, BO, &pay, DEE, MakeAdmin).unwrap();
    change(&mut server, ANA, &general, BO, Remove).unwrap();
    let now = [(ANA.to_owned(), Role::Member), (CY.to_owned(), Role::Member), (DEE.to_owned(), Role::Owner)];
    assert_eq!(people(&server, &pay), now, "an admin of it before its members");
    let said = lines(&server, DEE, &pay);
    assert!(said.last().is_some_and(|line| line.contains(DEE) && line.contains("owner")), "{said:?}");
    // There is one: nobody else becomes an owner.
    change(&mut server, ANA, &general, CY, Remove).unwrap();
    assert_eq!(lines(&server, DEE, &pay), said);
    change(&mut server, ANA, &general, DEE, Remove).unwrap();
    assert_eq!(people(&server, &pay), [(ANA.to_owned(), Role::Owner)]);

    // A guest is never made one, and an empty channel is nobody's.
    let quiet = made(add(&mut server, ANA, "Quiet", true));
    server.add_member(&general, ANA, CY, Role::Guest).unwrap();
    server.add_member(&quiet, ANA, CY, Role::Guest).unwrap();
    server.add_member(&general, ANA, EVE, Role::Owner).unwrap();
    change(&mut server, EVE, &general, ANA, Remove).unwrap();
    assert_eq!(people(&server, &quiet), [(CY.to_owned(), Role::Guest)]);
    assert_eq!(people(&server, &pay), []);
    let heads = [&general, &pay, &quiet].map(|room| server.server().room(room).unwrap().head());
    drop(server);
    let server = scratch.open();
    assert_eq!([&general, &pay, &quiet].map(|room| server.server().room(room).unwrap().head()), heads);
    assert_eq!((people(&server, &pay), people(&server, &quiet)), (Vec::new(), vec![(CY.to_owned(), Role::Guest)]));
}

#[test]
fn a_person_who_left_the_organisation_hands_it_to_whom_the_operator_named() {
    let scratch = Scratch::new("left");
    let Crew { mut server, general, pay } = crew(&scratch);
    for person in [CY, DEE] {
        change(&mut server, BO, &pay, person, Add).unwrap();
    }
    let own = made(add(&mut server, BO, "Drafts", true));
    let told = server.leave_every_room(BO, Some(DEE), &Everyone, true, NOW).unwrap();
    assert!(is_in(&server, &pay, BO));
    let left = server.leave_every_room(BO, Some(DEE), &Everyone, false, NOW).unwrap();
    assert_eq!(left, told);
    // The channel only he was in goes with the team, and is not one he still owns.
    assert_eq!((left.rooms, left.handed, left.kept), (2, vec![(pay.clone(), DEE.to_owned())], Vec::new()));
    assert_eq!(people(&server, &pay), [(CY.to_owned(), Role::Member), (DEE.to_owned(), Role::Owner)]);
    assert!(!is_in(&server, &general, BO) && !is_in(&server, &own, BO));
}
