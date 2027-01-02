//! T555: a room's admins let a service only suggest messages there: it posts nothing, whatever its role, until they let it; it
//! can be said before the service is in the room; the room is told; and all of it holds after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::posting::{Posting, decode_posters};
use crewcraft_proto::request::{FEATURE_MEMBERS, FEATURE_MORE, Request, encode_request};
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::suggestions::Suggest;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::durable::{DurableError, DurableServer};
use crewcraft_server_core::members::{Asked, MemberError};
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::room_service::ServiceError;
use crewcraft_server_core::server::ServerError;
use crewcraft_server_core::service_post::{Posted, ServicePostError};
use crewcraft_server_core::service_reads::ReadError;
use crewcraft_server_core::suggestions::SuggestError;

const T0: u64 = 1_800_000_000_000;
/// Long enough between two requests that nobody meets the rate limit.
const STEP: u64 = 5_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const HELPER: &str = "service:helper";
const OTHER: &str = "service:other";

/// Everybody at example.org, and services people may write to.
struct Known;

impl People for Known {
    fn includes(&self, email: &str) -> bool {
        email.ends_with("@example.org")
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn takes_messages(&self, address: &str) -> bool {
        address.starts_with("service:")
    }
}

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    room: String,
    direct: String,
    now: u64,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    /// Ana's room with Bo and the helper in it, who may read it; and Ana's direct message with the helper.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t555-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        for member in [BO, HELPER] {
            server.add_member(&room, ANA, member, Role::Member).unwrap();
        }
        server.post(&room, BO, "Before the helper could read", T0).unwrap();
        server.let_service_read(&room, ANA, HELPER, true, T0).unwrap();
        let direct = server.open_direct(ANA, HELPER, &Known, T0).unwrap();
        Self { path, server, room, direct, now: T0 }
    }

    fn tick(&mut self) -> u64 {
        self.now += STEP;
        self.now
    }

    fn suggest(&mut self, suggest: &Suggest) -> Result<Posted, SuggestError> {
        let now = self.tick();
        self.server.suggest(HELPER, suggest, &Known, now)
    }

    fn one(&self, key: &str, text: &str) -> Suggest {
        Suggest { person: ANA.into(), room: self.room.clone(), quoted: None, key: key.into(), text: text.into(), note: String::new() }
    }

    fn restart(&mut self) {
        // The first server closes its journal before the second opens it.
        let spare = std::env::temp_dir().join(format!("crewcraft-t555-spare-{}-{:p}.journal", std::process::id(), &self.now));
        self.server = DurableServer::open(&spare).unwrap();
        self.server = DurableServer::open(&self.path).unwrap();
        let _ = std::fs::remove_file(&spare);
    }
}

impl Fixture {
    fn post(&mut self, key: &str) -> Result<Posted, ServicePostError> {
        let now = self.tick();
        self.server.service_post(&self.room, HELPER, key, "From the helper", now)
    }

    fn change(&mut self, actor: &str, person: &str, change: MemberChange) -> Result<u64, MemberError> {
        let now = self.tick();
        let seen = MemberRole::Member;
        let room = self.room.clone();
        self.server.change_member(actor, &Asked { room: &room, person, change, seen }, &Known, now)
    }

    /// The services that the room's members frame says may post.
    fn posters(&mut self) -> Vec<String> {
        let mut connection = Connection::with_features(ANA, FEATURE_MEMBERS | FEATURE_MORE);
        let mut decoder = Decoder::new();
        for ask in [Request::MoreFeatures { features: more::POSTERS }, Request::ListMembers { room: self.room.clone() }] {
            let now = self.tick();
            decoder.push(&connection.receive_durable(&mut self.server, &encode(&encode_request(1, &ask).unwrap()).unwrap(), now).unwrap());
        }
        std::iter::from_fn(|| decoder.next_frame().unwrap()).find_map(|frame| decode_posters(&frame).ok()).unwrap().1
    }

    /// The words of the room's last line.
    fn last(&self) -> String {
        let room = self.server.server().room(&self.room).unwrap();
        let Since::Events(events) = room.sync(ANA, room.head() - 1).unwrap() else { panic!("too much was said") };
        events.last().unwrap().1.html.clone()
    }
}

fn refused(posted: Result<Posted, ServicePostError>) -> bool {
    posted == Err(ServicePostError::Durable(DurableError::Server(ServerError::Service(ServiceError::NotAllowed))))
}

#[test]
fn a_service_that_may_only_suggest_posts_nothing() {
    let mut f = Fixture::new("only");
    assert_eq!(f.posters(), [HELPER]);
    f.post("first").unwrap();
    assert_eq!(f.change(BO, HELPER, MemberChange::StopPosts), Err(MemberError::NotAllowed), "a member decides nothing");
    let told = f.change(ANA, HELPER, MemberChange::StopPosts).unwrap();
    assert_eq!(f.last(), "ana@example.org let the service helper only suggest messages in this room, which somebody here sends or not.");
    assert_eq!(f.change(ANA, HELPER, MemberChange::StopPosts), Ok(told), "said once");
    let question = f.server.post(&f.room, BO, "When?", f.now).unwrap();
    let room = f.room.clone();
    for _ in 0..2 {
        assert!(f.posters().is_empty());
        assert!(refused(f.post("second")));
        let now = f.tick();
        let reply = f.server.service_reply(&room, HELPER, question, "third", "Now", now);
        assert!(
            matches!(reply, Err(ReadError::Post(ServicePostError::Durable(DurableError::Server(ServerError::Service(ServiceError::NotAllowed)))))),
            "{reply:?}"
        );
        assert!(f.post("first").unwrap().found, "what it asked for before is still answered");
        f.restart();
    }
    let one = f.one("fourth", "Tomorrow");
    f.suggest(&one).unwrap();
    // Everyone else writes as before, and other services too.
    f.server.post(&room, BO, "Hello?", f.now).unwrap();
    f.change(ANA, HELPER, MemberChange::AllowPosts).unwrap();
    assert_eq!(f.last(), "ana@example.org let the service helper post in this room.");
    f.post("second").unwrap();
}

#[test]
fn neither_a_role_nor_leaving_nor_the_rooms_rule_lets_it_post() {
    let mut f = Fixture::new("stays");
    f.change(ANA, HELPER, MemberChange::StopPosts).unwrap();
    f.change(ANA, HELPER, MemberChange::MakeAdmin).unwrap();
    assert!(refused(f.post("admin")));
    // An admin may be said this of too, and let post again.
    f.change(ANA, HELPER, MemberChange::AllowPosts).unwrap();
    f.post("admin").unwrap();
    f.change(ANA, HELPER, MemberChange::StopPosts).unwrap();
    let room = f.room.clone();
    f.server.remove_member(&room, ANA, HELPER).unwrap();
    f.server.add_member(&room, ANA, HELPER, Role::Member).unwrap();
    assert!(refused(f.post("back")));
    for rule in [Posting::Admins, Posting::Everyone] {
        let now = f.tick();
        f.server.describe_room(ANA, &room, Detail::Posting, rule.text(), now).unwrap();
        assert!(refused(f.post("rule")));
    }
}

#[test]
fn an_owner_says_it_before_the_service_is_in_the_room() {
    let mut f = Fixture::new("before");
    let room = f.room.clone();
    let now = f.tick();
    assert_eq!(f.server.let_service_post(&room, BO, OTHER, false, now), Err(MemberError::NotAllowed));
    assert_eq!(f.server.let_service_post(&room, ANA, BO, false, now), Err(MemberError::NotAllowed), "a person is not a service");
    assert_eq!(f.server.let_service_post(&f.direct, ANA, HELPER, false, now), Err(MemberError::Fixed));
    assert_eq!(f.server.let_service_post(&room, ANA, OTHER, true, now), Ok(false), "a service posts where nothing is said");
    assert_eq!(f.server.let_service_post(&room, ANA, OTHER, false, now), Ok(true));
    assert_eq!(f.server.let_service_post(&room, ANA, OTHER, false, now), Ok(false));
    f.restart();
    f.server.add_member(&room, ANA, OTHER, Role::Member).unwrap();
    let now = f.tick();
    assert!(refused(f.server.service_post(&room, OTHER, "one", "Hello", now)));
    let said = |f: &Fixture, service: &str| f.server.service_rooms(service).into_iter().find(|found| found.slug == room).unwrap();
    assert!(!said(&f, OTHER).posts && said(&f, HELPER).posts);
    // Everybody else is told of it by asking for the members; somebody not in the room is nobody to them.
    assert_eq!(f.change(ANA, "service:nobody", MemberChange::StopPosts), Err(MemberError::NoSuchPerson));
}
