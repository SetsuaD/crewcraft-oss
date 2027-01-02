//! T443: a person can have a room notify them only of what mentions them. It is one choice of three with muting, survives a
//! restart, and only a client that asked for the second set of features is told of it or may choose it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::push::{Push, decode_push};
use crewcraft_proto::request::{FEATURE_MORE, FEATURE_ROOM_SETTINGS, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_settings::{RoomSetting, RoomSettings, decode_list};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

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

fn fixture(name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("crewcraft-t443-{name}-{}.journal", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Plans").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    Fixture { path, server, room }
}

impl Fixture {
    /// The answer to `request`, and the frames after it.
    fn ask(&mut self, connection: &mut Connection, request: &Request) -> (Response, Vec<Vec<u8>>) {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = connection.receive_durable(&mut self.server, &bytes, T0).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        let mut frames = std::iter::from_fn(|| decoder.next_frame().unwrap());
        let (_, response) = decode_response(&frames.next().unwrap()).unwrap();
        (response, frames.collect())
    }

    /// Whether the server took the choice.
    fn choose(&mut self, connection: &mut Connection, setting: RoomSetting, on: bool) -> bool {
        let request = Request::SetRoomSetting { room: self.room.clone(), setting, on };
        match self.ask(connection, &request).0 {
            Response::Ok { .. } => true,
            Response::Error { code, .. } => {
                assert_eq!(code, E_NOT_ALLOWED);
                false
            }
        }
    }

    /// The settings the server tells this client, which it says the same in the list and after a sync.
    fn told(&mut self, connection: &mut Connection) -> RoomSettings {
        let (_, frames) = self.ask(connection, &Request::ListRoomSettings);
        let listed = decode_list(&frames[0]).unwrap().1[0].settings;
        let (_, frames) = self.ask(connection, &Request::Sync { room: self.room.clone(), cursor: 0 });
        let pushed = frames.iter().find_map(|frame| match decode_push(frame).unwrap() {
            Push::RoomSettings { settings, .. } => Some(settings),
            _ => None,
        });
        assert_eq!(pushed, Some(listed));
        listed
    }
}

/// A connection that asked for the second set of features.
fn newer(fixture: &mut Fixture, user: &str) -> Connection {
    let mut connection = Connection::with_features(user, FEATURE_ROOM_SETTINGS | FEATURE_MORE);
    // It is given what both know, and no bit the server has no name for.
    let (answer, _) = fixture.ask(&mut connection, &Request::MoreFeatures { features: u64::MAX });
    let never = more::FEEDBACK | more::SERVICE_LOOKS | more::ADMINISTRATION | more::LINK_PREVIEWS | more::GUEST_LINKS;
    assert_eq!(answer, Response::Ok { cursor: more::ALL & !never });
    connection
}

fn chosen(muted: bool, mentions_only: bool) -> RoomSettings {
    RoomSettings { muted, mentions_only, ..RoomSettings::default() }
}

#[test]
fn it_is_one_choice_of_three_and_muting_keeps_what_was_under_it() {
    let mut fixture = fixture("choice");
    let mut bo = newer(&mut fixture, BO);
    for (setting, on, now) in [
        (RoomSetting::MentionsOnly, true, chosen(false, true)),
        (RoomSetting::Muted, true, chosen(true, true)),
        (RoomSetting::Muted, false, chosen(false, true)),
        (RoomSetting::Muted, true, chosen(true, true)),
        // Already on underneath, and still a change: it unmutes.
        (RoomSetting::MentionsOnly, true, chosen(false, true)),
        (RoomSetting::Muted, true, chosen(true, true)),
        (RoomSetting::MentionsOnly, false, chosen(false, false)),
        (RoomSetting::Muted, true, chosen(true, false)),
        (RoomSetting::MentionsOnly, false, chosen(false, false)),
        (RoomSetting::MentionsOnly, true, chosen(false, true)),
    ] {
        assert!(fixture.choose(&mut bo, setting, on));
        assert_eq!(fixture.told(&mut bo), now, "{setting:?} {on}");
    }
    let mut ana = newer(&mut fixture, ANA);
    assert_eq!(fixture.told(&mut ana), RoomSettings::default(), "it is his own");
    fixture.server = DurableServer::open(&fixture.path).unwrap();
    assert_eq!(fixture.told(&mut bo), chosen(false, true), "after a restart");
}

#[test]
fn a_client_that_did_not_ask_is_not_told_and_may_not_choose() {
    let mut fixture = fixture("older");
    let mut bo = newer(&mut fixture, BO);
    assert!(fixture.choose(&mut bo, RoomSetting::MentionsOnly, true));
    // One that could have asked and did not, and one that does not know there is more.
    for features in [FEATURE_ROOM_SETTINGS | FEATURE_MORE, FEATURE_ROOM_SETTINGS] {
        let mut older = Connection::with_features(BO, features);
        assert_eq!(fixture.told(&mut older), RoomSettings::default());
        assert!(!fixture.choose(&mut older, RoomSetting::MentionsOnly, false));
        // Muting and unmuting there leaves the choice as it was.
        assert!(fixture.choose(&mut older, RoomSetting::Muted, true) && fixture.choose(&mut older, RoomSetting::Muted, false));
        assert_eq!(fixture.told(&mut bo), chosen(false, true));
    }
    let mut older = Connection::with_features(BO, FEATURE_ROOM_SETTINGS);
    let (answer, _) = fixture.ask(&mut older, &Request::MoreFeatures { features: more::ALL });
    assert!(matches!(answer, Response::Error { code: E_NOT_ALLOWED, .. }));
    assert!(!fixture.choose(&mut older, RoomSetting::MentionsOnly, false));
}
