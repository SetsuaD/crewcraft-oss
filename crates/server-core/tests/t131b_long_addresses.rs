//! People whose address is longer than 64 bytes: what they do in a room reaches everyone, whole to a client that agreed
//! to long addresses and cut to 64 bytes for an older one, and ends nobody's session. Nor does asking who is there, who has
//! read, who is writing, who is out of office, how a call is or what was reported.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use crewcraft_proto::call_acts::{CallAct, decode_call_now};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::presence::{Absence, NOT_HERE, decode_presence};
use crewcraft_proto::push::{Push, decode_push, encode_push, shorten_addresses};
use crewcraft_proto::receipts::decode_receipts;
use crewcraft_proto::reports::{decode_reports, encode_reports};
use crewcraft_proto::request::{
    FEATURE_CALLS, FEATURE_LONG_ADDRESSES, FEATURE_MORE, FEATURE_REACTIONS, MAX_AUTHOR, Request, decode_request, encode_request,
};
use crewcraft_proto::writing::decode_writing;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const OLDER: u32 = FEATURE_CALLS | FEATURE_REACTIONS;

fn long(first: &str) -> String {
    format!("{first}.{}@{}.example.org", "a".repeat(50), "b".repeat(60))
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn synced(server: &mut DurableServer, room: &str, user: &str, features: u32) -> Vec<Push> {
    let sync = encode(&encode_request(1, &Request::Sync { room: room.into(), cursor: 0 }).unwrap()).unwrap();
    let bytes = Connection::with_features(user, features).receive_durable(server, &sync, T0 + 9).unwrap();
    let mut decoder = Decoder::new();
    decoder.push(&bytes);
    let mut pushes = Vec::new();
    while let Some(frame) = decoder.next_frame().unwrap() {
        pushes.push(frame);
    }
    pushes.iter().skip(1).map(|frame| decode_push(frame).unwrap()).collect()
}

#[test]
fn what_a_person_with_a_long_address_does_reaches_old_and_new_clients() {
    let scratch = Scratch(std::env::temp_dir().join(format!("crewcraft-t131b-{}", std::process::id())));
    let _ = std::fs::remove_file(&scratch.0);
    let mut server = DurableServer::open(&scratch.0).unwrap();
    let (ana, bo) = (long("ana"), "bo@example.org");
    let room = server.create_room(&ana, "Project").unwrap();
    server.add_member(&room, &ana, bo, Role::Member).unwrap();
    let post = server.post(&room, &ana, "the plan", T0).unwrap();
    server.post(&room, bo, &format!("@{ana} thanks"), T0).unwrap();
    server.react(&room, &ana, post, 3, true, T0).unwrap();
    server.call_start(&room, &ana, false, T0).unwrap();

    let addresses = |pushes: &[Push]| {
        let mut found = Vec::new();
        for push in pushes {
            match push {
                Push::Posted { author, html, mentions, .. } => {
                    found.extend((html.contains("plan")).then(|| author.clone()));
                    found.extend(mentions.clone());
                }
                Push::Reacted { author, .. } | Push::CallLine { author, .. } => found.push(author.clone()),
                Push::CallState { started_by, participants, .. } => {
                    found.push(started_by.clone());
                    found.extend(participants.clone());
                }
                _ => {}
            }
        }
        found
    };
    let new = addresses(&synced(&mut server, &room, bo, OLDER | FEATURE_LONG_ADDRESSES));
    let old = addresses(&synced(&mut server, &room, bo, OLDER));
    assert!(new.len() >= 5 && new.iter().all(|address| *address == ana), "{new:?}");
    assert_eq!(old.len(), new.len());
    assert!(old.iter().all(|address| address.len() == 64 && ana.starts_with(address.as_str())), "{old:?}");
}

#[test]
fn asking_about_a_person_with_a_long_address_ends_nobodys_session() {
    let scratch = Scratch(std::env::temp_dir().join(format!("crewcraft-t131b-asks-{}", std::process::id())));
    let _ = std::fs::remove_file(&scratch.0);
    let mut server = DurableServer::open(&scratch.0).unwrap();
    let (ana, bo) = (long("ana"), "bo@example.org");
    let room = server.create_room(&ana, "Project").unwrap();
    server.add_member(&room, &ana, bo, Role::Member).unwrap();
    let post = server.post(&room, &ana, "the plan", T0).unwrap();
    server.here(&ana, 0, T0);
    server.set_absence(&ana, Some(Absence { from_ms: T0 - 1, until_ms: T0 + 60_000, text: String::new() }), T0).unwrap();
    let call = server.call_start(&room, &ana, false, T0).unwrap();
    server.call_join(&room, bo, call, T0).unwrap();
    for act in [CallAct::RaiseHand, CallAct::React(1), CallAct::MuteOthers, CallAct::Spotlight(ana.clone())] {
        server.call_act(&room, &ana, call, &act, T0).unwrap();
    }
    server.writing(&room, &ana, true, T0).unwrap();
    server.report(&room, bo, post, "Why", T0).unwrap();

    let mut frames = |request: Request| {
        let agree = Request::MoreFeatures { features: more::PRESENCE | more::ABSENCE | more::WRITING | more::RECEIPTS | more::CALL_ACTS };
        let mut connection = Connection::with_features(bo, FEATURE_MORE | FEATURE_CALLS);
        let mut decoder = Decoder::new();
        for request in [agree, request] {
            let bytes = encode(&encode_request(1, &request).unwrap()).unwrap();
            decoder.push(&connection.receive_durable(&mut server, &bytes, T0).unwrap());
        }
        std::iter::from_fn(|| decoder.next_frame().unwrap()).last().unwrap()
    };
    let (_, there) = decode_presence(&frames(Request::Here { idle_s: NOT_HERE, known: 0 })).unwrap();
    assert!(there.people.iter().any(|(person, _)| *person == ana), "{there:?}");
    assert!(there.absent.iter().any(|(person, _)| *person == ana), "{there:?}");
    let (_, now) = decode_call_now(&frames(Request::CallAct { room: room.clone(), call, act: CallAct::Look })).unwrap();
    assert_eq!((&now.muted_by, now.spotlight.as_ref()), (&ana, Some(&ana)));
    assert_eq!((&now.hands[0], &now.reactions[0].person), (&ana, &ana));
    let (_, writing) = decode_writing(&frames(Request::Writing { room: room.clone(), writing: false })).unwrap();
    assert_eq!(writing, std::slice::from_ref(&ana));
    let (_, read) = decode_receipts(&frames(Request::Receipts { room, set: None })).unwrap();
    assert!(read.people.iter().any(|(person, _)| *person == ana), "{read:?}");
    let reports = server.handle_reports(bo, None).unwrap();
    assert_eq!(decode_reports(&encode_reports(1, &reports).unwrap()).unwrap().1.listed[0].author, ana);
}

#[test]
fn every_push_with_an_address_carries_the_longest_one_and_can_be_cut_for_an_older_client() {
    let (room, author, text) = (String::from("r"), "a".repeat(MAX_AUTHOR - 1) + "z", String::from("t"));
    let pushes = [
        Push::Posted { room: room.clone(), cursor: 1, author: author.clone(), html: text.clone(), mentions: vec![author.clone(); 2] },
        Push::Edited { room: room.clone(), cursor: 1, target: 1, html: text.clone(), mentions: vec![author.clone()] },
        Push::Reacted { room: room.clone(), cursor: 1, target: 1, author: author.clone(), reaction: 1.into(), on: true },
        Push::Continued { room: room.clone(), cursor: 1, archive: room.clone(), author: author.clone(), text: text.clone() },
        Push::CallLine { room: room.clone(), cursor: 1, call: 1, ended: false, author: author.clone(), text: text.clone() },
        Push::CallKeys { room: room.clone(), cursor: 0, call: 1, keys: vec![(author.clone(), [1; 32])] },
        Push::CallSealed { room: room.clone(), cursor: 0, call: 1, from: author.clone(), kid: 1, sealed: vec![1] },
        Push::CallState {
            room: room.clone(),
            cursor: 0,
            call: 1,
            video: false,
            started_by: author.clone(),
            started_ms: 1,
            participants: vec![author.clone()],
        },
    ];
    for mut push in pushes {
        assert_eq!(decode_push(&encode_push(&push).unwrap()).unwrap(), push);
        shorten_addresses(&mut push);
        let bytes = encode_push(&push).unwrap();
        assert!(!bytes.contains(&b'z'), "{push:?}");
        assert_eq!(decode_push(&bytes).unwrap(), push);
    }
    // A key for a call goes to such a person too, and their hand can be taken down.
    let seal = Request::CallSeal { room: room.clone(), call: 1, to: author.clone(), kid: 1, sealed: vec![1] };
    let lower = Request::CallAct { room, call: 1, act: CallAct::LowerHandOf(author) };
    for request in [seal, lower] {
        assert_eq!(decode_request(&encode_request(1, &request).unwrap()).unwrap().1, request);
    }
    // An address is never cut inside a character.
    let mut push =
        Push::Reacted { room: "r".into(), cursor: 1, target: 1, author: String::from("x") + &"é".repeat(40), reaction: 1.into(), on: true };
    shorten_addresses(&mut push);
    assert!(matches!(&push, Push::Reacted { author, .. } if author.len() == 63));
}
