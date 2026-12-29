//! T520: a mention can name a group of people. Those of its people who are in the room are told, as when each is named, and
//! nobody else is; what a message told stays so when the group changes and after a restart. And what a group may be.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use crewcraft_proto::activity::{ActivityFilter, ActivityKind, decode_snapshot};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::mention::{is_group_name, resolve_in};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::people_groups::{Group, MAX_GROUPS, decode_groups};
use crewcraft_proto::push::{Push, decode_push};
use crewcraft_proto::request::{FEATURE_ACTIVITY, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::people_groups::{GroupError, MAX_GROUP_PEOPLE};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";

/// The people with an account.
struct Staff;

impl People for Staff {
    fn includes(&self, email: &str) -> bool {
        [ANA, BO, CY, DEE].contains(&email) || email.starts_with("person")
    }

    fn find(&self, query: &str, _: &str) -> FoundPeople {
        FoundPeople {
            people: [ANA, BO, CY, DEE].iter().filter(|email| email.contains(query)).map(|email| (*email).to_owned()).collect(),
            more: false,
        }
    }
}

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    fn new(name: &str, people: &[&str]) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t520-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        for person in people {
            server.add_member(&room, ANA, person, Role::Member).unwrap();
        }
        Self { path, server, room }
    }

    fn post(&mut self, text: &str) -> u64 {
        self.server.post(&self.room, ANA, text, T0).unwrap()
    }

    fn ask(&mut self, user: &str, request: &Request) -> Vec<Vec<u8>> {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = Connection::with_features(user, FEATURE_ACTIVITY).receive_durable(&mut self.server, &bytes, T0 + 9).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        std::iter::from_fn(|| decoder.next_frame().unwrap()).skip(1).collect()
    }

    /// The messages `user`'s Activity says mention them, oldest first.
    fn told(&mut self, user: &str) -> Vec<u64> {
        let frames = self.ask(user, &Request::ListActivity { filter: ActivityFilter::Mentions });
        let items = decode_snapshot(&frames[0]).unwrap().1.items;
        assert!(items.iter().all(|item| matches!(item.kind, ActivityKind::Message { mentioned: true, .. })));
        items.iter().rev().map(|item| item.target).collect()
    }

    /// The messages and edits whose push to `user`'s app names them.
    fn pushed(&mut self, user: &str) -> Vec<u64> {
        let frames = self.ask(user, &Request::Sync { room: self.room.clone(), cursor: 0 });
        let named = frames.iter().filter_map(|frame| match decode_push(frame).unwrap() {
            Push::Posted { cursor, mentions, .. } | Push::Edited { cursor, mentions, .. } => {
                mentions.iter().any(|name| name == user).then_some(cursor)
            }
            _ => None,
        });
        named.collect()
    }
}

impl Fixture {
    fn group(&mut self, name: &str, people: &[&str]) {
        for person in people {
            assert_eq!(self.server.put_in_group(name, person, &Staff), Ok(true));
        }
    }

    fn restart(&mut self) {
        // The journal has one owner at a time, so the open one makes way first.
        let aside = self.path.with_extension("aside");
        self.server = DurableServer::open(&aside).unwrap();
        let _ = std::fs::remove_file(aside);
        self.server = DurableServer::open(&self.path).unwrap();
    }

    /// The groups the server tells `user` of, or how it refuses.
    fn listed(&mut self, user: &str, features: u64) -> Result<Vec<Group>, u16> {
        let mut connection = Connection::with_features(user, FEATURE_ACTIVITY | FEATURE_MORE);
        let mut send = |id: u32, request: Request| {
            let bytes = encode(&encode_request(id, &request).unwrap()).unwrap();
            let answer = connection.receive_durable(&mut self.server, &bytes, T0).unwrap();
            let mut decoder = Decoder::new();
            decoder.push(&answer);
            std::iter::from_fn(|| decoder.next_frame().unwrap()).collect::<Vec<_>>()
        };
        send(1, Request::MoreFeatures { features });
        let frames = send(2, Request::ListGroups { room: self.room.clone() });
        match decode_response(&frames[0]).unwrap() {
            (2, Response::Ok { cursor }) => {
                let (id, groups) = decode_groups(&frames[1]).unwrap();
                assert_eq!((id, cursor), (2, groups.len() as u64));
                Ok(groups)
            }
            (_, Response::Error { code, .. }) => Err(code),
            other => panic!("{other:?}"),
        }
    }
}

fn seen(name: &str, here: u32, mine: bool) -> Group {
    Group { name: name.to_owned(), here, mine }
}

#[test]
fn a_group_tells_those_of_its_people_who_are_in_the_room() {
    let mut f = Fixture::new("told", &[BO, CY]);
    f.group("on-call", &[ANA, BO, DEE]);
    let message = f.post("@On-Call: the heat is out");
    assert_eq!((f.told(BO), f.pushed(BO)), (vec![message], vec![message]));
    assert!(f.told(CY).is_empty() && f.pushed(CY).is_empty(), "in the room and not in the group");
    assert!(f.told(ANA).is_empty(), "the author is never told");
    assert!(f.told(DEE).is_empty(), "in the group and not in the room");
    let both = f.post("@on-call and @bo");
    let members = [ANA, BO, CY].map(str::to_owned);
    assert_eq!(resolve_in(["bo".to_owned(), "on-call".to_owned()], &members, f.server.server().groups()), [BO, ANA]);
    assert_eq!(f.told(BO), [message, both], "once for a message that names him twice");

    // Whoever joins the group later is told of what is written from then on, and by an edit only when it names more.
    f.group("on-call", &[CY]);
    assert!(f.told(CY).is_empty());
    f.server.edit(&f.room, ANA, both, "@on-call, and @bo!", T0 + 1).unwrap();
    assert!(f.told(CY).is_empty() && f.told(BO).len() == 2);
    let plain = f.post("no one yet");
    f.server.edit(&f.room, ANA, plain, "now @on-call", T0 + 2).unwrap();
    assert_eq!(f.told(CY), [plain]);

    // Out of the group, and the group gone: the name mentions nobody.
    assert_eq!(f.server.take_out_of_group("on-call", BO), Ok(true));
    f.post("@on-call again");
    let bo = f.told(BO);
    assert_eq!(bo.len(), 3);
    for person in [ANA, CY, DEE] {
        assert_eq!(f.server.take_out_of_group("on-call", person), Ok(true));
    }
    assert!(f.server.server().groups().is_empty());
    f.post("@on-call nobody");
    assert_eq!(f.told(CY).len(), 2);

    // After a restart everybody has been told of the same messages.
    let before = (f.told(BO), f.told(CY), f.pushed(BO), f.pushed(CY));
    f.restart();
    assert_eq!((f.told(BO), f.told(CY)), (before.0, before.1));
    assert_eq!((f.pushed(BO), f.pushed(CY)), (before.2, before.3));
}

#[test]
fn a_room_made_after_the_group_knows_it_too() {
    let mut f = Fixture::new("later", &[BO]);
    f.group("crew", &[BO]);
    f.room = f.server.create_room(ANA, "New").unwrap();
    f.server.add_member(&f.room, ANA, BO, Role::Member).unwrap();
    let message = f.post("@crew");
    assert_eq!((f.told(BO), f.pushed(BO)), (vec![message], vec![message]));
    f.restart();
    let after = f.post("@crew still");
    assert_eq!((f.told(BO), f.pushed(BO)), (vec![message, after], vec![message, after]));
}

#[test]
fn someone_in_a_room_sees_the_groups_that_have_people_there() {
    let mut f = Fixture::new("seen", &[BO, CY]);
    f.group("office", &[BO, CY, DEE]);
    f.group("elsewhere", &[DEE]);
    f.group("crew", &[ANA]);
    assert_eq!(f.listed(BO, more::ALL), Ok(vec![seen("crew", 1, false), seen("office", 2, true)]));
    assert_eq!(f.listed(ANA, more::ALL), Ok(vec![seen("crew", 1, true), seen("office", 2, false)]));
    let nowhere = f.listed(DEE, more::ALL).unwrap_err();
    f.room = "no-such-room".to_owned();
    assert_eq!(f.listed(DEE, more::ALL), Err(nowhere), "whether there is a room is not for them to know");
    f.room = "plans".to_owned();
    assert!(f.listed(BO, more::ALL & !more::GROUPS).is_err(), "only for an app that knows them");
}

#[test]
fn what_a_group_can_be() {
    for good in ["a", "on-call", "crew_2", &"x".repeat(32)] {
        assert!(is_group_name(good), "{good}");
    }
    for bad in ["", "Crew", "2nd", "-a", "a-", "a.b", "a b", "bo@example.org", "everyone", &"x".repeat(33)] {
        assert!(!is_group_name(bad), "{bad}");
    }
    let mut f = Fixture::new("rules", &[BO]);
    assert_eq!(f.server.put_in_group("everyone", BO, &Staff), Err(GroupError::BadName));
    assert_eq!(f.server.put_in_group("crew", "nobody@example.org", &Staff), Err(GroupError::NoSuchPerson));
    assert_eq!(f.server.take_out_of_group("crew", BO), Ok(false));
    f.group("crew", &[BO]);
    assert_eq!(f.server.put_in_group("crew", BO, &Staff), Ok(false));
    for n in 1..MAX_GROUP_PEOPLE {
        f.server.put_in_group("crew", &format!("person{n}@example.org"), &Staff).unwrap();
    }
    assert_eq!(f.server.put_in_group("crew", ANA, &Staff), Err(GroupError::Full));
    assert_eq!(f.server.put_in_group("crew", BO, &Staff), Ok(false), "who is in it still is");
    for n in 1..MAX_GROUPS {
        f.group(&format!("g{n}"), &[BO]);
    }
    assert_eq!(f.server.put_in_group("one-more", BO, &Staff), Err(GroupError::Full));
    f.group("g1", &[ANA]);
    assert_eq!(f.listed(BO, more::ALL).unwrap().len(), MAX_GROUPS);

    // Someone who left is in none, also after a restart.
    f.server.leave_every_room(BO, None, &Staff, true, T0).unwrap();
    assert!(f.server.server().groups()["g1"].contains(BO), "a dry run changes nothing");
    f.server.leave_every_room(BO, None, &Staff, false, T0).unwrap();
    for _ in 0..2 {
        assert!(f.server.server().groups().values().all(|people| !people.contains(BO)));
        assert_eq!(f.server.server().groups()["g1"], BTreeSet::from([ANA.to_owned()]));
        f.restart();
    }
}
