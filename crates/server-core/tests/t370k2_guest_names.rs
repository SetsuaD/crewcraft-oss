//! T370k2: the colleagues in a guest meeting's call read who the guests in it are. What a Sync answers goes through the
//! app's own inbox. How the window shows them: `crates/desktop-ui/tests/t370k2_guest_names_window.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;

use crewcraft_client_core::inbox::Inbox;
use crewcraft_client_core::notify::Settings;
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::guest::{GuestDecision, GuestMeetingChange, GuestMeetingDraft, GuestReply, person};
use crewcraft_proto::more;
use crewcraft_proto::push::{Push, decode_push, encode_push};
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_GUEST_MEETINGS, FEATURE_MEETINGS, FEATURE_MORE, Request, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::{GuestEntrance, GuestProof, MIN_LINK_MS};

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const PEER: [u8; 4] = [198, 51, 100, 1];

fn frames(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut decoder = Decoder::new();
    decoder.push(bytes);
    std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
}

/// What follows a Sync of `room` for an app that knows `features` of the second set.
fn synced(rooms: &mut DurableServer, room: &str, features: u64) -> Vec<Push> {
    let ask = |id, request| encode(&encode_request(id, &request).unwrap()).unwrap();
    let mut connection = Connection::with_features(ANA, FEATURE_CALLS | FEATURE_MEETINGS | FEATURE_GUEST_MEETINGS | FEATURE_MORE);
    connection.receive_durable(rooms, &ask(1, Request::MoreFeatures { features }), T0).unwrap();
    let answer = connection.receive_durable(rooms, &ask(2, Request::Sync { room: room.to_owned(), cursor: 0 }), T0).unwrap();
    frames(&answer)[1..].iter().filter_map(|frame| decode_push(frame).ok()).collect()
}

#[test]
fn the_names_come_whole_or_not_at_all() {
    let push = Push::CallGuests { room: "r".into(), cursor: 0, call: 7, guests: vec![(5, "Gus".into()), (6, "Zoë".into())] };
    let bytes = encode_push(&push).unwrap();
    assert_eq!(decode_push(&bytes).unwrap(), push);
    for cut in 1..bytes.len() {
        assert!(decode_push(&bytes[..cut]).is_err(), "cut at {cut}");
    }
}

#[test]
fn colleagues_read_who_the_guests_in_the_call_are() {
    let path = std::env::temp_dir().join(format!("t370k2-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut rooms = DurableServer::open(&path).unwrap();
    let room = rooms.create_room(ANA, "Planning").unwrap();
    let draft = GuestMeetingDraft {
        room: room.clone(),
        start_ms: T0,
        duration: 30,
        title: "Planning".into(),
        agenda: String::new(),
        host_name: "Ana".into(),
        expires_ms: T0 + MIN_LINK_MS,
        lobby: true,
        confirm_direct: false,
    };
    let GuestReply::Created { lobby, code } = rooms.guest_meeting_save(ANA, &GuestMeetingChange::Create(draft), T0).unwrap() else {
        panic!("expected a new meeting");
    };
    let call = rooms.join_meeting(ANA, lobby.meeting, T0).unwrap().1;
    let mut come = |name: &str| -> GuestProof {
        let proof = rooms.guest_entrance(|| T0).knock(PEER.into(), &code.0, name).unwrap().proof;
        let revision = rooms.guest_lobby(ANA, lobby.meeting, T0).unwrap().revision;
        rooms.guest_lobby_decide(ANA, lobby.meeting, proof.guest, revision, GuestDecision::Admit, T0).unwrap();
        proof
    };
    let (gus, _let_in_only) = (come("Gus"), come("Guy"));
    rooms.guest_entrance(|| T0).publish_key(PEER.into(), &gus, [9; 32]).unwrap();

    let mut inbox = Inbox::new(ANA, Settings::new(ANA));
    inbox.follow(&room, false);
    let mut names = |pushes: Vec<Push>| {
        for push in pushes {
            inbox.on_push(push, T0, 0);
        }
        let view = inbox.view(&room).unwrap();
        assert_eq!(view.call().unwrap().call, call);
        view.call_guests().into_iter().collect::<Vec<_>>()
    };
    assert_eq!(names(synced(&mut rooms, &room, more::ALL)), [(person(gus.guest), "Guest Gus".to_owned())]);
    rooms.guest_entrance(|| T0).leave(PEER.into(), &gus).unwrap();
    assert_eq!(names(synced(&mut rooms, &room, more::ALL)), []);

    // An app from before is told nothing it cannot read.
    let older = synced(&mut rooms, &room, more::ALL & !more::CALL_GUESTS);
    assert!(older.iter().any(|push| matches!(push, Push::CallState { .. })) && !older.iter().any(|push| matches!(push, Push::CallGuests { .. })));
    fs::remove_file(&path).unwrap();
}
