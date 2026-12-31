//! T447: the server keeps each person's own sections of their room list. They survive a restart, only the change made from
//! the newest is taken, rooms the person is not in are left out, and only a client that knows of sections is served them.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::sections::{Section, decode_sections};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NOT_ALLOWED, E_RATE_LIMITED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::server::POST_BURST;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    /// Ana and Bo are in the first two rooms, Ana alone in the third.
    rooms: [String; 3],
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn fixture(name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("crewcraft-t447-{name}-{}.journal", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let rooms = ["Plans", "Site", "Board"].map(|name| server.create_room(ANA, name).unwrap());
    for room in &rooms[..2] {
        server.add_member(room, ANA, BO, Role::Member).unwrap();
    }
    Fixture { path, server, rooms }
}

fn section(name: &str, rooms: &[&String]) -> Section {
    Section { name: name.into(), rooms: rooms.iter().map(|room| (*room).clone()).collect() }
}

impl Fixture {
    /// The answer to `request`, and the frames after it.
    fn ask(&mut self, connection: &mut Connection, request: &Request, now: u64) -> (Response, Vec<Vec<u8>>) {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = connection.receive_durable(&mut self.server, &bytes, now).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        let mut frames = std::iter::from_fn(|| decoder.next_frame().unwrap());
        let (_, response) = decode_response(&frames.next().unwrap()).unwrap();
        (response, frames.collect())
    }

    /// The new revision, or the code of the refusal.
    fn set(&mut self, connection: &mut Connection, base: u64, sections: &[Section]) -> Result<u64, u16> {
        match self.ask(connection, &Request::SetSections { base, sections: sections.to_vec() }, T0).0 {
            Response::Ok { cursor } => Ok(cursor),
            Response::Error { code, .. } => Err(code),
        }
    }

    /// The person's sections, unless `known` is their revision.
    fn list(&mut self, connection: &mut Connection, known: u64) -> Option<(u64, Vec<Section>)> {
        let (answer, frames) = self.ask(connection, &Request::ListSections { known }, T0);
        let Response::Ok { cursor } = answer else { panic!("{answer:?}") };
        let read = frames.first().map(|frame| decode_sections(frame).unwrap());
        assert_eq!(read.as_ref().map_or(known, |(_, revision, _)| *revision), cursor);
        read.map(|(_, revision, sections)| (revision, sections))
    }
}

/// A connection that asked for the second set of features.
fn newer(fixture: &mut Fixture, user: &str) -> Connection {
    let mut connection = Connection::with_features(user, FEATURE_MORE);
    let (answer, _) = fixture.ask(&mut connection, &Request::MoreFeatures { features: more::ALL }, T0);
    let never = more::FEEDBACK | more::SERVICE_LOOKS | more::ADMINISTRATION | more::LINK_PREVIEWS | more::GUEST_LINKS;
    assert_eq!(answer, Response::Ok { cursor: more::ALL & !never });
    connection
}

#[test]
fn a_persons_sections_are_their_own_and_survive_a_restart() {
    let mut fixture = fixture("own");
    let [plans, site, _] = fixture.rooms.clone();
    let (mut ana, mut bo) = (newer(&mut fixture, ANA), newer(&mut fixture, BO));
    assert_eq!(fixture.list(&mut bo, 0), None);
    let sections = [section("Clients", &[&site, &plans]), section("Later", &[])];
    let revision = fixture.set(&mut bo, 0, &sections).unwrap();
    assert!(revision > 0);
    assert_eq!(fixture.list(&mut bo, 0), Some((revision, sections.to_vec())));
    assert_eq!(fixture.list(&mut bo, revision), None, "he has them");
    assert_eq!(fixture.list(&mut ana, 0), None, "they are his own");
    fixture.server = DurableServer::open(&fixture.path).unwrap();
    assert_eq!(fixture.list(&mut bo, 0), Some((revision, sections.to_vec())), "after a restart");
}

#[test]
fn only_a_change_to_the_newest_is_taken_and_nothing_is_written_for_none() {
    let mut fixture = fixture("newest");
    let (mut desk, mut phone) = (newer(&mut fixture, BO), newer(&mut fixture, BO));
    let first = fixture.set(&mut desk, 0, &[section("Clients", &[])]).unwrap();
    assert_eq!(fixture.set(&mut phone, 0, &[section("Later", &[])]), Err(E_CONFLICT));
    assert_eq!(fixture.list(&mut phone, 0), Some((first, vec![section("Clients", &[])])), "what the other device made is there");
    let size = fixture.server.journal_size();
    assert_eq!(fixture.set(&mut phone, first, &[section("Clients", &[])]), Ok(first));
    assert_eq!(fixture.server.journal_size(), size);
    assert!(fixture.set(&mut phone, first, &[]).unwrap() > first);
    // A device that has the old ones learns that there are none now.
    assert!(matches!(fixture.list(&mut desk, first), Some((_, sections)) if sections.is_empty()));
}

#[test]
fn rooms_the_person_is_not_in_are_left_out_like_rooms_there_are_not() {
    let mut fixture = fixture("rooms");
    let [plans, site, board] = fixture.rooms.clone();
    let mut bo = newer(&mut fixture, BO);
    let revision = fixture.set(&mut bo, 0, &[section("Clients", &[&board, &plans, &"no-such-room".into(), &site])]).unwrap();
    assert_eq!(fixture.list(&mut bo, 0).unwrap().1, [section("Clients", &[&plans, &site])]);
    // A room he leaves comes back to its place should he, until he changes his sections.
    fixture.server.remove_member(&plans, ANA, BO).unwrap();
    assert_eq!(fixture.list(&mut bo, 0).unwrap().1, [section("Clients", &[&plans, &site])]);
    fixture.set(&mut bo, revision, &[section("Clients", &[&site, &plans])]).unwrap();
    assert_eq!(fixture.list(&mut bo, 0).unwrap().1, [section("Clients", &[&site])]);
}

#[test]
fn changes_come_out_of_the_persons_bucket() {
    let mut fixture = fixture("bucket");
    let mut bo = newer(&mut fixture, BO);
    let mut revision = 0;
    for change in 0..POST_BURST {
        revision = fixture.set(&mut bo, revision, &[section(&change.to_string(), &[])]).unwrap();
    }
    assert_eq!(fixture.set(&mut bo, revision, &[]), Err(E_RATE_LIMITED));
    assert_eq!(fixture.list(&mut bo, revision), None, "nothing changed");
    let later = Request::SetSections { base: revision, sections: Vec::new() };
    assert!(matches!(fixture.ask(&mut bo, &later, T0 + 60_000).0, Response::Ok { .. }));
}

#[test]
fn a_client_that_did_not_ask_for_sections_is_refused() {
    let mut fixture = fixture("older");
    let mut older = Connection::with_features(BO, FEATURE_MORE);
    fixture.ask(&mut older, &Request::MoreFeatures { features: more::MENTIONS_ONLY }, T0);
    assert_eq!(fixture.set(&mut older, 0, &[section("Clients", &[])]), Err(E_NOT_ALLOWED));
    let (answer, frames) = fixture.ask(&mut older, &Request::ListSections { known: 0 }, T0);
    assert!(matches!(answer, Response::Error { code: E_NOT_ALLOWED, .. }) && frames.is_empty());
}
