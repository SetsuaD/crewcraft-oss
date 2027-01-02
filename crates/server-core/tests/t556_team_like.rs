//! T556: a new team that starts with the channels another has: their names, topics and rules, and nothing that is in them;
//! which channels those are; the same after a restart; and who may ask.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use crewcraft_proto::frame::encode;
use crewcraft_proto::more;
use crewcraft_proto::new_room::{FoundPeople, encode_room};
use crewcraft_proto::posting::Posting;
use crewcraft_proto::request::{FEATURE_MORE, FEATURE_ROOM_DETAILS, Request, Response, encode_request, encode_response};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_proto::teams::TeamAsk;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_NO_SUCH_ROOM, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_details::posting;
use crewcraft_server_core::room_service::EventKind;
use crewcraft_server_core::teams::{Done, MAX_CHANNELS_A_DAY, TeamError};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const DEE: &str = "dee@example.org";
const NOW: u64 = 1_800_000_000_000;

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t556-{name}-{}", std::process::id()));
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

fn made(done: Result<Done, TeamError>) -> String {
    let Ok(Done::Made(room)) = done else { panic!("a room was made: {done:?}") };
    room
}

fn new_team(server: &mut DurableServer, owner: &str, name: &str, people: &[&str]) -> String {
    let people = people.iter().map(|person| (*person).to_owned()).collect();
    made(server.team(owner, &TeamAsk::Create { name: name.into(), people }, &Everyone, NOW))
}

fn add(server: &mut DurableServer, actor: &str, team: &str, name: &str, private: bool) -> String {
    made(server.team(actor, &TeamAsk::AddChannel { team: team.into(), name: name.into(), private }, &Everyone, NOW))
}

fn like(server: &mut DurableServer, actor: &str, name: &str, people: &[&str], like: &str) -> Result<Done, TeamError> {
    let people = people.iter().map(|person| (*person).to_owned()).collect();
    server.team(actor, &TeamAsk::CreateLike { name: name.into(), people, like: like.into() }, &Everyone, NOW)
}

fn put(server: &mut DurableServer, room: &str, what: Detail, text: &str) {
    server.describe_room(ANA, room, what, text, NOW).unwrap();
}

/// The rooms of `person`.
fn rooms(server: &DurableServer, person: &str) -> Vec<String> {
    server.server().rooms_of(person).into_iter().map(|room| room.slug).collect()
}

/// Ana's rooms whose short names begin with `team`: name, topic, and who may write there.
fn channels(server: &DurableServer, team: &str) -> Vec<(String, String, Posting)> {
    let listed: Vec<_> = rooms(server, ANA).into_iter().filter(|room| room.starts_with(team)).collect();
    let server = server.server();
    // Only the rooms with a rule are told.
    let rules: BTreeMap<_, _> = posting(server, &listed, ANA).into_iter().collect();
    let rule = |room: &String| rules.get(room).map(|rule| rule.posting).unwrap_or_default();
    listed.iter().map(|room| (server.room_name(room).unwrap().into(), server.room_topic(room).into(), rule(room))).collect()
}

fn lines(server: &DurableServer, room: &str) -> Vec<String> {
    let Since::Events(events) = server.server().room(room).unwrap().sync(ANA, 0).unwrap() else { panic!("the log is whole") };
    events.into_iter().filter(|(_, event)| event.kind == EventKind::RoomLine).map(|(_, event)| event.html).collect()
}

#[test]
fn a_team_starts_with_the_channels_another_has_and_nothing_that_is_in_them() {
    let scratch = Scratch::new("copies");
    let mut server = scratch.open();
    // Ana's Office with Dee: a private channel, one of another team, and an archived one are its own affair.
    let general = new_team(&mut server, ANA, "Office", &[DEE]);
    let news = add(&mut server, ANA, "office", "News", false);
    add(&mut server, ANA, "office", "Stock", false);
    add(&mut server, ANA, "office", "Pay", true);
    let old = add(&mut server, ANA, "office", "Old", false);
    new_team(&mut server, ANA, "Yard", &[]);
    let gate = add(&mut server, ANA, "yard", "Gate", false);
    server.team(ANA, &TeamAsk::Share { room: gate, team: "office".into(), on: true }, &Everyone, NOW).unwrap();
    put(&mut server, &general, Detail::Topic, "All of us");
    put(&mut server, &news, Detail::Topic, "What is new");
    put(&mut server, &news, Detail::Posting, "admins");
    put(&mut server, &old, Detail::Archived, ARCHIVED);
    server.post(&news, DEE, "hello", NOW).unwrap_err();
    server.post(&general, DEE, "hello", NOW).unwrap();

    let crew = made(like(&mut server, ANA, "Crew", &[BO], "office"));
    let row = |name: &str, topic: &str, rule| (name.to_owned(), topic.to_owned(), rule);
    let everyone = Posting::Everyone;
    let copied = [row("General", "All of us", everyone), row("News", "What is new", Posting::Admins), row("Stock", "", everyone)];
    assert_eq!(channels(&server, "crew"), copied);
    let people = [(ANA.to_owned(), Role::Owner), (BO.to_owned(), Role::Member)];
    for room in rooms(&server, BO) {
        assert_eq!(server.server().room(&room).unwrap().members(), people, "{room}: its own people, and nobody of the other team");
        assert!(lines(&server, &room).iter().all(|line| !line.contains("Office")), "the people of the new team are not told of the other");
    }
    let said = lines(&server, &crew);
    assert!(said.contains(&format!("{ANA} made the team with 2 more channels.")) && said.iter().all(|line| !line.contains("added the channel")));

    // A channel of either changes nothing in the other, and it is all there after a restart.
    add(&mut server, ANA, "office", "Later", false);
    drop(server);
    let mut server = scratch.open();
    assert_eq!(channels(&server, "crew"), copied);
    // Of an archived team, what was archived with it is copied, and is not archived in the new one.
    put(&mut server, &general, Detail::Archived, ARCHIVED);
    made(like(&mut server, ANA, "Again", &[], "office"));
    let names: Vec<_> = channels(&server, "again").into_iter().map(|(name, ..)| name).collect();
    assert_eq!(names, ["General", "Later", "News", "Old", "Stock"]);
    for room in rooms(&server, ANA).iter().filter(|room| room.starts_with("again")) {
        server.post(room, ANA, "hello", NOW).unwrap();
    }
}

#[test]
fn the_channels_count_as_added_that_day_and_there_are_all_of_them_or_no_team() {
    let scratch = Scratch::new("many");
    let mut server = scratch.open();
    new_team(&mut server, ANA, "Office", &[BO]);
    let own = 60;
    for number in 0..own {
        add(&mut server, ANA, "office", &format!("c{number}"), false);
    }
    let fits = MAX_CHANNELS_A_DAY / own;
    for number in 0..fits {
        made(like(&mut server, BO, &format!("t{number}"), &[], "office"));
    }
    let before = rooms(&server, BO).len();
    assert_eq!(like(&mut server, BO, "more", &[], "office"), Err(TeamError::TooMany));
    assert_eq!(rooms(&server, BO).len(), before);
}

#[test]
fn only_someone_in_the_team_and_an_app_that_was_told_of_it_makes_one_like_it() {
    let scratch = Scratch::new("wire");
    let mut server = scratch.open();
    new_team(&mut server, ANA, "Office", &[BO]);
    assert_eq!(like(&mut server, DEE, "Mine", &[], "office"), Err(TeamError::NoSuchTeam));
    assert_eq!(like(&mut server, DEE, "Mine", &[], "nowhere"), Err(TeamError::NoSuchTeam));

    let framed = |id, request: &Request| encode(&encode_request(id, request).unwrap()).unwrap();
    let answer = |id, response: &Response| encode(&encode_response(id, response).unwrap()).unwrap();
    let refusal = |id, code| answer(id, &Response::Error { code, detail: String::new() });
    let ask = Request::Team(TeamAsk::CreateLike { name: "Mine".into(), people: Vec::new(), like: "office".into() });
    let mut asked = |person: &str, features, id| {
        let mut connection = Connection::with_features(person, FEATURE_ROOM_DETAILS | FEATURE_MORE);
        connection.receive_durable_with(&mut server, &Everyone, &framed(1, &Request::MoreFeatures { features }), NOW).unwrap();
        connection.receive_durable_with(&mut server, &Everyone, &framed(id, &ask), NOW).unwrap()
    };
    assert_eq!(asked(BO, more::ALL & !more::LIKE_TEAMS, 2), refusal(2, E_NOT_ALLOWED));
    assert_eq!(asked(DEE, more::ALL, 3), refusal(3, E_NO_SUCH_ROOM));
    let room = encode(&encode_room(4, "mine-general").unwrap()).unwrap();
    assert_eq!(asked(BO, more::ALL, 4), [answer(4, &Response::Ok { cursor: 0 }), room].concat());
}
