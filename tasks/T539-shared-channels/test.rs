//! T539: a channel shared by several teams over a durable server. Everyone in any of them is in it and nobody else, live and
//! after a restart; whoever leads both teams shares it, and whoever leads one stops it; and its own team keeps it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::activity::ActivityFilter;
use crewcraft_proto::frame::encode;
use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::more;
use crewcraft_proto::new_room::{FoundPeople, MAX_ROOM_PEOPLE};
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, encode_request, encode_response};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::teams::{ChannelKind, MAX_SHARED_WITH, SharedChannel, Team, TeamAsk, encode_shared, encode_teams};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::MIN_LINK_MS;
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
const HOUR_MS: u64 = 3_600_000;
const NOW: u64 = 1_800_000_000_000;

use MemberChange::{Add, MakeAdmin, Remove};

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t539-{name}-{}", std::process::id()));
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

/// Ana's team with Bo, an admin, and Cy, and its channel Site; and Dee's team Office with Bo, an admin, and Eve. The
/// server, the two General rooms and Site.
struct Two {
    server: DurableServer,
    crew: String,
    office: String,
    site: String,
}

fn made(done: Result<Done, TeamError>) -> String {
    let Ok(Done::Made(room)) = done else { panic!("a room was made: {done:?}") };
    room
}

fn team(server: &mut DurableServer, owner: &str, name: &str, people: &[&str]) -> String {
    let people = people.iter().map(|person| (*person).to_owned()).collect();
    made(server.team(owner, &TeamAsk::Create { name: name.into(), people }, &Everyone, NOW))
}

fn add(server: &mut DurableServer, actor: &str, team: &str, name: &str, private: bool) -> Result<Done, TeamError> {
    server.team(actor, &TeamAsk::AddChannel { team: team.into(), name: name.into(), private }, &Everyone, NOW)
}

fn share(server: &mut DurableServer, actor: &str, room: &str, team: &str, on: bool) -> Result<Done, TeamError> {
    server.team(actor, &TeamAsk::Share { room: room.into(), team: team.into(), on }, &Everyone, NOW)
}

fn two(scratch: &Scratch) -> Two {
    let mut server = scratch.open();
    let crew = team(&mut server, ANA, "Crew", &[BO, CY]);
    let office = team(&mut server, DEE, "Office", &[BO, EVE]);
    change(&mut server, ANA, &crew, BO, MakeAdmin).unwrap();
    change(&mut server, DEE, &office, BO, MakeAdmin).unwrap();
    let site = made(add(&mut server, ANA, "crew", "Site", false));
    Two { server, crew, office, site }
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

fn are(server: &DurableServer, room: &str, expected: &[(&str, Role)]) {
    let expected: Vec<_> = expected.iter().map(|(person, role)| ((*person).to_owned(), *role)).collect();
    assert_eq!(people(server, room), expected);
}

#[test]
fn everyone_in_any_of_its_teams_is_in_it() {
    let scratch = Scratch::new("people");
    let Two { mut server, crew, office, site } = two(&scratch);
    let general = people(&server, &office);
    server.post(&site, CY, "before", NOW).unwrap();
    share(&mut server, BO, &site, "office", true).unwrap();
    // Its own team's roles count, and whoever leads the other one is a member of it.
    let all = [(ANA, Role::Owner), (BO, Role::Admin), (CY, Role::Member), (DEE, Role::Member), (EVE, Role::Member)];
    are(&server, &site, &all);
    assert_eq!(people(&server, &office), general, "nothing else of either team changes");
    assert_eq!(change(&mut server, ANA, &site, EVE, Remove), Err(MemberError::Fixed));
    server.post(&site, EVE, "hello", NOW).unwrap();
    for (room, person, says) in [(&site, EVE, "Office"), (&office, EVE, "Crew / Site")] {
        let said = lines(&server, person, room);
        assert!(said.last().is_some_and(|line| line.contains(BO) && line.contains(says)), "{said:?}");
    }

    // What either team does to its people is done here in the same step.
    server.add_member(&crew, ANA, "fay@example.org", Role::Guest).unwrap();
    change(&mut server, DEE, &office, "gil@example.org", Add).unwrap();
    change(&mut server, ANA, &crew, CY, Remove).unwrap();
    change(&mut server, DEE, &office, EVE, MakeAdmin).unwrap();
    let now = [
        (ANA, Role::Owner),
        (BO, Role::Admin),
        (DEE, Role::Member),
        (EVE, Role::Member),
        ("fay@example.org", Role::Guest),
        ("gil@example.org", Role::Member),
    ];
    are(&server, &site, &now);
    // Whoever is in both stays with one of them, as what that one makes them: the highest of the two while in both.
    change(&mut server, DEE, &office, "fay@example.org", Add).unwrap();
    assert_eq!(server.server().room(&site).unwrap().role("fay@example.org"), Some(Role::Member));
    change(&mut server, ANA, &crew, BO, Remove).unwrap();
    assert_eq!(server.server().room(&site).unwrap().role(BO), Some(Role::Member));

    let before = people(&server, &site);
    drop(server);
    let mut server = scratch.open();
    assert_eq!(people(&server, &site), before);
    share(&mut server, DEE, &site, "office", false).unwrap();
    are(&server, &site, &[(ANA, Role::Owner), ("fay@example.org", Role::Guest)]);
    drop(server);
    let mut server = scratch.open();
    are(&server, &site, &[(ANA, Role::Owner), ("fay@example.org", Role::Guest)]);
    change(&mut server, DEE, &office, CY, Add).unwrap();
    assert_eq!(server.server().room(&site).unwrap().role(CY), None);
}

#[test]
fn whoever_leads_both_teams_shares_it_and_whoever_leads_one_stops_it() {
    let scratch = Scratch::new("who");
    let Two { mut server, crew, office, site } = two(&scratch);
    let refused = |server: &mut DurableServer, actor: &str, room: &str, team: &str, error: TeamError| {
        assert_eq!(share(server, actor, room, team, true), Err(error), "{actor} {room} {team}");
    };
    refused(&mut server, ANA, &site, "office", TeamError::NoSuchTeam);
    refused(&mut server, ANA, &site, "no-such-team", TeamError::NoSuchTeam);
    refused(&mut server, DEE, &site, "office", TeamError::NoSuchTeam);
    refused(&mut server, CY, &site, "crew", TeamError::NotAllowed);
    change(&mut server, DEE, &office, ANA, Add).unwrap();
    refused(&mut server, ANA, &site, "office", TeamError::NotAllowed);
    change(&mut server, ANA, &crew, DEE, Add).unwrap();
    refused(&mut server, DEE, &site, "office", TeamError::NotAllowed);
    change(&mut server, ANA, &crew, DEE, Remove).unwrap();
    change(&mut server, DEE, &office, ANA, Remove).unwrap();

    let pay = made(add(&mut server, BO, "crew", "Pay", true));
    refused(&mut server, BO, &pay, "office", TeamError::Fixed);
    refused(&mut server, BO, &crew, "office", TeamError::Fixed);
    let plain = server.create_group(BO, "Lunch", &[], &Everyone, NOW).unwrap();
    refused(&mut server, BO, &plain, "office", TeamError::Fixed);

    // Its name is free in every team it is in, now and later.
    let theirs = made(add(&mut server, DEE, "office", "site", false));
    refused(&mut server, BO, &site, "office", TeamError::NameTaken);
    server.describe_room(DEE, &theirs, Detail::Name, "Ours", NOW).unwrap();
    share(&mut server, BO, &site, "office", true).unwrap();
    assert_eq!(server.describe_room(DEE, &theirs, Detail::Name, "Site", NOW), Err(DescribeError::NameTaken));
    assert_eq!(server.describe_room(ANA, &site, Detail::Name, "Ours", NOW), Err(DescribeError::NameTaken));
    assert_eq!(add(&mut server, DEE, "office", "SITE", false), Err(TeamError::NameTaken));

    // A second time changes nothing and says nothing.
    let head = server.server().room(&site).unwrap().head();
    for (actor, team, on) in [(BO, "office", true), (BO, "crew", true), (BO, "crew", false), (ANA, "no-such-team", false)] {
        assert_eq!(share(&mut server, actor, &site, team, on), Ok(Done::At(head)), "{actor} {team} {on}");
    }
    for person in [CY, EVE] {
        assert_eq!(share(&mut server, person, &site, "office", false), Err(TeamError::NotAllowed), "{person}");
    }
    // Ana is not in Office, and Dee is not in Crew.
    for person in [ANA, DEE] {
        share(&mut server, person, &site, "office", false).unwrap();
        assert_eq!(server.server().room(&site).unwrap().role(EVE), None);
        share(&mut server, BO, &site, "office", true).unwrap();
    }
}

#[test]
fn there_is_an_end_to_how_many_teams_and_people_share_it() {
    let scratch = Scratch::new("most");
    let Two { mut server, crew, office, site } = two(&scratch);
    for at in 0..=MAX_SHARED_WITH {
        team(&mut server, BO, &format!("Team {at}"), &[]);
    }
    for at in 0..MAX_SHARED_WITH {
        share(&mut server, BO, &site, &format!("team-{at}"), true).unwrap();
    }
    assert_eq!(share(&mut server, BO, &site, &format!("team-{MAX_SHARED_WITH}"), true), Err(TeamError::TooMany));
    share(&mut server, BO, &site, "team-0", false).unwrap();

    // Ana, Bo and Cy are there. Dee and Eve come with Office, and so many more that one place is left.
    for at in 0..MAX_ROOM_PEOPLE - 5 {
        server.add_member(&office, DEE, &format!("p{at}@example.org"), Role::Member).unwrap();
    }
    server.add_member(&office, DEE, "fay@example.org", Role::Member).unwrap();
    server.add_member(&office, DEE, "gil@example.org", Role::Member).unwrap();
    assert_eq!(share(&mut server, BO, &site, "office", true), Err(TeamError::Full));
    change(&mut server, DEE, &office, "gil@example.org", Remove).unwrap();
    share(&mut server, BO, &site, "office", true).unwrap();
    // Neither team takes anybody the channel has no place for, though it has one itself.
    assert_eq!(change(&mut server, ANA, &crew, "hal@example.org", Add), Err(MemberError::Full));
    change(&mut server, ANA, &crew, EVE, Add).unwrap();
}

#[test]
fn whoever_is_out_of_it_is_out_of_its_call_links_and_activity() {
    let scratch = Scratch::new("out");
    let Two { mut server, crew, office, site } = two(&scratch);
    share(&mut server, BO, &site, "office", true).unwrap();
    let link = |server: &mut DurableServer, person: &str| {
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
        let GuestReply::Created { lobby, .. } = server.guest_meeting_save(person, &GuestMeetingChange::Create(draft), NOW).unwrap() else {
            panic!("a new guest meeting")
        };
        lobby.meeting
    };
    let (eves, bos) = (link(&mut server, EVE), link(&mut server, BO));
    let closed = |server: &mut DurableServer, meeting: u64| server.guest_lobby(ANA, meeting, NOW + 2).unwrap().closed;
    let call = server.call_start(&site, ANA, false, NOW).unwrap();
    for person in [BO, DEE, EVE] {
        server.call_join(&site, person, call, NOW + 1).unwrap();
    }
    server.post(&site, ANA, "@eve @dee @bo look at this", NOW).unwrap();
    let told = |server: &DurableServer, person: &str| server.activity(person, ActivityFilter::All).items.iter().any(|item| item.room == site);
    assert!([BO, DEE, EVE].iter().all(|person| told(&server, person)));

    // Dee, who takes Eve out of Office, leads nothing in the channel.
    change(&mut server, DEE, &office, EVE, Remove).unwrap();
    assert!(!told(&server, EVE) && closed(&mut server, eves));
    assert!(!server.open_call(&site).unwrap().present.contains_key(EVE));
    // Bo is out of one team and stays with the other.
    change(&mut server, DEE, &office, BO, Remove).unwrap();
    assert!(told(&server, BO) && !closed(&mut server, bos));
    assert!(server.open_call(&site).unwrap().present.contains_key(BO));
    change(&mut server, DEE, &office, BO, Add).unwrap();
    change(&mut server, ANA, &crew, BO, Remove).unwrap();
    assert!(told(&server, BO) && !closed(&mut server, bos));

    // Cy, who is in both, keeps his links when it is no longer shared; the others are out.
    change(&mut server, DEE, &office, CY, Add).unwrap();
    let cys = link(&mut server, CY);
    share(&mut server, ANA, &site, "office", false).unwrap();
    assert!(!closed(&mut server, cys));
    assert!(![BO, DEE].iter().any(|person| told(&server, person)) && closed(&mut server, bos));
    let present = &server.open_call(&site).unwrap().present;
    assert!(present.contains_key(ANA) && !present.contains_key(BO) && !present.contains_key(DEE));
    drop(server);
    let mut server = scratch.open();
    assert!(![BO, DEE, EVE].iter().any(|person| told(&server, person)) && closed(&mut server, eves) && closed(&mut server, bos));
    // Nor is what they were told there back when it is shared again.
    change(&mut server, ANA, &crew, DEE, Add).unwrap();
    change(&mut server, ANA, &crew, DEE, MakeAdmin).unwrap();
    share(&mut server, DEE, &site, "office", true).unwrap();
    assert!(![BO, DEE].iter().any(|person| told(&server, person)));
}

#[test]
fn its_own_team_archives_it_and_the_others_do_not() {
    let scratch = Scratch::new("archive");
    let Two { mut server, crew, office, site } = two(&scratch);
    let away = |server: &mut DurableServer, actor: &str, room: &str, away: bool| {
        server.describe_room(actor, room, Detail::Archived, if away { ARCHIVED } else { "" }, NOW).unwrap();
    };
    away(&mut server, DEE, &office, true);
    assert_eq!(share(&mut server, BO, &site, "office", true), Err(TeamError::Archived));
    away(&mut server, DEE, &office, false);
    away(&mut server, ANA, &site, true);
    assert_eq!(share(&mut server, BO, &site, "office", true), Err(TeamError::Archived));
    away(&mut server, ANA, &site, false);
    share(&mut server, BO, &site, "office", true).unwrap();

    away(&mut server, DEE, &office, true);
    server.post(&site, EVE, "still here", NOW).unwrap();
    away(&mut server, ANA, &crew, true);
    assert!(server.post(&site, EVE, "and now?", NOW).is_err());
    // It can still be stopped.
    share(&mut server, DEE, &site, "office", false).unwrap();
}

#[test]
fn an_app_is_told_once_under_one_team_and_which_teams_share_it() {
    let scratch = Scratch::new("told");
    let Two { mut server, crew, office, site } = two(&scratch);
    share(&mut server, BO, &site, "office", true).unwrap();
    let asked = |server: &mut DurableServer, person: &str, features: u64, ask: &Request| {
        let mut connection = Connection::with_features(person, FEATURE_MORE);
        let asks = [&Request::MoreFeatures { features }, ask];
        let answers = asks
            .into_iter()
            .zip(1..)
            .map(|(ask, id)| connection.receive_durable_with(server, &Everyone, &encode(&encode_request(id, ask).unwrap()).unwrap(), NOW).unwrap());
        answers.last().unwrap()
    };
    let teams = vec![("crew".to_owned(), "Crew".to_owned()), ("office".to_owned(), "Office".to_owned())];
    let shared = encode(&encode_shared(2, &[SharedChannel { room: site.clone(), teams }]).unwrap()).unwrap();
    let its = (site.clone(), ChannelKind::Whole);
    let one = |general: &str, team: &str, name: &str, role, more: &[(String, ChannelKind)]| {
        let channels = [&[(general.to_owned(), ChannelKind::General)], more].concat();
        Team { team: team.into(), name: name.into(), role, channels }
    };
    let mine = one(&crew, "crew", "Crew", MemberRole::Admin, std::slice::from_ref(&its));
    let bos = encode(&encode_teams(2, &[mine, one(&office, "office", "Office", MemberRole::Admin, &[])]).unwrap()).unwrap();
    let eves = encode(&encode_teams(2, &[one(&office, "office", "Office", MemberRole::Member, &[its])]).unwrap()).unwrap();
    assert!(asked(&mut server, BO, more::ALL, &Request::ListRooms).ends_with(&[shared.clone(), bos.clone()].concat()));
    assert!(asked(&mut server, EVE, more::ALL, &Request::ListRooms).ends_with(&[shared.clone(), eves].concat()));

    // An app from before is told nothing new, and cannot share.
    let before = more::ALL & !more::SHARED;
    let listed = asked(&mut server, BO, before, &Request::ListRooms);
    assert!(listed.ends_with(&bos) && !listed.windows(shared.len()).any(|part| part == shared));
    let ask = Request::Team(TeamAsk::Share { room: site.clone(), team: "office".into(), on: false });
    assert_ne!(asked(&mut server, BO, before, &ask)[4], encode(&encode_response(2, &Response::Ok { cursor: 0 }).unwrap()).unwrap()[4]);
    assert!(people(&server, &site).iter().any(|(person, _)| person == EVE));
    let _ = asked(&mut server, BO, more::ALL, &ask);
    assert!(!people(&server, &site).iter().any(|(person, _)| person == EVE));
}
