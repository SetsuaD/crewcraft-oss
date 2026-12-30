//! T533: teams and their channels over a durable server. A team's people are those of its General room, and every other
//! channel has the same, live and after a restart; who may change what; and what an app is told with its room list.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::activity::ActivityFilter;
use crewcraft_proto::frame::encode;
use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::members::{Changes, MemberChange, MemberRole};
use crewcraft_proto::more;
use crewcraft_proto::new_room::{FoundPeople, encode_room};
use crewcraft_proto::request::{FEATURE_MORE, FEATURE_ROOM_DETAILS, Request, Response, encode_request, encode_response};
use crewcraft_proto::room_details::{ARCHIVED, Detail, encode_details};
use crewcraft_proto::room_settings::RoomSetting;
use crewcraft_proto::teams::{ChannelKind, Team, TeamAsk, encode_teams};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_NAME_TAKEN, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::MIN_LINK_MS;
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::{DescribeError, of};
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::teams::{Done, MAX_CHANNELS, TeamError};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
const BILLING: &str = "service:billing";
const ALERTS: &str = "service:alerts";
const NOW: u64 = 1_800_000_000_000;
const HOUR_MS: u64 = 3_600_000;

use MemberChange::{Add, MakeAdmin, MakeOwner, Remove};

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t533-{name}-{}", std::process::id()));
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

/// Ana's team with Bo and Cy, and one channel more: the server, the short name of the team, General and the channel.
struct Crew {
    server: DurableServer,
    team: String,
    general: String,
    site: String,
}

fn made(done: Result<Done, TeamError>) -> String {
    let Ok(Done::Made(room)) = done else { panic!("a room was made: {done:?}") };
    room
}

fn add(server: &mut DurableServer, actor: &str, team: &str, name: &str) -> Result<Done, TeamError> {
    server.team(actor, &TeamAsk::AddChannel { team: team.into(), name: name.into(), private: false }, &Everyone, NOW)
}

fn crew(scratch: &Scratch) -> Crew {
    let mut server = scratch.open();
    let people = vec![BO.to_owned(), CY.to_owned()];
    let general = made(server.team(ANA, &TeamAsk::Create { name: "Field crew".into(), people }, &Everyone, NOW));
    let site = made(add(&mut server, ANA, "field-crew", "Site visits"));
    Crew { server, team: "field-crew".into(), general, site }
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

fn lines(server: &DurableServer, room: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

fn framed(id: u32, request: &Request) -> Vec<u8> {
    encode(&encode_request(id, request).unwrap()).unwrap()
}

fn answer(id: u32, response: &Response) -> Vec<u8> {
    encode(&encode_response(id, response).unwrap()).unwrap()
}

#[test]
fn every_channel_has_the_people_and_roles_of_general_also_after_a_restart() {
    let scratch = Scratch::new("people");
    let Crew { mut server, team, general, site } = crew(&scratch);
    let first = people(&server, &general);
    assert_eq!(first, [(ANA.to_owned(), Role::Owner), (BO.to_owned(), Role::Member), (CY.to_owned(), Role::Member)]);
    assert_eq!(people(&server, &site), first);

    server.set_room_setting(&site, CY, RoomSetting::Hidden, true).unwrap();
    change(&mut server, ANA, &general, BO, MakeAdmin).unwrap();
    change(&mut server, BO, &general, DEE, Add).unwrap();
    change(&mut server, CY, &general, CY, Remove).unwrap();
    // An admin may add a channel, and it is no more theirs than the others are.
    let stock = made(add(&mut server, BO, &team, "Stock"));
    let now = [(ANA.to_owned(), Role::Owner), (BO.to_owned(), Role::Admin), (DEE.to_owned(), Role::Member)];
    let all = |server: &DurableServer| [&general, &site, &stock].map(|room| people(server, room));
    assert_eq!(all(&server), [&now; 3].map(|people| people.to_vec()));
    assert!(server.server().rooms_of(CY).is_empty(), "who leaves the team is in none of its channels");
    assert!(server.post(&site, CY, "still here?", NOW).is_err());
    change(&mut server, ANA, &general, CY, Add).unwrap();
    assert!(!server.server().room(&site).unwrap().room_settings(CY).unwrap().0.hidden, "a channel they hid is shown again");

    // The team's changes are told once, in General.
    let said = lines(&server, &general);
    assert!(said.iter().any(|line| line.contains(DEE)) && said.iter().any(|line| line.contains("Stock")), "{said:?}");
    assert_eq!(lines(&server, &site), Vec::<String>::new());

    let (before, heads) = (all(&server), [&general, &site, &stock].map(|room| server.server().room(room).unwrap().head()));
    drop(server);
    let server = scratch.open();
    assert_eq!(all(&server), before);
    assert_eq!([&general, &site, &stock].map(|room| server.server().room(room).unwrap().head()), heads);
}

#[test]
fn a_person_is_added_to_the_team_and_a_service_to_one_channel() {
    let scratch = Scratch::new("fixed");
    let Crew { mut server, general, site, .. } = crew(&scratch);
    assert_eq!(server.members_of(BO, &site).unwrap().changes, Changes::Fixed);
    assert_eq!(server.members_of(BO, &general).unwrap().changes, Changes::Any);
    assert_eq!(change(&mut server, ANA, &site, DEE, Add), Err(MemberError::Fixed));
    assert_eq!(change(&mut server, BO, &site, BO, Remove), Err(MemberError::Fixed));
    // The operator's commands neither.
    assert!(server.add_member(&site, ANA, DEE, Role::Member).is_err());
    assert!(server.remove_member(&site, ANA, BO).is_err());
    assert_eq!(people(&server, &site), people(&server, &general));

    server.add_member(&site, ANA, BILLING, Role::Member).unwrap();
    server.add_member(&general, ANA, ALERTS, Role::Member).unwrap();
    server.add_member(&general, ANA, DEE, Role::Member).unwrap();
    let is_in = |server: &DurableServer, room: &str, person: &str| server.server().room(room).unwrap().role(person).is_some();
    assert!(is_in(&server, &site, DEE), "the operator's change to the team counts for every channel");
    change(&mut server, ANA, &general, BO, Remove).unwrap();
    assert!(is_in(&server, &site, BILLING), "the team's changes leave a service where it was put");
    assert!(!is_in(&server, &general, BILLING) && !is_in(&server, &site, ALERTS));
    assert!(is_in(&server, &site, DEE) && !is_in(&server, &site, BO));
    // An owner still does in a channel what an owner does: here, delete what somebody else wrote.
    let said = server.post(&site, DEE, "wrong room", NOW).unwrap();
    server.delete(&site, ANA, said).unwrap();
}

#[test]
fn someone_out_of_the_team_is_out_of_the_calls_links_and_activity_of_its_channels() {
    let scratch = Scratch::new("out");
    let Crew { mut server, general, site, .. } = crew(&scratch);
    let draft = GuestMeetingDraft {
        room: site.clone(),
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
    let call = server.call_start(&site, ANA, false, NOW).unwrap();
    server.call_join(&site, BO, call, NOW + 1).unwrap();
    server.post(&site, ANA, "@bo look at this", NOW).unwrap();
    let told = |server: &DurableServer| server.activity(BO, ActivityFilter::All).items.iter().any(|item| item.room == site);
    assert!(told(&server));

    change(&mut server, ANA, &general, BO, Remove).unwrap();
    assert!(!told(&server));
    assert!(!server.open_call(&site).unwrap().present.contains_key(BO));
    assert!(server.guest_lobby(ANA, lobby.meeting, NOW + 2).unwrap().closed);
    drop(server);
    let mut server = scratch.open();
    assert!(server.guest_lobby(ANA, lobby.meeting, NOW + 2).unwrap().closed);
    change(&mut server, ANA, &general, BO, Add).unwrap();
    assert!(!told(&server), "what he was told there is not back when he is");
}

#[test]
fn only_owners_and_admins_change_a_team_and_strangers_learn_nothing_of_it() {
    let scratch = Scratch::new("who");
    let Crew { mut server, team, general, site } = crew(&scratch);
    let rename = |team: &str, name: &str| TeamAsk::Rename { team: team.into(), name: name.into() };
    let before = lines(&server, &general);
    assert_eq!(add(&mut server, BO, &team, "Mine"), Err(TeamError::NotAllowed));
    assert_eq!(server.team(BO, &rename(&team, "Mine"), &Everyone, NOW), Err(TeamError::NotAllowed));
    assert_eq!(add(&mut server, DEE, &team, "Mine"), Err(TeamError::NoSuchTeam));
    assert_eq!(add(&mut server, DEE, "no-such-team", "Mine"), Err(TeamError::NoSuchTeam));
    assert!(server.describe_room(BO, &site, Detail::Name, "Mine", NOW).is_err());
    let stranger = TeamAsk::Create { name: "Crew".into(), people: vec!["eve@example.com".into()] };
    assert_eq!(server.team(ANA, &stranger, &Everyone, NOW), Err(TeamError::NoSuchPerson));
    assert_eq!(lines(&server, &general), before);

    server.team(ANA, &rename(&team, "Crew"), &Everyone, NOW).unwrap();
    assert!(lines(&server, &general).last().unwrap().contains("Crew"));
    // Two teams can have one name; their short names differ.
    let second = made(server.team(BO, &TeamAsk::Create { name: "Field crew".into(), people: Vec::new() }, &Everyone, NOW));
    assert_ne!(second, general);
    assert_eq!(people(&server, &second), [(BO.to_owned(), Role::Owner)]);
}

#[test]
fn a_channels_name_is_its_own_in_the_team_and_general_keeps_its_name() {
    let scratch = Scratch::new("names");
    let Crew { mut server, team, general, site } = crew(&scratch);
    for name in ["site VISITS", "general", "General"] {
        assert_eq!(add(&mut server, ANA, &team, name), Err(TeamError::NameTaken), "{name}");
    }
    let stock = made(add(&mut server, ANA, &team, "Stock"));
    assert_eq!(server.describe_room(ANA, &stock, Detail::Name, "Site visits", NOW), Err(DescribeError::NameTaken));
    assert_eq!(server.describe_room(ANA, &general, Detail::Name, "Everyone", NOW), Err(DescribeError::Fixed));
    assert_eq!(server.describe_room(ANA, &general, Detail::Archived, ARCHIVED, NOW), Err(DescribeError::Fixed));
    server.describe_room(ANA, &general, Detail::Topic, "What everyone should know", NOW).unwrap();
    // A change of case alone is no other channel's name, and an app without teams sends the team's name along.
    server.describe_room(ANA, &stock, Detail::Name, "STOCK", NOW).unwrap();
    server.describe_room(ANA, &stock, Detail::Name, "Field crew / Parts", NOW).unwrap();
    assert_eq!(server.server().room_name(&stock), Some("Parts"));
    server.describe_room(ANA, &site, Detail::Archived, ARCHIVED, NOW).unwrap();
    assert!(server.post(&site, ANA, "one more", NOW).is_err());
}

#[test]
fn a_team_is_full_at_its_limit() {
    let scratch = Scratch::new("full");
    let Crew { mut server, team, .. } = crew(&scratch);
    for number in 2..MAX_CHANNELS {
        made(add(&mut server, ANA, &team, &format!("Channel {number}")));
    }
    assert_eq!(add(&mut server, ANA, &team, "One more"), Err(TeamError::TooMany));
}

#[test]
fn a_person_who_left_the_organisation_leaves_the_team_and_hands_it_on() {
    let scratch = Scratch::new("left");
    let Crew { mut server, general, site, .. } = crew(&scratch);
    let left = server.leave_every_room(ANA, Some(CY), &Everyone, false, NOW).unwrap();
    assert_eq!((left.rooms, left.handed, left.kept, left.conversations), (1, vec![(general.clone(), CY.to_owned())], Vec::new(), 0));
    let now = [(BO.to_owned(), Role::Member), (CY.to_owned(), Role::Owner)];
    assert_eq!((people(&server, &general), people(&server, &site)), (now.to_vec(), now.to_vec()));
}

#[test]
fn an_app_reads_its_teams_after_its_rooms_and_one_without_them_reads_full_names() {
    let scratch = Scratch::new("wire");
    let Crew { mut server, team, general, site } = crew(&scratch);
    let alerts = made(add(&mut server, ANA, &team, "alerts"));
    change(&mut server, ANA, &general, CY, MakeOwner).unwrap();
    let asked = |connection: &mut Connection, server: &mut DurableServer, id, request: &Request| {
        connection.receive_durable_with(server, &Everyone, &framed(id, request), NOW).unwrap()
    };
    let connection = |server: &mut DurableServer, person: &str, features| {
        let mut connection = Connection::with_features(person, FEATURE_ROOM_DETAILS | FEATURE_MORE);
        asked(&mut connection, server, 1, &Request::MoreFeatures { features });
        connection
    };
    let mut new = connection(&mut server, CY, more::ALL);
    let mut old = connection(&mut server, CY, more::ALL & !more::TEAMS);
    let (whole, first) = (ChannelKind::Whole, ChannelKind::General);
    let channels = vec![(general.clone(), first), (alerts.clone(), whole), (site.clone(), whole)];
    let mine = Team { team: team.clone(), name: "Field crew".into(), role: MemberRole::Owner, channels };
    let told = encode(&encode_teams(3, std::slice::from_ref(&mine)).unwrap()).unwrap();
    let listed = vec![alerts.clone(), general.clone(), site.clone()];
    let details = |teams| encode(&encode_details(3, &of(server.server(), &listed, teams)).unwrap()).unwrap();
    let (names, full) = (details(true), details(false));
    let has = |bytes: &[u8], part: &[u8]| bytes.windows(part.len()).any(|window| window == part);
    let list = asked(&mut new, &mut server, 3, &Request::ListRooms);
    assert!(list.ends_with(&told) && has(&list, &names));
    let list = asked(&mut old, &mut server, 3, &Request::ListRooms);
    assert!(has(&list, &full) && !has(&list, &told));
    assert!(has(&full, b"Field crew / General") && !has(&names, b"Field crew"));

    let refusal = |id, code| answer(id, &Response::Error { code, detail: String::new() });
    let ask = |name: &str| Request::Team(TeamAsk::AddChannel { team: team.clone(), name: name.into(), private: false });
    assert_eq!(asked(&mut old, &mut server, 4, &ask("Stock")), refusal(4, E_NOT_ALLOWED));
    let room = encode(&encode_room(5, "field-crew-stock").unwrap()).unwrap();
    assert_eq!(asked(&mut new, &mut server, 5, &ask("Stock")), [answer(5, &Response::Ok { cursor: 0 }), room].concat());
    assert_eq!(asked(&mut new, &mut server, 6, &ask("stock")), refusal(6, E_NAME_TAKEN));
    let mut dee = connection(&mut server, DEE, more::ALL);
    assert_eq!(asked(&mut dee, &mut server, 7, &ask("Mine")), refusal(7, E_NO_SUCH_ROOM));
    let none = encode(&encode_teams(8, &[]).unwrap()).unwrap();
    assert!(asked(&mut dee, &mut server, 8, &Request::ListRooms).ends_with(&none));
}
